//! w242a：std.math 数值函数的注入式实现（源码见 math_prelude.cj）。
//!
//! WebAssembly 没有三角函数/指数指令，运行期也没有宿主 libm；stdlib 的
//! gcd/lcm/countOnes/leadingZeros/trailingZeros/reverse/rotate/checkedAbs/
//! clamp/asin/acos/atan/sinh/cosh/tanh/asinh/acosh/atanh/cbrt/erf/gamma,
//! exp2/log2/log10/logBase/fmod/pow 与浮点静态成员由此处的纯仓颉实现提供。
//! 语义依据官方 stdlib（math_funcs.cj / math_extension.cj）与 cjc 实测。
//!
//! 与 time/regex prelude 一致，仅在程序引用 std.math 时注入；用户自定义同名
//! 函数优先（注入时按名字过滤）。

use std::collections::HashSet;

/// 注入源码（仓颉）。与 `math_prelude.cj` 同源，编译期解析后展开到用户程序。
pub const MATH_PRELUDE: &str = include_str!("math_prelude.cj");

fn parse_prelude() -> Option<crate::ast::Program> {
    let src = MATH_PRELUDE;
    let toks: Vec<_> = crate::lexer::Lexer::new(src)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let mut p = crate::parser::Parser::new(toks).with_source(src);
    p.parse_program().ok()
}

fn is_entry(prog: &crate::ast::Program) -> bool {
    // 仅对可执行/测试入口注入（与 time_prelude 相同的多文件保护）。
    prog.package_name.is_none()
        || prog.functions.iter().any(|f| f.name == "main")
        || !prog.attr_meta.test_classes.is_empty()
        || !prog.attr_meta.test_functions.is_empty()
}

/// 把选出的前奏函数与扩展并入 `prog`，并在 `attr_meta` 里登记本次注入的名字
/// （多文件合并时据此去重，见 `dedupe_injected_into`）。
fn splice_in(
    prog: &mut crate::ast::Program,
    mut fns: Vec<crate::ast::Function>,
    extends: Vec<crate::ast::ExtendDef>,
    classes: Vec<crate::ast::ClassDef>,
    enums: Vec<crate::ast::EnumDef>,
) {
    for f in &fns {
        prog.attr_meta.math_prelude_fns.insert(f.name.clone());
        prog.attr_meta
            .math_prelude_fn_sigs
            .insert(fn_signature(f.name.as_str(), f));
    }
    for e in &extends {
        for m in &e.methods {
            let short = m.name.rsplit('.').next().unwrap_or(&m.name).to_string();
            prog.attr_meta
                .math_prelude_members
                .insert((e.target_type.clone(), short));
        }
    }
    // w244a：注入的类型（BigInt 类 / OverflowStrategy 枚举）同样登记一个标记，
    // 多文件合并时每个类型只保留首次出现的一份（见 dedupe_injected_into）。
    for c in &classes {
        prog.attr_meta
            .math_prelude_members
            .insert((c.name.clone(), "__class".to_string()));
    }
    for e in &enums {
        prog.attr_meta
            .math_prelude_members
            .insert((e.name.clone(), "__enum".to_string()));
    }
    prog.functions.splice(0..0, std::mem::take(&mut fns));
    prog.extends.extend(extends);
    prog.classes.extend(classes);
    prog.enums.extend(enums);
}

/// 去掉重复注入的数学前奏：只处理本程序登记为「注入过」的函数与扩展成员，
/// 各保留首次出现的一份。`seen_fns`、`seen_members` 跨多个程序共享时即为
/// 「多文件只留一份」。
pub fn dedupe_injected_into(
    program: &mut crate::ast::Program,
    seen_fns: &mut HashSet<String>,
    seen_members: &mut HashSet<(String, String)>,
) {
    // 登记表留在本程序里（合并时取并集）：语义检查据此区分「注入的前奏函数」
    // 与用户自己的同名函数。
    let injected_fns = program.attr_meta.math_prelude_fns.clone();
    let injected_members = program.attr_meta.math_prelude_members.clone();
    // 按完整签名去重：同一文件里同名不同形参的重载（gcd、countOnes 等）各是一份，
    // 只有「另一个文件注入的同一签名」才是重复。
    program.functions.retain(|f| {
        if injected_fns.contains(&f.name) {
            seen_fns.insert(fn_signature(f.name.as_str(), f))
        } else {
            true
        }
    });
    // w246a：注入的 Decimal 类同样每份只保留首次出现。
    let injected_decimal = injected_members.contains(&("Decimal".to_string(), "__class".to_string()));
    if injected_decimal {
        program.classes.retain(|c| {
            if c.name == "Decimal" {
                seen_members.insert(("Decimal".to_string(), "__class".to_string()))
            } else {
                true
            }
        });
    }
    let injected_rm = injected_members
        .contains(&("RoundingMode".to_string(), "__enum".to_string()));
    if injected_rm {
        program.enums.retain(|e| {
            if e.name == "RoundingMode" {
                seen_members.insert(("RoundingMode".to_string(), "__enum".to_string()))
            } else {
                true
            }
        });
    }
    // w244a：注入的类/枚举（BigInt / OverflowStrategy）每份只保留首次出现。
    let injected_bigint = injected_members.contains(&("BigInt".to_string(), "__class".to_string()));
    if injected_bigint {
        program.classes.retain(|c| {
            if c.name == "BigInt" {
                seen_members.insert(("BigInt".to_string(), "__class".to_string()))
            } else {
                true
            }
        });
    }
    let injected_os = injected_members
        .contains(&("OverflowStrategy".to_string(), "__enum".to_string()));
    if injected_os {
        program.enums.retain(|e| {
            if e.name == "OverflowStrategy" {
                seen_members.insert(("OverflowStrategy".to_string(), "__enum".to_string()))
            } else {
                true
            }
        });
    }
    let mut drop_ext: Vec<bool> = Vec::with_capacity(program.extends.len());
    for e in program.extends.iter_mut() {
        let had_methods = !e.methods.is_empty();
        e.methods.retain(|m| {
            let short = m.name.rsplit('.').next().unwrap_or(&m.name).to_string();
            let key = (e.target_type.clone(), short);
            if injected_members.contains(&key) {
                seen_members.insert(key)
            } else {
                true
            }
        });
        // 只丢弃「成员全部被去重掉」的扩展；没有方法的标记式扩展
        // （如 `extend Int64 <: I1 & I2 {}`）必须原样保留。
        drop_ext.push(
            had_methods
                && e.methods.is_empty()
                && e.interface.is_none()
                && e.interfaces.is_empty(),
        );
    }
    let mut di = drop_ext.into_iter();
    program.extends.retain(|_| !di.next().unwrap_or(false));
}

/// 函数的完整签名：函数名加各形参类型的调试表示（仅用于区分重载）。
fn fn_signature(name: &str, f: &crate::ast::Function) -> String {
    let params: Vec<String> = f.params.iter().map(|p| format!("{:?}", p.ty)).collect();
    format!("{}({})", name, params.join(","))
}

/// 注入式前奏带进来的顶层函数：std.regex 与 std.time 的助手以批次前缀命名，
/// std.math 的函数（含公开名字的 acos、gcd 等）按注入登记表判断。
pub fn is_injected_fn(program: &crate::ast::Program, name: &str) -> bool {
    name.starts_with("__w236a_")
        || name.starts_with("__w241a_")
        || name.starts_with("__w242_")
        || name.starts_with("__w244a_")
        || name.starts_with("__w246a_")
        || program.attr_meta.math_prelude_fns.contains(name)
}

/// w244a：函数形参类型是否引用了注入的 BigInt 类型（用于用户已声明 BigInt 时
/// 跳过依赖它的注入函数，避免与用户类型冲突）。
fn mentions_bigint(ty: &crate::ast::Type) -> bool {
    use crate::ast::Type as T;
    match ty {
        T::Struct(n, args) => n == "BigInt" || args.iter().any(mentions_bigint),
        T::Array(e) | T::Option(e) | T::VArray(e, _) => mentions_bigint(e),
        T::Tuple(ts) => ts.iter().any(mentions_bigint),
        T::Function { params, ret } => {
            params.iter().any(mentions_bigint)
                || ret.as_ref().as_ref().map_or(false, mentions_bigint)
        }
        _ => false,
    }
}

/// w246a：函数形参类型是否引用了注入的 Decimal 类型（用于用户已声明
/// Decimal/RoundingMode 时跳过依赖它的注入内容）。
fn mentions_decimal(ty: &crate::ast::Type) -> bool {
    use crate::ast::Type as T;
    match ty {
        T::Struct(n, args) => n == "Decimal" || args.iter().any(mentions_decimal),
        T::Array(e) | T::Option(e) | T::VArray(e, _) => mentions_decimal(e),
        T::Tuple(ts) => ts.iter().any(mentions_decimal),
        T::Function { params, ret } => {
            params.iter().any(mentions_decimal)
                || ret.as_ref().as_ref().map_or(false, mentions_decimal)
        }
        _ => false,
    }
}

pub fn dedupe_injected(program: &mut crate::ast::Program) {
    let mut seen_fns = HashSet::new();
    let mut seen_members = HashSet::new();
    dedupe_injected_into(program, &mut seen_fns, &mut seen_members);
}

/// 若程序使用 std.math，把实现注入 `prog`。
pub fn install(prog: &mut crate::ast::Program) {
    if !is_entry(prog) {
        return;
    }
    let pre = match parse_prelude() {
        Some(x) => x,
        None => return,
    };
    // 用户已声明同名类型时不注入注入式的 BigInt（连同其助手、BigInt 重载与
    // OverflowStrategy 枚举），避免同一编译单元出现重复类型/冲突重载。
    let user_has_bigint = prog.classes.iter().any(|c| c.name == "BigInt")
        || prog.structs.iter().any(|s| s.name == "BigInt")
        || prog.enums.iter().any(|e| e.name == "BigInt");
    let user_has_os = prog.enums.iter().any(|e| e.name == "OverflowStrategy");
    // w246a：用户自定义 Decimal 或 RoundingMode 时同样跳过注入的 Decimal 实现
    // （Decimal 的接口签名依赖 RoundingMode，二者任一被占用都跳过整组）。
    let user_has_decimal = prog.classes.iter().any(|c| c.name == "Decimal")
        || prog.structs.iter().any(|s| s.name == "Decimal")
        || prog.enums.iter().any(|e| e.name == "Decimal")
        || prog.enums.iter().any(|e| e.name == "RoundingMode");
    // 用户自定义同名函数优先：从注入集中剔除同名项（内部 __w242_/__w244a_/
    // __w246a_ 助手总是保留）。
    let user_fns: HashSet<String> = prog.functions.iter().map(|f| f.name.clone()).collect();
    let fns: Vec<_> = pre
        .functions
        .into_iter()
        .filter(|f| {
            f.name.starts_with("__w242_")
                || f.name.starts_with("__w244a_")
                || f.name.starts_with("__w246a_")
                || !user_fns.contains(&f.name)
        })
        .filter(|f| {
            !user_has_bigint
                || !(f.name.starts_with("__w244a_")
                    || f.params.iter().any(|p| mentions_bigint(&p.ty)))
        })
        .filter(|f| {
            !user_has_decimal
                || !(f.name.starts_with("__w246a_")
                    || f.params.iter().any(|p| mentions_decimal(&p.ty)))
        })
        .collect();
    let classes: Vec<_> = pre
        .classes
        .into_iter()
        .filter(|c| !(user_has_bigint && c.name == "BigInt"))
        .filter(|c| !(user_has_decimal && c.name == "Decimal"))
        .collect();
    let enums: Vec<_> = pre
        .enums
        .into_iter()
        .filter(|e| !(user_has_os && e.name == "OverflowStrategy"))
        .filter(|e| !(user_has_decimal && e.name == "RoundingMode"))
        .collect();
    splice_in(prog, fns, pre.extends, classes, enums);
}

/// 仅注入浮点数 format 的精度助手。程序没有导入 std.math 但使用了 format 时，
/// 精度说明同样要得到正确的小数位（而不依赖默认 toString 给出几位）。
pub fn install_format(prog: &mut crate::ast::Program) {
    if !is_entry(prog) {
        return;
    }
    let pre = match parse_prelude() {
        Some(x) => x,
        None => return,
    };
    let fns: Vec<_> = pre
        .functions
        .into_iter()
        .filter(|f| {
            matches!(
                f.name.as_str(),
                "__w242_f64_format" | "__w242_isnan" | "__w242_isinf"
            )
        })
        .collect();
    splice_in(prog, fns, Vec::new(), Vec::new(), Vec::new());
}

#[cfg(test)]
mod dedupe_tests {
    use super::*;

    /// 多文件合并不删同一文件里的同名重载：gcd 有多组同名不同形参的版本，
    /// 只按名字去重会只剩第一组（batch-244 复测时发现，多文件程序里调用
    /// gcd(Int64, Int64) 因此报「实参类型与任何重载的形参类型都不匹配」）。
    #[test]
    fn merge_keeps_same_name_overloads_from_first_file() {
        let src = "import std.math.*\nmain() {\n    println(gcd(Int64(12), Int64(18)))\n}\n";
        let other = "import std.math.*\nfunc h(x: Int64): Int64 { return x }\n";
        let mut a = crate::pipeline::parse_source_ast(src).expect("parse a");
        let mut b = crate::pipeline::parse_source_ast(other).expect("parse b");
        install(&mut a);
        install(&mut b);
        let before: usize = a.functions.iter().filter(|f| f.name == "gcd").count();
        assert!(before >= 8, "gcd overloads in one file: {}", before);
        let merged = crate::pipeline::merge_programs(vec![a, b]);
        let after: Vec<String> = merged
            .functions
            .iter()
            .filter(|f| f.name == "gcd")
            .map(|f| fn_signature(&f.name, f))
            .collect();
        let distinct: HashSet<&String> = after.iter().collect();
        assert_eq!(after.len(), distinct.len(), "duplicates after merge: {:?}", after);
        assert_eq!(after.len(), before, "overloads lost in merge: {:?}", after);
    }
}
