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
fn splice_in(prog: &mut crate::ast::Program, mut fns: Vec<crate::ast::Function>, extends: Vec<crate::ast::ExtendDef>) {
    for f in &fns {
        prog.attr_meta.math_prelude_fns.insert(f.name.clone());
    }
    for e in &extends {
        for m in &e.methods {
            let short = m.name.rsplit('.').next().unwrap_or(&m.name).to_string();
            prog.attr_meta
                .math_prelude_members
                .insert((e.target_type.clone(), short));
        }
    }
    prog.functions.splice(0..0, std::mem::take(&mut fns));
    prog.extends.extend(extends);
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
    program.functions.retain(|f| {
        if injected_fns.contains(&f.name) {
            seen_fns.insert(f.name.clone())
        } else {
            true
        }
    });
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

/// 注入式前奏带进来的顶层函数：std.regex 与 std.time 的助手以批次前缀命名，
/// std.math 的函数（含公开名字的 acos、gcd 等）按注入登记表判断。
pub fn is_injected_fn(program: &crate::ast::Program, name: &str) -> bool {
    name.starts_with("__w236a_")
        || name.starts_with("__w241a_")
        || name.starts_with("__w242_")
        || program.attr_meta.math_prelude_fns.contains(name)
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
    // 用户自定义同名函数优先：从注入集中剔除同名项（内部 __w242_ 助手总是保留）。
    let user_fns: HashSet<String> = prog.functions.iter().map(|f| f.name.clone()).collect();
    let fns: Vec<_> = pre
        .functions
        .into_iter()
        .filter(|f| f.name.starts_with("__w242_") || !user_fns.contains(&f.name))
        .collect();
    splice_in(prog, fns, pre.extends);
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
    splice_in(prog, fns, Vec::new());
}
