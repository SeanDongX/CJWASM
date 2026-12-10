//! 泛型单态化：将泛型函数与结构体按类型实参生成特化版本。

use crate::ast::Type;
use crate::ast::{
    AssignTarget, ClassDef, ClassMethod, EnumDef, EnumVariant, Expr, FieldDef, Function, InitDef,
    MatchArm, Param, Pattern, Program, Stmt, StructDef,
};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod w114a_tests;

/// 类型实参到名字修饰后缀
fn type_mangle_suffix(ty: &Type) -> String {
    match ty {
        Type::Int8 => "Int8".to_string(),
        Type::Int16 => "Int16".to_string(),
        Type::Int32 => "Int32".to_string(),
        Type::Int64 => "Int64".to_string(),
        Type::UInt8 => "UInt8".to_string(),
        Type::UInt16 => "UInt16".to_string(),
        Type::UInt32 => "UInt32".to_string(),
        Type::UInt64 => "UInt64".to_string(),
        Type::Float32 => "Float32".to_string(),
        Type::Float64 => "Float64".to_string(),
        Type::Bool => "Bool".to_string(),
        Type::Rune => "Rune".to_string(),
        Type::IntNative => "IntNative".to_string(),
        Type::UIntNative => "UIntNative".to_string(),
        Type::Float16 => "Float16".to_string(),
        Type::Nothing => "Nothing".to_string(),
        Type::Unit => "Unit".to_string(),
        Type::String => "String".to_string(),
        Type::Array(inner) => format!("Array_{}", type_mangle_suffix(inner)),
        Type::VArray(inner, _) => format!("Array_{}", type_mangle_suffix(inner)),
        Type::Tuple(types) => format!(
            "Tuple_{}",
            types
                .iter()
                .map(type_mangle_suffix)
                .collect::<Vec<_>>()
                .join("_")
        ),
        Type::Struct(s, args) => {
            if args.is_empty() {
                s.clone()
            } else {
                format!(
                    "{}_{}",
                    s,
                    args.iter()
                        .map(type_mangle_suffix)
                        .collect::<Vec<_>>()
                        .join("_")
                )
            }
        }
        Type::Range => "Range".to_string(),
        Type::Function { params, ret } => {
            let params_str = params
                .iter()
                .map(type_mangle_suffix)
                .collect::<Vec<_>>()
                .join("_");
            let ret_str = ret
                .as_ref()
                .as_ref()
                .map(type_mangle_suffix)
                .unwrap_or_else(|| "Unit".to_string());
            format!("Fn_{}_{}", params_str, ret_str)
        }
        Type::Option(inner) => format!("Option_{}", type_mangle_suffix(inner)),
        Type::Result(ok, err) => {
            format!(
                "Result_{}_{}",
                type_mangle_suffix(ok),
                type_mangle_suffix(err)
            )
        }
        Type::TypeParam(name) => name.clone(),
        Type::Slice(inner) => format!("Slice_{}", type_mangle_suffix(inner)),
        Type::Map(k, v) => format!("Map_{}_{}", type_mangle_suffix(k), type_mangle_suffix(v)),
        Type::This => "This".to_string(),        // P2: This 类型
        Type::Qualified(path) => path.join("_"), // P1: 限定类型
    }
}

/// 生成单态化后的名字：name$T1$T2
pub fn mangle_name(name: &str, type_args: &[Type]) -> String {
    if type_args.is_empty() {
        format!("{}$_", name)
    } else {
        format!(
            "{}${}",
            name,
            type_args
                .iter()
                .map(type_mangle_suffix)
                .collect::<Vec<_>>()
                .join("$")
        )
    }
}

/// w64c：把实例集合转成按单态化名稳定排序的 Vec。
///
/// `HashSet` 的迭代顺序取决于进程随机哈希种子；若直接用其迭代顺序生成结构体/
/// 枚举/类/函数节点，会改变程序节点顺序，进而改变函数 index、字符串数据段
/// 地址、type 段编号，使同一源码两次编译的 wasm 字节不同。所有影响发射顺序
/// 的遍历都走这里，按 `mangle_name` 排序（该名对每个实例唯一且稳定）。
fn sorted_insts(insts: &HashSet<(String, Vec<Type>)>) -> Vec<(String, Vec<Type>)> {
    let mut v: Vec<(String, Vec<Type>)> = insts.iter().cloned().collect();
    v.sort_by_cached_key(|(name, args)| mangle_name(name, args));
    v
}

/// 在类型中替换 TypeParam
pub(crate) fn substitute_type(ty: &Type, subst: &HashMap<String, Type>) -> Type {
    match ty {
        Type::TypeParam(name) => subst.get(name).cloned().unwrap_or_else(|| ty.clone()),
        // w58c：部分 AST 路径把单大写字母类型参数解析成无实参的 Struct("T")，
        // 而不是 TypeParam("T")（如结构体成员函数的返回类型）。若该名字是本实例的
        // 类型参数，同样替换为具体类型，否则 `Pair<String>.first()` 的返回类型
        // 仍是 Struct("T")，调用点按对象指针打印（得到 128 之类的垃圾）。
        Type::Struct(name, args)
            if args.is_empty() && subst.contains_key(name) =>
        {
            subst.get(name).cloned().unwrap_or_else(|| ty.clone())
        }
        Type::Array(inner) => Type::Array(Box::new(substitute_type(inner, subst))),
        Type::Tuple(types) => {
            Type::Tuple(types.iter().map(|t| substitute_type(t, subst)).collect())
        }
        Type::Struct(name, args) => Type::Struct(
            name.clone(),
            args.iter().map(|t| substitute_type(t, subst)).collect(),
        ),
        Type::Function { params, ret } => Type::Function {
            params: params.iter().map(|t| substitute_type(t, subst)).collect(),
            ret: Box::new(match ret.as_ref() {
                Some(t) => Some(substitute_type(t, subst)),
                None => None,
            }),
        },
        Type::Option(inner) => Type::Option(Box::new(substitute_type(inner, subst))),
        Type::Result(ok, err) => Type::Result(
            Box::new(substitute_type(ok, subst)),
            Box::new(substitute_type(err, subst)),
        ),
        Type::Slice(inner) => Type::Slice(Box::new(substitute_type(inner, subst))),
        Type::Map(key, val) => Type::Map(
            Box::new(substitute_type(key, subst)),
            Box::new(substitute_type(val, subst)),
        ),
        _ => ty.clone(),
    }
}

/// 替换表达式中的类型与引用
fn substitute_expr(expr: Expr, subst: &HashMap<String, Type>, rewrites: &RewriteMap) -> Expr {
    use crate::ast::Expr::*;
    match expr {
        Call {
            name,
            type_args: ta_opt,
            args,
            named_args,
        } => {
            // w62b：先对类型实参做替换（T → 具体类型）再查重写表。此前直接以
            // 含 TypeParam 的类型实参查询，泛型函数体内的 `g<T>(...)` 永远查不到
            // 具体实例（如 apply<T> 体内 wrap<T>），导致调用落到泛型原函数。
            let concrete_tas: Option<Vec<Type>> = ta_opt.as_ref().map(|tas| {
                tas.iter().map(|t| substitute_type(t, subst)).collect()
            });
            // w72b（D4）：泛型类前缀的静态方法 receiver `Gen<Int64>.of<...>`——
            // parser 折叠为 `Call{name:"Gen", type_args:[Int64], args:[]}`。此处
            // 保留未被函数重写表命中的类型实参，供 CHIR lowering 解析到单态化
            // 类 `Gen$Int64.of`（否则类型实参丢失，只能落到泛型模板方法）。
            // 泛型函数调用命中 func_rewrites 时仍清空 type_args（行为不变）。
            // w156：泛型类前缀静态方法调用 `Graphs<V,E>.getOppositeVertex(...)`
            // —— parser 折叠为 `Call{name:"Graphs", type_args:[V,E], args:[]}`。
            // 单态体里类型实参已代入具体类型（如 [String, DWE]），但 `Graphs` 只
            // 作为静态方法 owner 被扫描（进 method_insts/func_insts），其类实例
            // 名 `Graphs$String$DWE` 未必在 `class_insts` 中 → `struct_rewrites`
            // 无该键。此前落到下方 `None => (name, None)` 把**类型实参清空** →
            // CHIR lowering 的 `try_lower_generic_static_type_method` 因无实参而
            // 返 None，最终整条调用被静默降为 0/零值（GraphWalk.getVertexList 的
            // `Graphs<V,E>.getOppositeVertex` 返回空串 → dijkstra path=A,,,）。
            // 修法：name 是泛型类（struct_rewrites 中存在其任一实例键）且实参
            // 无未绑定 TypeParam 时，**保留具体类型实参**，交由 lowering 用
            // `mangle_name` 拼出 `Name$Args.method` 解析到已有的方法实例。
            let class_prefix_call = args.is_empty()
                && named_args.is_empty()
                && concrete_tas
                    .as_ref()
                    .map(|tas| !tas.iter().any(contains_type_param))
                    .unwrap_or(false)
                && rewrites
                    .struct_rewrites
                    .keys()
                    .any(|(n, _)| n == &name);
            // w228a：`Option<T>/Result<T,E>` 是内建类型糖的前缀形态（`Option<T>.None`
            // 的 object）。其类型实参不是泛型函数调用实参，substitute 期不得清空，
            // 否则无注解嵌套 `let f = Option<Option<Int64>>.None` 的载荷退化
            // Int64（flatten 后与 Option<Int64>.None 比较恒不等）。
            let keep_tas = matches!(name.as_str(), "Option" | "Result")
                && concrete_tas
                    .as_ref()
                    .map_or(false, |tas| !tas.is_empty() && !tas.iter().any(contains_type_param));
            let (new_name, new_type_args) = match concrete_tas.as_ref() {
                Option::Some(tas) => match rewrites
                    .func_rewrites
                    .get(&(name.clone(), tas.clone()))
                    .cloned()
                {
                    Option::Some(rw) => (rw, Option::None),
                    // 泛型类/结构前缀（receiver 形态）：保留类型实参，交给
                    // CHIR lowering 解析为 `Name$Args.method`。
                    Option::None
                        if rewrites
                            .struct_rewrites
                            .contains_key(&(name.clone(), tas.clone())) =>
                    {
                        (name, Option::Some(tas.clone()))
                    }
                    // w121a：泛型接口前缀（`I<Int64>.id(...)` 的 owner）保留
                    // 类型实参，交给 CHIR lowering 解析为 `I$Int64.id`。
                    Option::None if rewrites.iface_prefix_names.contains(&name) => {
                        (name, Option::Some(tas.clone()))
                    }
                    // w120b：接口静态泛型方法的裸调用（`twice<T>` 内 `id<T>`）
                    // 改名为 `id$Int64`，供 lowering 在接口静态上下文按前缀解析。
                    // w138c：显式类型实参未命中具体实例（实参仍是类型形参）时，
                    // 也尝试按可定型实参推断隐式实例。
                    Option::None => match infer_implicit_func_rewrite(rewrites, &name, &args) {
                        Option::Some(rw) => (rw, Option::None),
                        Option::None => match rewrites
                            .bare_static_renames
                            .get(&(name.clone(), tas.clone()))
                        {
                            Option::Some(rw) => (rw.clone(), Option::None),
                            // w156：泛型类前缀静态调用保留具体类型实参（见上）。
                            Option::None if class_prefix_call => (name, Option::Some(tas.clone())),
                            // w228a：保留 Option<T>/Result<...> 静态头的类型实参。
                            Option::None if keep_tas => (name, Option::Some(tas.clone())),
                            Option::None => (name, Option::None),
                        },
                    },
                },
                Option::None => match infer_implicit_func_rewrite(rewrites, &name, &args) {
                    Option::Some(rw) => (rw, Option::None),
                    Option::None => (name, Option::None),
                },
            };
            Call {
                name: new_name,
                type_args: new_type_args,
                args: args
                    .into_iter()
                    .map(|a| substitute_expr(a, subst, rewrites))
                    .collect(),
                named_args: named_args
                    .into_iter()
                    .map(|(n, e)| (n, substitute_expr(e, subst, rewrites)))
                    .collect(),
            }
        }
        // w150a：泛型函数名作一等值（`let f = id<Int64>`）。把带显式类型实参
        // 的值引用改写为对单态化实例的裸函数名引用 `Var("id$Int64")`，之后与
        // 既有的「顶层函数名作值」路径（CHIR `__funcval_<name>` thunk + 闭包
        // 装箱）完全同构。未命中实例表（如类型实参仍是未绑定 TypeParam）时
        // 原样保留，交由下游按原行为（占位/诊断）处理。
        GenericFunctionRef { name, type_args } => {
            let concrete: Vec<Type> = type_args
                .iter()
                .map(|t| substitute_type(t, subst))
                .collect();
            match rewrites
                .func_rewrites
                .get(&(name.clone(), concrete.clone()))
                .cloned()
            {
                Option::Some(rw) => Var(rw),
                Option::None => GenericFunctionRef {
                    name,
                    type_args: concrete,
                },
            }
        }
        // w154c：Invoke（`f(args)` 函数值调用，含 ctor 委派 `this(...)`）此前无
        // 分支，落入默认 `other => other.clone()`——实参不做类型代入。AbstractBaseGraph
        // 的次构造函数委派 `this(..., FastLookupGraphSpecificsStrategy<V, E>())` 中
        // 的 ConstructorCall type_args 保持 TypeParam → w76a 收集守卫拒收 → 策略类
        // 无单态化副本 → 调用点解析失败落零值（indirect call type mismatch）。
        Invoke { callee, args, named_args } => Invoke {
            callee: Box::new(substitute_expr(*callee, subst, rewrites)),
            args: args
                .into_iter()
                .map(|a| substitute_expr(a, subst, rewrites))
                .collect(),
            named_args: named_args
                .into_iter()
                .map(|(n, e)| (n, substitute_expr(e, subst, rewrites)))
                .collect(),
        },
        StructInit {
            name,
            type_args: ta_opt,
            fields,
        } => {
            // w62b：类型实参先代入具体类型，再查结构体/类特化名。此前泛型函数
            // 体内的 `Box<T>(...)` 保持 TypeParam，单态化后落到错误的泛型模板。
            let concrete_tas: Option<Vec<Type>> = ta_opt.as_ref().map(|tas| {
                tas.iter().map(|t| substitute_type(t, subst)).collect()
            });
            let (new_name, new_type_args) = match concrete_tas.as_ref() {
                Option::Some(tas) => rewrites
                    .struct_rewrites
                    .get(&(name.clone(), tas.clone()))
                    .cloned()
                    // w76a（D1/D5）：特化名命中的同时**保留**具体类型实参
                    // （`Wrap<Int64>(..)` → 名字 `Wrap$Int64` + 实参 `[Int64]`）。
                    // 此前清空实参，使绑定变量的静态类型退化为 `Struct("Wrap$Int64",[])`：
                    // 方法解析（按特化名查不到方法级泛型 `map$String` 时）失去类级
                    // 类型实参，`infer_implicit_method_inst` 无法代入 T，隐式方法级
                    // 泛型调用落回 Nop；且失败的调用其 λ 未降低 → 全局 λ 编号错位 →
                    // 后续把错误签名的闭包送进 call_indirect（trap/非法 wasm）。
                    .map(|n| (n, concrete_tas.clone()))
                    .unwrap_or_else(|| (name.clone(), concrete_tas.clone())),
                Option::None => (name, concrete_tas),
            };
            StructInit {
                name: new_name,
                type_args: new_type_args,
                fields: fields
                    .into_iter()
                    .map(|(k, v)| (k, substitute_expr(v, subst, rewrites)))
                    .collect(),
            }
        }
        ConstructorCall {
            name,
            type_args: ta_opt,
            args,
            named_args,
        } => {
            // w62b：同 StructInit —— 类型实参先代入具体类型再查重写表。
            let concrete_tas: Option<Vec<Type>> = ta_opt.as_ref().map(|tas| {
                tas.iter().map(|t| substitute_type(t, subst)).collect()
            });
            let (new_name, new_type_args) = match concrete_tas.as_ref() {
                Option::Some(tas) => rewrites
                    .struct_rewrites
                    .get(&(name.clone(), tas.clone()))
                    .cloned()
                    // w76a：同 StructInit，保留具体类型实参以维持静态类型信息。
                    .map(|n| (n, concrete_tas.clone()))
                    .unwrap_or_else(|| (name.clone(), concrete_tas.clone())),
                Option::None => match infer_implicit_ctor_rewrite(
                    rewrites,
                    &name,
                    &args,
                    &named_args,
                ) {
                    Option::Some((mangled, tas)) => (mangled, Option::Some(tas)),
                    Option::None => (name, concrete_tas),
                },
            };
            ConstructorCall {
                name: new_name,
                type_args: new_type_args,
                args: args
                    .into_iter()
                    .map(|a| substitute_expr(a, subst, rewrites))
                    .collect(),
                named_args: named_args
                    .into_iter()
                    .map(|(n, e)| (n, substitute_expr(e, subst, rewrites)))
                    .collect(),
            }
        }
        Unary { op, expr } => Unary {
            op,
            expr: Box::new(substitute_expr(*expr, subst, rewrites)),
        },
        Binary { op, left, right } => Binary {
            op,
            left: Box::new(substitute_expr(*left, subst, rewrites)),
            right: Box::new(substitute_expr(*right, subst, rewrites)),
        },
        MethodCall {
            object,
            method,
            args,
            named_args,
            type_args,
            optional,
        } => {
            // w72c：先代入类型参数，再按方法级实例化改名 `map<Int64>` → `map$Int64`
            // 并清空 type_args（下游 lowering 以方法名解析特化函数）。
            let type_args: Option<Vec<Type>> = type_args
                .map(|ta| ta.into_iter().map(|t| substitute_type(&t, subst)).collect());
            let (method, type_args) = match type_args {
                Option::Some(ref tas)
                    if !tas.is_empty() && !tas.iter().any(contains_type_param) =>
                {
                    match rewrites.method_renames.get(&(method.clone(), tas.clone())) {
                        Option::Some(mangled) => (mangled.clone(), Option::None),
                        Option::None => (method, Option::Some(tas.clone())),
                    }
                }
                other => (method, other),
            };
            MethodCall {
                object: Box::new(substitute_expr(*object, subst, rewrites)),
                method,
                args: args
                    .into_iter()
                    .map(|a| substitute_expr(a, subst, rewrites))
                    .collect(),
                named_args: named_args
                    .into_iter()
                    .map(|(n, e)| (n, substitute_expr(e, subst, rewrites)))
                    .collect(),
                type_args,
                optional,
            }
        }
        SuperCall {
            method,
            args,
            named_args,
        } => SuperCall {
            method,
            args: args
                .into_iter()
                .map(|a| substitute_expr(a, subst, rewrites))
                .collect(),
            named_args: named_args
                .into_iter()
                .map(|(n, e)| (n, substitute_expr(e, subst, rewrites)))
                .collect(),
        },
        If {
            cond,
            then_branch,
            else_branch,
        } => If {
            cond: Box::new(substitute_expr(*cond, subst, rewrites)),
            then_branch: Box::new(substitute_expr(*then_branch, subst, rewrites)),
            else_branch: else_branch.map(|e| Box::new(substitute_expr(*e, subst, rewrites))),
        },
        IfLet {
            pattern,
            expr,
            then_branch,
            else_branch,
        } => IfLet {
            pattern: substitute_pattern(pattern, subst, rewrites),
            expr: Box::new(substitute_expr(*expr, subst, rewrites)),
            then_branch: Box::new(substitute_expr(*then_branch, subst, rewrites)),
            else_branch: else_branch.map(|e| Box::new(substitute_expr(*e, subst, rewrites))),
        },
        Block(stmts, expr) => Block(
            stmts
                .into_iter()
                .map(|s| substitute_stmt(s, subst, rewrites))
                .collect(),
            expr.map(|e| Box::new(substitute_expr(*e, subst, rewrites))),
        ),
        Array(elems) => Array(
            elems
                .into_iter()
                .map(|e| substitute_expr(e, subst, rewrites))
                .collect(),
        ),
        Index { array, index } => Index {
            array: Box::new(substitute_expr(*array, subst, rewrites)),
            index: Box::new(substitute_expr(*index, subst, rewrites)),
        },
        Field { object, field } => Field {
            object: Box::new(substitute_expr(*object, subst, rewrites)),
            field,
        },
        Range {
            start,
            end,
            inclusive,
            step,
        } => Range {
            start: Box::new(substitute_expr(*start, subst, rewrites)),
            end: Box::new(substitute_expr(*end, subst, rewrites)),
            inclusive,
            step: step.map(|s| Box::new(substitute_expr(*s, subst, rewrites))),
        },
        VariantConst {
            enum_name,
            variant_name,
            arg,
            type_args,
        } => VariantConst {
            enum_name,
            variant_name,
            arg: arg.map(|e| Box::new(substitute_expr(*e, subst, rewrites))),
            type_args: type_args.map(|tas| {
                tas.iter().map(|t| substitute_type(t, subst)).collect()
            }),
        },
        Match { expr, arms } => Match {
            expr: Box::new(substitute_expr(*expr, subst, rewrites)),
            arms: arms
                .into_iter()
                .map(|a| substitute_match_arm(a, subst, rewrites))
                .collect(),
        },
        Cast { expr, target_ty } => Cast {
            expr: Box::new(substitute_expr(*expr, subst, rewrites)),
            target_ty: substitute_type(&target_ty, subst),
        },
        Lambda {
            params,
            param_annotated,
            return_type,
            body,
            parenthesized,
        } => Lambda {
            params: params
                .into_iter()
                .map(|(n, t)| (n, substitute_type(&t, subst)))
                .collect(),
            param_annotated,
            return_type: return_type.map(|t| substitute_type(&t, subst)),
            body: Box::new(substitute_expr(*body, subst, rewrites)),
            parenthesized,
        },
        Some(inner) => Some(Box::new(substitute_expr(*inner, subst, rewrites))),
        Ok(inner) => Ok(Box::new(substitute_expr(*inner, subst, rewrites))),
        Err(inner) => Err(Box::new(substitute_expr(*inner, subst, rewrites))),
        Try(inner) => Try(Box::new(substitute_expr(*inner, subst, rewrites))),
        Throw(inner) => Throw(Box::new(substitute_expr(*inner, subst, rewrites))),
        TryBlock {
            resources,
            body,
            catch_var,
            catch_type,
            catch_types,
            catch_body,
            catch_clauses,
            finally_body,
        } => TryBlock {
            resources: resources
                .into_iter()
                .map(|(n, e)| (n, substitute_expr(e, subst, rewrites)))
                .collect(),
            body: body
                .into_iter()
                .map(|s| substitute_stmt(s, subst, rewrites))
                .collect(),
            catch_var,
            catch_type: catch_type.map(|t| substitute_type(&t, subst)),
            catch_types: catch_types
                .into_iter()
                .map(|t| substitute_type(&t, subst))
                .collect(),
            catch_body: catch_body
                .into_iter()
                .map(|s| substitute_stmt(s, subst, rewrites))
                .collect(),
            catch_clauses: catch_clauses
                .into_iter()
                .map(|c| crate::ast::CatchClause {
                    var: c.var,
                    types: c.types.into_iter().map(|t| substitute_type(&t, subst)).collect(),
                    body: c.body.into_iter().map(|s| substitute_stmt(s, subst, rewrites)).collect(),
                })
                .collect(),
            finally_body: finally_body.map(|stmts| {
                stmts
                    .into_iter()
                    .map(|s| substitute_stmt(s, subst, rewrites))
                    .collect()
            }),
        },
        Tuple(elems) => Tuple(
            elems
                .into_iter()
                .map(|e| substitute_expr(e, subst, rewrites))
                .collect(),
        ),
        TupleIndex { object, index, from_source } => TupleIndex {
            object: Box::new(substitute_expr(*object, subst, rewrites)),
            index,
            from_source,
        },
        NullCoalesce { option, default } => NullCoalesce {
            option: Box::new(substitute_expr(*option, subst, rewrites)),
            default: Box::new(substitute_expr(*default, subst, rewrites)),
        },
        SliceExpr { array, start, end } => SliceExpr {
            array: Box::new(substitute_expr(*array, subst, rewrites)),
            start: Box::new(substitute_expr(*start, subst, rewrites)),
            end: Box::new(substitute_expr(*end, subst, rewrites)),
        },
        PostfixIncr(inner) => PostfixIncr(Box::new(substitute_expr(*inner, subst, rewrites))),
        PostfixDecr(inner) => PostfixDecr(Box::new(substitute_expr(*inner, subst, rewrites))),
        Break => Break,
        Continue => Continue,
        MapLiteral { entries } => MapLiteral {
            entries: entries
                .into_iter()
                .map(|(k, v)| {
                    (
                        substitute_expr(k, subst, rewrites),
                        substitute_expr(v, subst, rewrites),
                    )
                })
                .collect(),
        },
        Rune(c) => Rune(c),
        Var(n) => Var(n),
        Integer(i) => Integer(i),
        Float(f) => Float(f),
        Float32(f) => Float32(f),
        Bool(b) => Bool(b),
        String(s) => String(s),
        Interpolate(parts) => Interpolate(
            parts
                .into_iter()
                .map(|p| match p {
                    crate::ast::InterpolatePart::Literal(s) => {
                        crate::ast::InterpolatePart::Literal(s)
                    }
                    crate::ast::InterpolatePart::Expr(e) => crate::ast::InterpolatePart::Expr(
                        Box::new(substitute_expr(*e, subst, rewrites)),
                    ),
                })
                .collect(),
        ),
        // w113a：泛型模板体内的 `x is C<T>`。目标静态类型是「模板名 + 类型实参」
        // （`Struct("C", [TypeParam T])`），若不代换，单态化后仍带 TypeParam T，
        // `dispatch_class_name` 回落模板名 `C` → 判型恒 false。这里对 `target_ty`
        // 做与 `Cast` 同口径的类型形参代换（`C<T>` → `C<Int64>`），交由下游
        // `dispatch_class_name` 解析到单态化实例名 `C$Int64`。
        IsType { expr, target_ty } => IsType {
            expr: Box::new(substitute_expr(*expr, subst, rewrites)),
            target_ty: substitute_type(&target_ty, subst),
        },
        Expr::None { typed } => Expr::None { typed },
        e => e,
    }
}

fn substitute_pattern(
    pattern: Pattern,
    subst: &HashMap<String, Type>,
    rewrites: &RewriteMap,
) -> Pattern {
    use crate::ast::Pattern::*;
    match pattern {
        Struct { name, fields } => {
            let new_name = rewrites
                .struct_pattern_rewrites
                .get(&name)
                .cloned()
                .unwrap_or(name);
            Struct {
                name: new_name,
                fields: fields
                    .into_iter()
                    .map(|(k, p)| (k, substitute_pattern(p, subst, rewrites)))
                    .collect(),
            }
        }
        Variant {
            enum_name,
            variant_name,
            payload,
        } => Variant {
            enum_name,
            variant_name,
            payload: payload.map(|p| Box::new(substitute_pattern(*p, subst, rewrites))),
        },
        Or(ps) => Or(ps
            .into_iter()
            .map(|p| substitute_pattern(p, subst, rewrites))
            .collect()),
        Tuple(ps) => Tuple(
            ps.into_iter()
                .map(|p| substitute_pattern(p, subst, rewrites))
                .collect(),
        ),
        Range {
            start,
            end,
            inclusive,
        } => Range {
            start,
            end,
            inclusive,
        },
        Literal(l) => Literal(l),
        Binding(n) => Binding(n),
        Wildcard => Wildcard,
        TypeTest { binding, ty } => TypeTest {
            binding,
            ty: substitute_type(&ty, subst),
        },
        Field { object, field } => Field { object, field },
        Guard(expr) => Guard(Box::new(substitute_expr(*expr, subst, rewrites))),
    }
}

fn substitute_match_arm(
    arm: MatchArm,
    subst: &HashMap<String, Type>,
    rewrites: &RewriteMap,
) -> MatchArm {
    MatchArm {
        pattern: substitute_pattern(arm.pattern, subst, rewrites),
        guard: arm
            .guard
            .map(|e| Box::new(substitute_expr(*e, subst, rewrites))),
        body: Box::new(substitute_expr(*arm.body, subst, rewrites)),
    }
}

/// w77b：替换赋值目标中内嵌的表达式（下标、切片、复杂对象字段等）。
///
/// 此前 `Assign` 只替换 value、原样保留 target：`m[K<Int64>(1)] = v` 的键构造
/// 不会被单态化改写成 `K$Int64`，CHIR 构造回退到泛型模板名 `K`——按无 RTTI 头
/// 的模板布局（字段 @0、无 type-id）分配，而结构体方法/`operator ==`按实例布局
/// 读取字段 @4，导致 HashMap 查表恒不等（泛型 struct 键运行期错值）。
/// 这里对 target 内所有表达式施加与 value 相同的代入/改名规则。
fn substitute_assign_target(
    target: AssignTarget,
    subst: &HashMap<String, Type>,
    rewrites: &RewriteMap,
) -> AssignTarget {
    use crate::ast::AssignTarget::*;
    match target {
        Var(n) => Var(n),
        Field { object, field } => Field { object, field },
        FieldPath { base, fields } => FieldPath { base, fields },
        SuperField { field } => SuperField { field },
        Index { array, index } => Index {
            array,
            index: Box::new(substitute_expr(*index, subst, rewrites)),
        },
        IndexPath { base, fields, index } => IndexPath {
            base,
            fields,
            index: Box::new(substitute_expr(*index, subst, rewrites)),
        },
        ExprIndex { expr, index } => ExprIndex {
            expr: Box::new(substitute_expr(*expr, subst, rewrites)),
            index: Box::new(substitute_expr(*index, subst, rewrites)),
        },
        ExprField { object, field } => ExprField {
            object: Box::new(substitute_expr(*object, subst, rewrites)),
            field,
        },
        OptionalField { object, field } => OptionalField {
            object: Box::new(substitute_expr(*object, subst, rewrites)),
            field,
        },
        Slice { array, start, end } => Slice {
            array: Box::new(substitute_expr(*array, subst, rewrites)),
            start: Box::new(substitute_expr(*start, subst, rewrites)),
            end: Box::new(substitute_expr(*end, subst, rewrites)),
        },
        Tuple(targets) => Tuple(
            targets
                .into_iter()
                .map(|t| substitute_assign_target(t, subst, rewrites))
                .collect(),
        ),
    }
}

fn substitute_stmt(stmt: Stmt, subst: &HashMap<String, Type>, rewrites: &RewriteMap) -> Stmt {
    use crate::ast::Stmt::*;
    match stmt {
        Let { pattern, ty, value } => Let {
            pattern: substitute_pattern(pattern, subst, rewrites),
            ty: ty.map(|t| substitute_type(&t, subst)),
            value: substitute_expr(value, subst, rewrites),
        },
        Var { pattern, ty, value } => Var {
            pattern: substitute_pattern(pattern, subst, rewrites),
            ty: ty.map(|t| substitute_type(&t, subst)),
            value: substitute_expr(value, subst, rewrites),
        },
        Assign { target, value } => Assign {
            target: substitute_assign_target(target, subst, rewrites),
            value: substitute_expr(value, subst, rewrites),
        },
        Expr(e) => Expr(substitute_expr(e, subst, rewrites)),
        Return(opt) => Return(opt.map(|e| substitute_expr(e, subst, rewrites))),
        While { cond, body } => While {
            cond: substitute_expr(cond, subst, rewrites),
            body: body
                .into_iter()
                .map(|s| substitute_stmt(s, subst, rewrites))
                .collect(),
        },
        WhileLet {
            pattern,
            expr,
            body,
        } => WhileLet {
            pattern: substitute_pattern(pattern, subst, rewrites),
            expr: Box::new(substitute_expr(*expr, subst, rewrites)),
            body: body
                .into_iter()
                .map(|s| substitute_stmt(s, subst, rewrites))
                .collect(),
        },
        For {
            var,
            iterable,
            body,
        } => For {
            var,
            iterable: substitute_expr(iterable, subst, rewrites),
            body: body
                .into_iter()
                .map(|s| substitute_stmt(s, subst, rewrites))
                .collect(),
        },
        Loop { body } => Loop {
            body: body
                .into_iter()
                .map(|s| substitute_stmt(s, subst, rewrites))
                .collect(),
        },
        Break => Break,
        Continue => Continue,
        Assert { left, right, line } => Assert {
            left: substitute_expr(left, subst, rewrites),
            right: substitute_expr(right, subst, rewrites),
            line,
        },
        Expect { left, right, line } => Expect {
            left: substitute_expr(left, subst, rewrites),
            right: substitute_expr(right, subst, rewrites),
            line,
        },
        DoWhile { body, cond } => DoWhile {
            body: body
                .into_iter()
                .map(|s| substitute_stmt(s, subst, rewrites))
                .collect(),
            cond: substitute_expr(cond, subst, rewrites),
        },
        Const { name, ty, value } => Const {
            name,
            ty: ty.map(|t| substitute_type(&t, subst)),
            value: substitute_expr(value, subst, rewrites),
        },
        UnsafeBlock { body } => UnsafeBlock {
            body: body
                .into_iter()
                .map(|s| substitute_stmt(s, subst, rewrites))
                .collect(),
        },
        LocalFunc(f) => LocalFunc(crate::ast::Function {
            is_unsafe: false,
            is_mut: false,
            is_c_func: false,
            is_const: false,
            visibility: f.visibility.clone(),
            name: f.name.clone(),
            type_params: f.type_params.clone(),
            constraints: f.constraints.clone(),
            params: f
                .params
                .iter()
                .map(|p| crate::ast::Param {
                    name: p.name.clone(),
                    ty: substitute_type(&p.ty, subst),
                    default: p
                        .default
                        .as_ref()
                        .map(|e| substitute_expr(e.clone(), subst, rewrites)),
                    variadic: p.variadic,
                    is_named: p.is_named,
                    is_inout: p.is_inout,
                })
                .collect(),
            return_type: f.return_type.as_ref().map(|t| substitute_type(t, subst)),
            throws: f.throws.clone(),
            body: f
                .body
                .into_iter()
                .map(|s| substitute_stmt(s, subst, rewrites))
                .collect(),
            extern_import: f.extern_import.clone(),
        }),
    }
}

/// 重写映射：(原名, 类型实参) -> 单态化后名
/// w138c：泛型函数定义（供隐式类型实参推断 / 调用点改名）。
#[derive(Clone)]
struct GenericFnDef {
    name: String,
    type_params: Vec<String>,
    params: Vec<Param>,
    ret: Option<Type>,
}

struct RewriteMap {
    func_rewrites: HashMap<(String, Vec<Type>), String>,
    struct_rewrites: HashMap<(String, Vec<Type>), String>,
    struct_pattern_rewrites: HashMap<String, String>,
    /// w72c：方法级泛型实例化。键为 (方法短名, 方法级类型实参)，值为修饰后的方法
    /// 短名（如 `map$Int64`）。仅用于调用点 `obj.method<T>(...)` 的方法名改写。
    method_renames: HashMap<(String, Vec<Type>), String>,
    /// w120b：接口静态泛型方法的裸调用改名（`interface I { static func twice<T>` 体内
    /// `id<T>(...)` → `id$Int64`）。键为 (方法短名, 方法级类型实参)，值同 `Name$Args`
    /// 短名。仅作用于 `Expr::Call`（无 receiver），避免误改普通方法调用。
    bare_static_renames: HashMap<(String, Vec<Type>), String>,
    /// w121a：泛型接口名集合。`I<Int64>.id(...)` 的 owner 是 `Call{name:"I",
    /// type_args:[Int64], args:[]}`；调用点重写不得像普通函数调用那样清空类型
    /// 实参，否则 lowering 无法把 owner 类型实参与接口名重新组合。
    iface_prefix_names: HashSet<String>,
    /// w138c：泛型函数定义表（名字 → 重载候选，按 arity 区分）。无显式类型实参的
    /// 泛型调用在改写期按字面量实参推断类型实参并改名为单态化名，使后续 λ 预扫描
    /// 能查到特化形参类型（`{ s => ... }` 注入 String 而非默认 Int64）。
    generic_fn_defs: HashMap<String, Vec<GenericFnDef>>,
}

/// w76b（D4）：把泛型接口默认方法（形参/返回/体）按实现实参特化。
///
/// 供 CHIR lowering 为每个「实现泛型接口的类/struct」合成 `C.method` 默认方法
/// （cjc 语义：默认方法体经实现类实例调用，T 已代入）。无显式调用名改写，
/// 故使用空 RewriteMap。
pub(crate) fn specialize_interface_method(
    params: &[Param],
    return_type: &Option<Type>,
    body: &[Stmt],
    subst: &HashMap<String, Type>,
) -> (Vec<Param>, Option<Type>, Vec<Stmt>) {
    let rewrites = RewriteMap {
        func_rewrites: HashMap::new(),
        struct_rewrites: HashMap::new(),
        struct_pattern_rewrites: HashMap::new(),
        method_renames: HashMap::new(),
        bare_static_renames: HashMap::new(),
        iface_prefix_names: HashSet::new(),
        generic_fn_defs: HashMap::new(),
    };
    let params: Vec<Param> = params
        .iter()
        .map(|p| Param {
            name: p.name.clone(),
            ty: substitute_type(&p.ty, subst),
            default: p
                .default
                .as_ref()
                .map(|d| substitute_expr(d.clone(), subst, &rewrites)),
            variadic: p.variadic,
            is_named: p.is_named,
            is_inout: p.is_inout,
        })
        .collect();
    let return_type = return_type.as_ref().map(|t| substitute_type(t, subst));
    let body: Vec<Stmt> = body
        .iter()
        .cloned()
        .map(|s| substitute_stmt(s, subst, &rewrites))
        .collect();
    (params, return_type, body)
}

/// 收集所有需要的泛型实例化
fn collect_instantiations(
    program: &Program,
) -> (
    HashSet<(String, Vec<Type>)>,
    HashSet<(String, Vec<Type>)>,
    HashSet<(String, Vec<Type>)>,
    HashSet<(String, Vec<Type>)>,
) {
    let mut func_insts = HashSet::new();
    let mut struct_insts = HashSet::new();
    let mut enum_insts = HashSet::new();
    let mut class_insts = HashSet::new();

    let generic_functions: std::collections::HashMap<_, _> = program
        .functions
        .iter()
        .filter(|f| !f.type_params.is_empty() && f.extern_import.is_none())
        .map(|f| (f.name.clone(), f.type_params.len()))
        .collect();

    let generic_structs: std::collections::HashMap<_, _> = program
        .structs
        .iter()
        .filter(|s| !s.type_params.is_empty())
        .map(|s| (s.name.clone(), s.type_params.len()))
        .collect();

    let generic_enums: std::collections::HashMap<_, _> = program
        .enums
        .iter()
        .filter(|e| !e.type_params.is_empty())
        .map(|e| (e.name.clone(), e.type_params.len()))
        .collect();

    let generic_classes: std::collections::HashMap<_, _> = program
        .classes
        .iter()
        .filter(|c| !c.type_params.is_empty())
        .map(|c| (c.name.clone(), c.type_params.len()))
        .collect();

    fn visit_expr(
        expr: &Expr,
        gf: &std::collections::HashMap<String, usize>,
        gs: &std::collections::HashMap<String, usize>,
        ge: &std::collections::HashMap<String, usize>,
        gc: &std::collections::HashMap<String, usize>,
        fi: &mut HashSet<(String, Vec<Type>)>,
        si: &mut HashSet<(String, Vec<Type>)>,
        ei: &mut HashSet<(String, Vec<Type>)>,
        ci: &mut HashSet<(String, Vec<Type>)>,
    ) {
        use crate::ast::Expr::*;
        match expr {
            Call {
                name, type_args, args, ..
            } => {
                if let Option::Some(tas) = type_args.as_ref() {
                    // w76a（D1）：类型实参含未绑定 TypeParam 的调用不是合法实例
                    // （如泛型模板方法体内的 `wrap<U>(out)`）；收集它会生成
                    // `Wrap$U` 之类伪单态化类，其方法返回类型残留 TypeParam，
                    // 在虚派发 / 隐式实例推断中污染候选（返回 `Wrap<U>`）。
                    if tas.iter().any(contains_type_param) {
                        return;
                    }
                    if let Option::Some(n) = gf.get(name) {
                        if *n == tas.len() {
                            fi.insert((name.clone(), tas.clone()));
                        }
                    }
                    if let Option::Some(n) = gc.get(name) {
                        if *n == tas.len() {
                            ci.insert((name.clone(), tas.clone()));
                        }
                    }
                    // w107c：`G<Int64>.staticFunc(args)` 的类型前缀在 AST 中是
                    // `Call { name: "G", type_args: [Int64], args: [] }`（MethodCall
                    // 的 object）。此前只收集类实例，泛型 struct 的静态前缀调用
                    // 不驱动 `G$Int64` 单态化 → 调用回退为把 `G<Int64>` 当实例接收
                    // 者（多传一个占位 this、实参整体错位/截断）。空实参的
                    // 类型前缀即 struct 实例引用，补收 struct 实例即可生成
                    // `G$Int64.staticFunc` 走正确的静态解析。
                    if args.is_empty() {
                        if let Option::Some(n) = gs.get(name) {
                            if *n == tas.len() {
                                si.insert((name.clone(), tas.clone()));
                            }
                        }
                        // w109a：`E<Int64>.Variant(...)` 的类型前缀在 AST 中同样是
                        // `Call { name: "E", type_args: [Int64], args: [] }`（MethodCall
                        // 的 object）。此前只补收 struct/class，泛型枚举的实例不被驱动
                        // 单态化：`let i: I = E<Int64>.G(3)` 只生成模板 `E.get`，接口
                        // 默认方法（`twice` 等）的实现无从解析 → 调用降为零值。补收
                        // 枚举实例，生成 `E$Int64` 及其特化方法/接口默认方法。
                        if let Option::Some(n) = ge.get(name) {
                            if *n == tas.len() {
                                ei.insert((name.clone(), tas.clone()));
                            }
                        }
                    }
                }
            }
            // w150a：泛型函数名带显式类型实参但不调用时作为一等值
            //（`let f = id<Int64>`，AST 为 `GenericFunctionRef`）。此前只收集
            // `Call`/`StructInit`/`ConstructorCall`/`VariantConst`，值位置的
            // 泛型实例不被收集 → 不生成 `id$Int64`，CHIR 侧无 thunk 可绑定，
            // 运行期无输出。补收该形态以驱动函数单态化。
            GenericFunctionRef { name, type_args } => {
                if type_args.iter().any(contains_type_param) {
                    return;
                }
                if let Option::Some(n) = gf.get(name.as_str()) {
                    if *n == type_args.len() {
                        fi.insert((name.clone(), type_args.clone()));
                    }
                }
            }
            StructInit {
                name, type_args, ..
            } => {
                if let Option::Some(tas) = type_args.as_ref() {
                    if tas.iter().any(contains_type_param) {
                        return;
                    }
                    if let Option::Some(n) = gs.get(name) {
                        if *n == tas.len() {
                            si.insert((name.clone(), tas.clone()));
                        }
                    }
                    // 也检查泛型类
                    if let Option::Some(n) = gc.get(name) {
                        if *n == tas.len() {
                            ci.insert((name.clone(), tas.clone()));
                        }
                    }
                }
            }
            ConstructorCall {
                name, type_args, ..
            } => {
                if let Option::Some(tas) = type_args.as_ref() {
                    if tas.iter().any(contains_type_param) {
                        return;
                    }
                    if let Option::Some(n) = gs.get(name) {
                        if *n == tas.len() {
                            si.insert((name.clone(), tas.clone()));
                        }
                    }
                    // 也检查泛型枚举
                    if let Option::Some(n) = ge.get(name) {
                        if *n == tas.len() {
                            ei.insert((name.clone(), tas.clone()));
                        }
                    }
                    // 也检查泛型类
                    if let Option::Some(n) = gc.get(name) {
                        if *n == tas.len() {
                            ci.insert((name.clone(), tas.clone()));
                        }
                    }
                }
            }
            // w74c（D6）：显式类型实参的枚举变体构造 `Rslt<Int64,String>.Ok(7)`
            // 必须驱动泛型枚举实例化（此前只收集 Call/StructInit/ConstructorCall，
            // 枚举实例永不生成 → 枚举方法回退到泛型模板，载荷绑定类型为 TypeParam，
            // toString 输出空/NUL）。
            VariantConst {
                enum_name, type_args, ..
            } => {
                if let Option::Some(tas) = type_args.as_ref() {
                    if tas.iter().any(contains_type_param) {
                        return;
                    }
                    if let Option::Some(n) = ge.get(enum_name) {
                        if *n == tas.len() {
                            ei.insert((enum_name.clone(), tas.clone()));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// w139a：扫描一段语句（泛型类方法体/构造体/字段默认值），把其中携带
    /// **显式类型实参**的调用/构造点代入当前实例的替换表后交给 `visit_expr` 收集。
    ///
    /// 此前只有泛型**函数**体做这类扫描：泛型类方法体内的
    /// `return ArrIter<T>(data)`（T 已由 `class Base<T>` 的单态实例绑定为 Int64）
    /// 不会驱动 `ArrIter$Int64` 实例化，运行期只有泛型模板布局，且虚派发候选
    /// 跳过模板 → for-in 的 `next()` 回退到内建数组迭代器三元组布局（越界读）。
    fn scan_body_insts(
        body: &[Stmt],
        params: &[Param],
        subst: &HashMap<String, Type>,
        program: &Program,
        gf: &std::collections::HashMap<String, usize>,
        gs: &std::collections::HashMap<String, usize>,
        ge: &std::collections::HashMap<String, usize>,
        gc: &std::collections::HashMap<String, usize>,
        fi: &mut HashSet<(String, Vec<Type>)>,
        si: &mut HashSet<(String, Vec<Type>)>,
        ei: &mut HashSet<(String, Vec<Type>)>,
        ci: &mut HashSet<(String, Vec<Type>)>,
    ) {
        // w155c：本方法体可见的局部静态类型（形参 + 带注解的 let/var/const，
        // 已代入外层类实例的类型实参）。供无显式类型实参的泛型类构造点推断
        // 类级类型实参（`SpanningTreeImpl<E>(edges, weight)` 的 `edges` 是
        // 形参/局部 `Set<E>`，代入后 `Set<DWE>` → 推出 E=DWE）。
        let mut locals: HashMap<String, Type> = HashMap::new();
        for p in params {
            locals.insert(p.name.clone(), substitute_type(&p.ty, subst));
        }
        fn collect_let_tys(
            body: &[Stmt],
            subst: &HashMap<String, Type>,
            out: &mut HashMap<String, Type>,
        ) {
            for s in body {
                match s {
                    Stmt::Let { pattern, ty: Option::Some(t), .. }
                    | Stmt::Var { pattern, ty: Option::Some(t), .. } => {
                        if let Pattern::Binding(n) = pattern {
                            out.insert(n.clone(), substitute_type(t, subst));
                        }
                    }
                    Stmt::Const { name, ty: Option::Some(t), .. } => {
                        out.insert(name.clone(), substitute_type(t, subst));
                    }
                    Stmt::While { body, .. }
                    | Stmt::DoWhile { body, .. }
                    | Stmt::For { body, .. }
                    | Stmt::Loop { body }
                    | Stmt::UnsafeBlock { body }
                    | Stmt::WhileLet { body, .. } => collect_let_tys(body, subst, out),
                    _ => {}
                }
            }
        }
        collect_let_tys(body, subst, &mut locals);
        let mut visit = |e: &Expr| {
            // w155c：无显式类型实参的泛型类构造（`Ctor(a, b)`，parser 给
            // type_args=None）。此前该类实例从不进入 class_insts（模板无单态化
            // 副本）：构造点退回 StructNew 模板布局、接口虚派发无候选（方法调用
            // 恒零值），且字段按声明序而非 ctor 形参序写入（值互换）。此处按
            // 构造形参 × 实参静态类型（形参/局部注解，已代入 subst）推断类级
            // 类型实参，把具体实例并入收集集。
            if let Expr::ConstructorCall {
                name, type_args: Option::None, args, named_args,
            } = e
            {
                if let Option::Some(def) = program
                    .classes
                    .iter()
                    .find(|c| &c.name == name && !c.type_params.is_empty())
                {
                    let init_sets: Vec<&Vec<Param>> = def
                        .init
                        .iter()
                        .map(|i| &i.params)
                        .chain(def.inits.iter().map(|i| &i.params))
                        .collect();
                    if let Option::Some(ps) = init_sets
                        .into_iter()
                        .find(|ps| ps.len() == args.len() + named_args.len())
                    {
                        if let Option::Some(tas) = infer_tas_for_params_ctx(
                            &def.type_params,
                            ps,
                            args,
                            named_args,
                            &locals,
                            &HashMap::new(),
                        ) {
                            if !tas.iter().any(contains_type_param) {
                                ci.insert((name.clone(), tas));
                            }
                        }
                    }
                }
                return;
            }
            let promoted: Option<Expr> = match e {
                Expr::Call { name, type_args: Option::Some(tas), .. } => {
                    Option::Some(Expr::Call {
                        name: name.clone(),
                        type_args: Option::Some(
                            tas.iter().map(|t| substitute_type(t, subst)).collect(),
                        ),
                        args: Vec::new(),
                        named_args: Vec::new(),
                    })
                }
                Expr::StructInit { name, type_args: Option::Some(tas), .. } => {
                    Option::Some(Expr::StructInit {
                        name: name.clone(),
                        type_args: Option::Some(
                            tas.iter().map(|t| substitute_type(t, subst)).collect(),
                        ),
                        fields: Vec::new(),
                    })
                }
                Expr::ConstructorCall { name, type_args: Option::Some(tas), .. } => {
                    Option::Some(Expr::ConstructorCall {
                        name: name.clone(),
                        type_args: Option::Some(
                            tas.iter().map(|t| substitute_type(t, subst)).collect(),
                        ),
                        args: Vec::new(),
                        named_args: Vec::new(),
                    })
                }
                Expr::VariantConst { enum_name, type_args: Option::Some(tas), .. } => {
                    Option::Some(Expr::VariantConst {
                        enum_name: enum_name.clone(),
                        variant_name: String::new(),
                        arg: Option::None,
                        type_args: Option::Some(
                            tas.iter().map(|t| substitute_type(t, subst)).collect(),
                        ),
                    })
                }
                // w150a：泛型函数值引用 `let f = id<T>`（GenericFunctionRef）也要
                // 代入外层实例的类型实参后重收集，否则泛型函数体内取泛型函数值
                // 不会驱动 `id$Int64` 单态化（chir 无 thunk 可绑定 → 值恒 0）。
                Expr::GenericFunctionRef { name, type_args } => {
                    Option::Some(Expr::GenericFunctionRef {
                        name: name.clone(),
                        type_args: type_args
                            .iter()
                            .map(|t| substitute_type(t, subst))
                            .collect(),
                    })
                }
                _ => Option::None,
            };
            let target: &Expr = promoted.as_ref().unwrap_or(e);
            visit_expr(target, gf, gs, ge, gc, fi, si, ei, ci)
        };
        for stmt in body {
            stmt.walk(&mut visit);
        }
    }

    // P2: 从类型注解中收集泛型实例化
    fn collect_from_type(
        ty: &Type,
        gs: &std::collections::HashMap<String, usize>,
        ge: &std::collections::HashMap<String, usize>,
        gc: &std::collections::HashMap<String, usize>,
        si: &mut HashSet<(String, Vec<Type>)>,
        ei: &mut HashSet<(String, Vec<Type>)>,
        ci: &mut HashSet<(String, Vec<Type>)>,
    ) {
        match ty {
            Type::Struct(name, args) if !args.is_empty() => {
                // w76a（D1）：含未绑定 TypeParam 的类型注解不是合法实例（如泛型模板
                // 方法签名 `Wrap<U>` 中的 `Wrap<U>`），跳过以免生成 `Wrap$U` 伪类，
                // 其方法返回类型残留 TypeParam 污染虚派发候选集。
                if args.iter().any(contains_type_param) {
                    return;
                }
                if let Some(n) = gs.get(name) {
                    if *n == args.len() {
                        si.insert((name.clone(), args.clone()));
                    }
                }
                if let Some(n) = ge.get(name) {
                    if *n == args.len() {
                        ei.insert((name.clone(), args.clone()));
                    }
                }
                if let Some(n) = gc.get(name) {
                    if *n == args.len() {
                        ci.insert((name.clone(), args.clone()));
                    }
                }
                // 递归处理类型参数
                for arg in args {
                    collect_from_type(arg, gs, ge, gc, si, ei, ci);
                }
            }
            Type::Array(inner) | Type::Option(inner) | Type::Slice(inner) => {
                collect_from_type(inner, gs, ge, gc, si, ei, ci);
            }
            Type::Map(k, v) => {
                collect_from_type(k, gs, ge, gc, si, ei, ci);
                collect_from_type(v, gs, ge, gc, si, ei, ci);
            }
            Type::Result(ok, err) => {
                collect_from_type(ok, gs, ge, gc, si, ei, ci);
                collect_from_type(err, gs, ge, gc, si, ei, ci);
            }
            Type::Tuple(types) => {
                for t in types {
                    collect_from_type(t, gs, ge, gc, si, ei, ci);
                }
            }
            Type::Function { params, ret } => {
                for p in params {
                    collect_from_type(p, gs, ge, gc, si, ei, ci);
                }
                if let Some(r) = ret.as_ref() {
                    collect_from_type(r, gs, ge, gc, si, ei, ci);
                }
            }
            _ => {}
        }
    }

    // w74c（D6）：递归收集语句块中 Let/Var/Const 类型注解引用的泛型实例
    // （含嵌套循环块与局部函数体）。
    fn collect_from_stmts(
        stmts: &[Stmt],
        gs: &std::collections::HashMap<String, usize>,
        ge: &std::collections::HashMap<String, usize>,
        gc: &std::collections::HashMap<String, usize>,
        si: &mut HashSet<(String, Vec<Type>)>,
        ei: &mut HashSet<(String, Vec<Type>)>,
        ci: &mut HashSet<(String, Vec<Type>)>,
    ) {
        for stmt in stmts {
            match stmt {
                Stmt::Let { ty: Some(ty), .. }
                | Stmt::Var { ty: Some(ty), .. }
                | Stmt::Const { ty: Some(ty), .. } => {
                    collect_from_type(ty, gs, ge, gc, si, ei, ci);
                }
                Stmt::While { body, .. }
                | Stmt::DoWhile { body, .. }
                | Stmt::For { body, .. }
                | Stmt::Loop { body }
                | Stmt::UnsafeBlock { body } => {
                    collect_from_stmts(body, gs, ge, gc, si, ei, ci)
                }
                Stmt::WhileLet { body, .. } => collect_from_stmts(body, gs, ge, gc, si, ei, ci),
                Stmt::LocalFunc(f) => collect_from_stmts(&f.body, gs, ge, gc, si, ei, ci),
                _ => {}
            }
        }
    }

    for func in &program.functions {
        for stmt in &func.body {
            let mut visit = |e: &Expr| {
                visit_expr(
                    e,
                    &generic_functions,
                    &generic_structs,
                    &generic_enums,
                    &generic_classes,
                    &mut func_insts,
                    &mut struct_insts,
                    &mut enum_insts,
                    &mut class_insts,
                )
            };
            stmt.walk(&mut visit);
        }
    }

    // P2.1: 扫描函数参数和返回类型
    for func in &program.functions {
        for param in &func.params {
            collect_from_type(
                &param.ty,
                &generic_structs,
                &generic_enums,
                &generic_classes,
                &mut struct_insts,
                &mut enum_insts,
                &mut class_insts,
            );
        }
        if let Some(ret) = &func.return_type {
            collect_from_type(
                ret,
                &generic_structs,
                &generic_enums,
                &generic_classes,
                &mut struct_insts,
                &mut enum_insts,
                &mut class_insts,
            );
        }
    }

    // P2.1: 扫描结构体字段类型
    for st in &program.structs {
        for field in &st.fields {
            collect_from_type(
                &field.ty,
                &generic_structs,
                &generic_enums,
                &generic_classes,
                &mut struct_insts,
                &mut enum_insts,
                &mut class_insts,
            );
        }
    }

    // P2.1: 扫描类字段类型
    for cls in &program.classes {
        for field in &cls.fields {
            collect_from_type(
                &field.ty,
                &generic_structs,
                &generic_enums,
                &generic_classes,
                &mut struct_insts,
                &mut enum_insts,
                &mut class_insts,
            );
        }
    }

    // P2.2 (w74c D6)：局部变量/常量类型注解中的泛型枚举实例。
    // `let o: Rslt<Int64,String>` 是枚举实例最常见来源；此前只从函数签名/字段收集，
    // 遗漏局部注解，使 `Rslt<Int64,String>.render()` 解析不到特化方法而回退到泛型
    // 模板（载荷绑定为 TypeParam，toString 输出空/NUL）。仅收集枚举，保持结构体/类
    // 实例收集范围不变（最小影响面）。
    {
        let mut dummy_si: HashSet<(String, Vec<Type>)> = HashSet::new();
        let mut dummy_ci: HashSet<(String, Vec<Type>)> = HashSet::new();
        for func in &program.functions {
            collect_from_stmts(
                &func.body,
                &generic_structs,
                &generic_enums,
                &generic_classes,
                &mut dummy_si,
                &mut enum_insts,
                &mut dummy_ci,
            );
        }
    }

    // w75b（项 5）：类/结构体/extend/接口默认体的方法体（含构造函数、static_init、
    // deinit）中出现的泛型构造/调用实参同样要收集。此前只扫描顶层函数体，使
    // `class A { static func make() { PublicGeneric<Float32>(1.5) } }` 的
    // `PublicGeneric<Float32>` 实例不生成，构造落回泛型模板（Float32 载荷被按
    // Int64 处理 → 输出 1）。迭代到不动点（方法体内可能引出新的泛型实例）。
    loop {
        let before = func_insts.len() + struct_insts.len()
            + enum_insts.len() + class_insts.len();
        {
            let mut scan = |stmts: &[Stmt],
                            fi: &mut HashSet<(String, Vec<Type>)>,
                            si: &mut HashSet<(String, Vec<Type>)>,
                            ei: &mut HashSet<(String, Vec<Type>)>,
                            ci: &mut HashSet<(String, Vec<Type>)>| {
                for stmt in stmts {
                    let mut visit = |e: &Expr| {
                        visit_expr(
                            e,
                            &generic_functions,
                            &generic_structs,
                            &generic_enums,
                            &generic_classes,
                            fi, si, ei, ci,
                        )
                    };
                    stmt.walk(&mut visit);
                }
            };
            for c in &program.classes {
                for m in &c.methods {
                    scan(&m.func.body, &mut func_insts, &mut struct_insts,
                         &mut enum_insts, &mut class_insts);
                }
                if let Some(i) = &c.init {
                    scan(&i.body, &mut func_insts, &mut struct_insts,
                         &mut enum_insts, &mut class_insts);
                }
                for i in &c.inits {
                    scan(&i.body, &mut func_insts, &mut struct_insts,
                         &mut enum_insts, &mut class_insts);
                }
                if let Some(d) = &c.deinit {
                    scan(d, &mut func_insts, &mut struct_insts,
                         &mut enum_insts, &mut class_insts);
                }
                if let Some(s) = &c.static_init {
                    scan(s, &mut func_insts, &mut struct_insts,
                         &mut enum_insts, &mut class_insts);
                }
            }
            for s in &program.structs {
                for i in &s.inits {
                    scan(&i.body, &mut func_insts, &mut struct_insts,
                         &mut enum_insts, &mut class_insts);
                }
            }
            for e in &program.extends {
                for m in &e.methods {
                    scan(&m.body, &mut func_insts, &mut struct_insts,
                         &mut enum_insts, &mut class_insts);
                }
            }
            for it in &program.interfaces {
                for m in &it.methods {
                    if let Some(b) = &m.default_body {
                        scan(b, &mut func_insts, &mut struct_insts,
                             &mut enum_insts, &mut class_insts);
                    }
                }
            }
        }
        let after = func_insts.len() + struct_insts.len()
            + enum_insts.len() + class_insts.len();
        if after == before {
            break;
        }
    }

    // P3.1: 从无显式 type_args 的调用点推断泛型函数实例化

    /// 类型统一：将 pattern 中的 TypeParam 绑定到 concrete 中的具体类型
    fn unify_type(pattern: &Type, concrete: &Type, bindings: &mut HashMap<String, Type>) {
        match (pattern, concrete) {
            (Type::TypeParam(name), ty) if !matches!(ty, Type::TypeParam(_)) => {
                bindings.entry(name.clone()).or_insert_with(|| ty.clone());
            }
            (Type::Array(p), Type::Array(c)) => unify_type(p, c, bindings),
            (Type::Option(p), Type::Option(c)) => unify_type(p, c, bindings),
            // w153c：与 unify_static_tp 同——`Option<T>` 糖形态与
            // `Struct("Option", [T])` 注解形态互认同义，用于实例收集期。
            (Type::Struct(pn, pa), Type::Option(c)) if pn == "Option" && pa.len() == 1 => {
                unify_type(&pa[0], c, bindings)
            }
            (Type::Option(p), Type::Struct(cn, ca)) if cn == "Option" && ca.len() == 1 => {
                unify_type(p, &ca[0], bindings)
            }
            (Type::Slice(p), Type::Slice(c)) => unify_type(p, c, bindings),
            (Type::Struct(pn, pa), Type::Struct(cn, ca)) if pn == cn => {
                for (p, c) in pa.iter().zip(ca.iter()) {
                    unify_type(p, c, bindings);
                }
            }
            (Type::Map(pk, pv), Type::Map(ck, cv)) => {
                unify_type(pk, ck, bindings);
                unify_type(pv, cv, bindings);
            }
            (Type::Result(po, pe), Type::Result(co, ce)) => {
                unify_type(po, co, bindings);
                unify_type(pe, ce, bindings);
            }
            (Type::Tuple(pts), Type::Tuple(cts)) => {
                for (p, c) in pts.iter().zip(cts.iter()) {
                    unify_type(p, c, bindings);
                }
            }
            (
                Type::Function { params: pp, ret: pr },
                Type::Function { params: cp, ret: cr },
            ) => {
                for (p, c) in pp.iter().zip(cp.iter()) {
                    unify_type(p, c, bindings);
                }
                if let (Some(pr_inner), Some(cr_inner)) =
                    (pr.as_ref().as_ref(), cr.as_ref().as_ref())
                {
                    unify_type(pr_inner, cr_inner, bindings);
                }
            }
            _ => {}
        }
    }

    /// w138c：泛型函数定义缓存（供隐式类型实参推断递归使用）。
    ///
    /// （定义在模块作用域，供改写期与推断期共用，见 `GenericFnDef`。）

    /// w138c：带泛型函数定义表与递归深度上限的推断。
    ///
    /// 新增 `Expr::Call` 分支：此前泛型调用的返回类型无法在 monomorph 阶段
    /// 推断，`id(wrap("k"))` / `firstOf(pair(...))` 这类**嵌套泛型调用实参**
    /// 不生成外层实例（`id$Array_String`），调用点落到泛型模板后按 Int64
    /// 处理 String 载荷（打印指针/越界）。此处按被调泛型定义统一形参，
    /// 代入返回类型得到具体类型（限制递归深度防御自递归）。
    fn infer_expr_type_ext(
        expr: &Expr,
        locals: &HashMap<String, Type>,
        gf: &[GenericFnDef],
        depth: u32,
    ) -> Option<Type> {
        match expr {
            Expr::Integer(_) => Some(Type::Int64),
            Expr::Float(_) => Some(Type::Float64),
            Expr::Float32(_) => Some(Type::Float32),
            Expr::Bool(_) => Some(Type::Bool),
            Expr::Rune(_) => Some(Type::Rune),
            Expr::String(_) | Expr::Interpolate(_) => Some(Type::String),
            Expr::Var(name) => locals.get(name).cloned(),
            Expr::ConstructorCall { name, type_args, .. } => Some(Type::Struct(
                name.clone(),
                type_args.clone().unwrap_or_default(),
            )),
            Expr::StructInit { name, type_args, .. } => Some(Type::Struct(
                name.clone(),
                type_args.clone().unwrap_or_default(),
            )),
            Expr::Array(elems) => elems
                .first()
                .and_then(|e| infer_expr_type_ext(e, locals, gf, depth))
                .map(|t| Type::Array(Box::new(t))),
            Expr::Some(e) => infer_expr_type_ext(e.as_ref(), locals, gf, depth)
                .map(|t| Type::Option(Box::new(t))),
            Expr::Lambda { params, return_type, .. } => {
                let param_types: Vec<Type> = params.iter().map(|(_, ty)| ty.clone()).collect();
                Some(Type::Function {
                    params: param_types,
                    ret: Box::new(return_type.clone()),
                })
            }
            Expr::Cast { target_ty, .. } => Some(target_ty.clone()),
            // w228a：静态浮点常量实参（`Float16/32/64.Max/Min/NaN/Inf`）。
            // 此前该收集路径（infer_expr_type_ext）缺此臂 → `less(Float64.Max,
            // Float64.Max)` 这类「全部实参都是静态常量」的隐式泛型调用不生成
            // 特化实例，调用点查不到 `less$Float64` 而落模板（f64→i64 截断 trap）。
            Expr::Field { object, field } => match object.as_ref() {
                Expr::Var(tn) => match tn.as_str() {
                    "Float16" if matches!(field.as_str(), "Max" | "Min" | "NaN" | "Inf") => {
                        Some(Type::Float16)
                    }
                    "Float32" if matches!(field.as_str(), "Max" | "Min" | "NaN" | "Inf") => {
                        Some(Type::Float32)
                    }
                    "Float64" if matches!(field.as_str(), "Max" | "Min" | "NaN" | "Inf") => {
                        Some(Type::Float64)
                    }
                    _ => None,
                },
                _ => None,
            },
            // w131c：元组字面量作为泛型调用实参时推断 `(T1, T2, ...)`，
            // 使 `idt((1, "one"))` 能生成 `idt$Tuple_Int64_String` 实例；
            // 此前该形态无实例，调用点落到错误模板（q[0] 越界异常）。
            Expr::Tuple(elems) => elems
                .iter()
                .map(|e| infer_expr_type_ext(e, locals, gf, depth))
                .collect::<Option<Vec<Type>>>()
                .map(Type::Tuple),
            // w138c：泛型函数调用的返回类型（含命名实参）。
            Expr::Call { name, type_args, args, named_args, .. } => {
                if depth >= 8 {
                    return None;
                }
                let def = gf.iter().find(|d| &d.name == name)?;
                let mut bindings: HashMap<String, Type> = HashMap::new();
                match type_args {
                    Some(tas) if tas.len() == def.type_params.len() => {
                        for (tp, ta) in def.type_params.iter().zip(tas.iter()) {
                            bindings.insert(tp.clone(), ta.clone());
                        }
                    }
                    Some(_) => return None,
                    None => {
                        for (param, arg) in def.params.iter().zip(args.iter()) {
                            if let Some(ty) = infer_expr_type_ext(arg, locals, gf, depth + 1) {
                                unify_type(&param.ty, &ty, &mut bindings);
                            }
                        }
                        for (n, arg) in named_args.iter() {
                            if let Some(param) = def.params.iter().find(|p| &p.name == n) {
                                if let Some(ty) =
                                    infer_expr_type_ext(arg, locals, gf, depth + 1)
                                {
                                    unify_type(&param.ty, &ty, &mut bindings);
                                }
                            }
                        }
                    }
                }
                let type_args: Option<Vec<Type>> = def
                    .type_params
                    .iter()
                    .map(|p| bindings.get(p).cloned())
                    .collect();
                let type_args = type_args?;
                if type_args.iter().any(|t| matches!(t, Type::TypeParam(_))) {
                    return None;
                }
                let subst: HashMap<String, Type> = def
                    .type_params
                    .iter()
                    .cloned()
                    .zip(type_args.into_iter())
                    .collect();
                def.ret.as_ref().map(|r| substitute_type(r, &subst))
            }
            _ => None,
        }
    }

    /// 从语句列表中提取变量类型注解，用于后续的类型推断
    fn collect_p3_locals(
        stmts: &[Stmt],
        locals: &mut HashMap<String, Type>,
        gf: &[GenericFnDef],
    ) {
        for stmt in stmts {
            match stmt {
                Stmt::Let { pattern, ty: Some(ty), .. }
                | Stmt::Var { pattern, ty: Some(ty), .. } => {
                    if !matches!(ty, Type::TypeParam(_)) {
                        if let Pattern::Binding(name) = pattern {
                            locals.insert(name.clone(), ty.clone());
                        }
                    }
                }
                // w131c：无类型标注的 `let p = (1, "one")` 也登记可推断的初值类型，
                // 使随后 `f(p)` 的泛型类型实参推断可用（此前 locals 缺 p）。
                // w177a：初值推断接入泛型函数定义表（`infer_expr_type_ext`），使
                // `let a = first(Some(Some(5)))` 这类「泛型调用结果」也带上具体返回
                // 类型（Option<Int64>）。此前传给 `infer_expr_type` 的定义表为空，
                // `Expr::Call` 分支直接返回 None → a 不在 locals → 随后的
                // `unwrap1(a)` 无法按实参推断类型实参，`unwrap1$Int64`/`unwrap1$String`
                // 实例从不生成，调用落到泛型模板（TypeParam 返回 i32），String 载荷
                // 被当成指针整数打印（b153c_s06：nested → 152）。
                Stmt::Let { pattern: Pattern::Binding(name), ty: None, value }
                | Stmt::Var { pattern: Pattern::Binding(name), ty: None, value } => {
                    if let Some(ty) = infer_expr_type_ext(value, locals, gf, 0) {
                        if !contains_type_param(&ty) {
                            locals.insert(name.clone(), ty);
                        }
                    }
                }
                Stmt::Const { name, ty: Some(ty), .. } => {
                    if !matches!(ty, Type::TypeParam(_)) {
                        locals.insert(name.clone(), ty.clone());
                    }
                }
                Stmt::While { body, .. }
                | Stmt::For { body, .. }
                | Stmt::Loop { body }
                | Stmt::DoWhile { body, .. }
                | Stmt::UnsafeBlock { body } => {
                    collect_p3_locals(body, locals, gf);
                }
                Stmt::WhileLet { body, .. } => {
                    collect_p3_locals(body, locals, gf);
                }
                _ => {}
            }
        }
    }

    // w154c：类 supertype_args 快照（供隐式构造推断沿实现类→父接口取实参）。
    // 值携带本类 type_params，供 adapt_supertype 链式上溯时按形参名代换。
    let supers_map: HashMap<String, (Vec<String>, Vec<(String, Vec<Type>)>)> = program
        .classes
        .iter()
        .map(|c| {
            (
                c.name.clone(),
                (c.type_params.clone(), c.supertype_args.clone()),
            )
        })
        .collect();
    // P3.1: 预构建泛型函数定义缓存（克隆所需数据，避免与后续借用冲突）
    let gf_defs: Vec<GenericFnDef> = program
        .functions
        .iter()
        .filter(|f| !f.type_params.is_empty() && f.extern_import.is_none())
        .map(|f| GenericFnDef {
            name: f.name.clone(),
            type_params: f.type_params.clone(),
            params: f.params.clone(),
            ret: f.return_type.clone(),
        })
        .collect();

    for func in &program.functions {
        // 收集函数参数与局部变量的类型注解
        let mut locals: HashMap<String, Type> = HashMap::new();
        for param in &func.params {
            if !matches!(param.ty, Type::TypeParam(_)) {
                locals.insert(param.name.clone(), param.ty.clone());
            }
        }
        collect_p3_locals(&func.body, &mut locals, &gf_defs);

        // 扫描所有调用点，推断无显式 type_args 的泛型调用
        for stmt in &func.body {
            let mut visit = |e: &Expr| {
                let (name, args, named_args) = match e {
                    Expr::Call {
                        name,
                        type_args: None,
                        args,
                        named_args,
                        ..
                    } => (name, args, named_args),
                    _ => return,
                };
                let n_tp = match generic_functions.get(name) {
                    Some(n) => *n,
                    None => return,
                };
                let def = match gf_defs
                    .iter()
                    .find(|d| &d.name == name && d.type_params.len() == n_tp)
                {
                    Some(d) => d,
                    None => return,
                };
                let params = &def.params;

                // P3.3：Lambda 实参 — 从 lambda 的参数类型与函数型形参统一。
                let mut unify_lambda = |param: &Param, arg: &Expr,
                                        bindings: &mut HashMap<String, Type>| {
                    if let Expr::Lambda { params: lambda_params, .. } = arg {
                        if let Type::Function { params: fp_types, .. } = &param.ty {
                            for ((_, lp_ty), fpt) in lambda_params.iter().zip(fp_types.iter()) {
                                if !matches!(lp_ty, Type::TypeParam(_)) {
                                    unify_type(fpt, lp_ty, bindings);
                                }
                            }
                        }
                    }
                };

                let mut bindings: HashMap<String, Type> = HashMap::new();
                for (param, arg) in params.iter().zip(args.iter()) {
                    unify_lambda(param, arg, &mut bindings);
                    if let Some(ty) = infer_expr_type_ext(arg, &locals, &gf_defs, 0) {
                        unify_type(&param.ty, &ty, &mut bindings);
                    }
                }
                // w138c：命名实参（`f(a: "x", b: "y")`）——此前只遍历位置实参，
                // 命名实参不参与推断 → 不生成 `f$String` 实例，调用点落到模板，
                // String 载荷按 Int64 打印（128/空串）。按形参名匹配后并入推断。
                for (n, arg) in named_args.iter() {
                    if let Some(param) = params.iter().find(|p| &p.name == n) {
                        unify_lambda(param, arg, &mut bindings);
                        if let Some(ty) = infer_expr_type_ext(arg, &locals, &gf_defs, 0) {
                            unify_type(&param.ty, &ty, &mut bindings);
                        }
                    }
                }

                let type_args: Option<Vec<Type>> = def
                    .type_params
                    .iter()
                    .map(|p| bindings.get(p).cloned())
                    .collect();
                if let Some(type_args) = type_args {
                    if !type_args.iter().any(|t| matches!(t, Type::TypeParam(_))) {
                        func_insts.insert((name.clone(), type_args));
                    }
                }
            };
            stmt.walk(&mut visit);
        }

        // w138c：隐式泛型类构造 `Box("hi")` 收集 `Box$String` 实例。此前只从        // 显式类型实参/类型注解收集类实例，隐式构造不单态化类本身（保留 TypeParam
        // 模板），使 `b.get()` 的返回类型按模板推断错误、println 打印指针/整数。
        for stmt in &func.body {
            stmt.walk(&mut |e: &Expr| {
                let (name, args, named_args) = match e {
                    Expr::ConstructorCall {
                        name,
                        type_args: Option::None,
                        args,
                        named_args,
                    } => (name, args, named_args),
                    _ => return,
                };
                // w153c：泛型结构体的隐式构造同样需要收集单态化实例，
                // 否则 `Box("s")` 不生成 `Box$String`，改写期查不到实参映射。
                if let Some(c) = program
                    .classes
                    .iter()
                    .find(|c| &c.name == name && !c.type_params.is_empty())
                {
                    let mut cands: Vec<&Vec<Param>> = Vec::new();
                    if let Some(i) = &c.init {
                        cands.push(&i.params);
                    }
                    for i in &c.inits {
                        cands.push(&i.params);
                    }
                    if let Some(params) = cands
                        .iter()
                        .find(|p| p.len() == args.len() + named_args.len())
                    {
                        if let Some(tas) = infer_tas_for_params_ctx(
                            &c.type_params, params, args, named_args,
                            &locals, &supers_map)
                        {
                            class_insts.insert((name.clone(), tas));
                        }
                    }
                    return;
                }
                let Some(sd) = program
                    .structs
                    .iter()
                    .find(|s| &s.name == name && !s.type_params.is_empty())
                else {
                    return;
                };
                let mut cands: Vec<&Vec<Param>> = Vec::new();
                if sd.has_primary_ctor && !sd.primary_ctor_params.is_empty() {
                    cands.push(&sd.primary_ctor_params);
                }
                for i in &sd.inits {
                    cands.push(&i.params);
                }
                let Some(params) = cands
                    .iter()
                    .find(|p| p.len() == args.len() + named_args.len())
                else {
                    return;
                };
                if let Some(tas) =
                    infer_tas_for_params_ctx(&sd.type_params, params, args, named_args, &locals, &supers_map)
                {
                    struct_insts.insert((name.clone(), tas));
                }
            });
        }
    }

    // P3.4 (w62b)：泛型函数实例化本身会引出新的泛型实例化——例如 `wrap<String>`
    // 的函数签名与函数体内出现 `Box<String>`（原 `Box<T>`）。若不补收集，
    // `Box<String>` 特化类不会生成，泛型函数体内构造会落到错误的泛型模板布局
    // （D7：`wrap<String>("hi").get()` 返回垃圾）。以函数实例为种子，代入类型实参
    // 后扫描其签名与函数体，迭代到不动点。函数实例集合有限，另设迭代上限防御
    // 病态自嵌套实例化。
    {
        for _round in 0..64 {
            let before = func_insts.len() + struct_insts.len()
                + enum_insts.len() + class_insts.len();
            let seeds: Vec<(String, Vec<Type>)> = func_insts.iter().cloned().collect();
            for (fname, ftargs) in seeds {
                let def = match program.functions.iter().find(|f| {
                    f.name == fname
                        && f.type_params.len() == ftargs.len()
                        && f.extern_import.is_none()
                }) {
                    Some(d) => d,
                    None => continue,
                };
                let subst: HashMap<String, Type> = def
                    .type_params
                    .iter()
                    .cloned()
                    .zip(ftargs.iter().cloned())
                    .collect();
                // 签名：参数与返回类型替换后收集其中引用的泛型结构/类/枚举。
                for p in &def.params {
                    let ty = substitute_type(&p.ty, &subst);
                    collect_from_type(
                        &ty,
                        &generic_structs,
                        &generic_enums,
                        &generic_classes,
                        &mut struct_insts,
                        &mut enum_insts,
                        &mut class_insts,
                    );
                }
                if let Some(r) = &def.return_type {
                    let ty = substitute_type(r, &subst);
                    collect_from_type(
                        &ty,
                        &generic_structs,
                        &generic_enums,
                        &generic_classes,
                        &mut struct_insts,
                        &mut enum_insts,
                        &mut class_insts,
                    );
                }
                // 函数体：遍历原始函数体，对调用/构造点的显式类型实参先代入种子
                // 实例的具体类型再收集（w76a D5/D1）。
                //
                // 此前先把整个函数体经 `substitute_stmt(.., empty_rewrites)` 代入：
                // 空重写表使 `substitute_expr` 的 Call 分支在查表未命中时**清空**
                // 类型实参（`b<T>(x)` → `b(x)`），于是泛型转发链中的下一次调用
                // `b<Float64>` 无法被 visit_expr 收集为新实例，b$Float64 永不生成，
                // 调用点落到泛型模板 b$T（TypeParam 按 i32 占位）——
                // Float64 被 `i32.trunc_f64_s` 截断（D5）或 i32/f64 栈类型不符（D1）。
                // 改为在闭包内对携带类型实参的变体即时代入类型，不动其余结构。
                let mut visit = |e: &Expr| {
                    let promoted: Option<Expr> = match e {
                        Expr::Call {
                            name,
                            type_args: Option::Some(tas),
                            ..
                        } => Option::Some(Expr::Call {
                            name: name.clone(),
                            type_args: Option::Some(
                                tas.iter().map(|t| substitute_type(t, &subst)).collect(),
                            ),
                            args: Vec::new(),
                            named_args: Vec::new(),
                        }),
                        Expr::StructInit {
                            name,
                            type_args: Option::Some(tas),
                            ..
                        } => Option::Some(Expr::StructInit {
                            name: name.clone(),
                            type_args: Option::Some(
                                tas.iter().map(|t| substitute_type(t, &subst)).collect(),
                            ),
                            fields: Vec::new(),
                        }),
                        Expr::ConstructorCall {
                            name,
                            type_args: Option::Some(tas),
                            ..
                        } => Option::Some(Expr::ConstructorCall {
                            name: name.clone(),
                            type_args: Option::Some(
                                tas.iter().map(|t| substitute_type(t, &subst)).collect(),
                            ),
                            args: Vec::new(),
                            named_args: Vec::new(),
                        }),
                        Expr::VariantConst {
                            enum_name,
                            type_args: Option::Some(tas),
                            ..
                        } => Option::Some(Expr::VariantConst {
                            enum_name: enum_name.clone(),
                            variant_name: String::new(),
                            arg: Option::None,
                            type_args: Option::Some(
                                tas.iter().map(|t| substitute_type(t, &subst)).collect(),
                            ),
                        }),
                        // w150a：泛型函数值引用（`let f = id<T>`）在种子实例体
                        // 内也要代入具体类型实参后重收集。否则 `useId<T>` 体内
                        // `id<T>` 作为值引用无法驱动 `id$Int64` 单态化，thunk 缺失
                        // → 间接调用恒返回 0。
                        Expr::GenericFunctionRef { name, type_args } => {
                            Option::Some(Expr::GenericFunctionRef {
                                name: name.clone(),
                                type_args: type_args
                                    .iter()
                                    .map(|t| substitute_type(t, &subst))
                                    .collect(),
                            })
                        }
                        _ => Option::None,
                    };
                    let target: &Expr = promoted.as_ref().unwrap_or(e);
                    visit_expr(
                        target,
                        &generic_functions,
                        &generic_structs,
                        &generic_enums,
                        &generic_classes,
                        &mut func_insts,
                        &mut struct_insts,
                        &mut enum_insts,
                        &mut class_insts,
                    )
                };
                for stmt in &def.body {
                    stmt.walk(&mut visit);
                }
            }
            let after = func_insts.len() + struct_insts.len()
                + enum_insts.len() + class_insts.len();
            if after == before {
                break;
            }
        }
    }

    // w74c（D6）：从已实例化的泛型类/结构体的字段类型（代入类型实参后）收集
    // 其中引用的泛型实例。典型场景：`Holder<Int64,String>` 的字段 `r: Rslt<T,E>`
    // 代入后为 `Rslt<Int64,String>` —— 枚举实例此前只从局部注解/显式构造收集，
    // 遗漏“经泛型类字段持有”的枚举，使 `h.show()` 内 `r.render()` 解析不到特化
    // 方法而回退模板（载荷绑定 TypeParam → toString 空/NUL）。迭代到不动点。
    {
        for _round in 0..32 {
            let before = struct_insts.len() + enum_insts.len() + class_insts.len();
            let class_seeds: Vec<(String, Vec<Type>)> = class_insts.iter().cloned().collect();
            for (name, type_args) in &class_seeds {
                let def = match program.classes.iter().find(|c| {
                    &c.name == name && c.type_params.len() == type_args.len()
                }) {
                    Some(d) => d,
                    None => continue,
                };
                let subst: HashMap<_, _> = def
                    .type_params
                    .iter()
                    .cloned()
                    .zip(type_args.iter().cloned())
                    .collect();
                for field in &def.fields {
                    collect_from_type(
                        &substitute_type(&field.ty, &subst),
                        &generic_structs,
                        &generic_enums,
                        &generic_classes,
                        &mut struct_insts,
                        &mut enum_insts,
                        &mut class_insts,
                    );
                }
                for m in &def.methods {
                    for p in &m.func.params {
                        collect_from_type(
                            &substitute_type(&p.ty, &subst),
                            &generic_structs,
                            &generic_enums,
                            &generic_classes,
                            &mut struct_insts,
                            &mut enum_insts,
                            &mut class_insts,
                        );
                    }
                    if let Some(r) = &m.func.return_type {
                        collect_from_type(
                            &substitute_type(r, &subst),
                            &generic_structs,
                            &generic_enums,
                            &generic_classes,
                            &mut struct_insts,
                            &mut enum_insts,
                            &mut class_insts,
                        );
                    }
                }
                // w139a：扫描泛型类各方法体/构造体/字段默认值中出现的泛型实例化
                // （显式类型实参代入本实例后收集）。此前只收集签名，`iterator()`
                // 体内构造的 `ArrIter<T>(data)` 永不生成 `ArrIter$Int64`。
                for m in &def.methods {
                    scan_body_insts(
                        &m.func.body,
                        &m.func.params,
                        &subst,
                        program,
                        &generic_functions,
                        &generic_structs,
                        &generic_enums,
                        &generic_classes,
                        &mut func_insts,
                        &mut struct_insts,
                        &mut enum_insts,
                        &mut class_insts,
                    );
                }
                if let Some(init) = &def.init {
                    scan_body_insts(
                        &init.body,
                        &init.params,
                        &subst,
                        program,
                        &generic_functions,
                        &generic_structs,
                        &generic_enums,
                        &generic_classes,
                        &mut func_insts,
                        &mut struct_insts,
                        &mut enum_insts,
                        &mut class_insts,
                    );
                }
                for init in &def.inits {
                    scan_body_insts(
                        &init.body,
                        &init.params,
                        &subst,
                        program,
                        &generic_functions,
                        &generic_structs,
                        &generic_enums,
                        &generic_classes,
                        &mut func_insts,
                        &mut struct_insts,
                        &mut enum_insts,
                        &mut class_insts,
                    );
                }
                for f in &def.fields {
                    if let Some(d) = &f.default {
                        let mut body: Vec<Stmt> =
                            vec![Stmt::Expr(d.clone())];
                        scan_body_insts(
                            &body,
                            &[],
                            &subst,
                            program,
                            &generic_functions,
                            &generic_structs,
                            &generic_enums,
                            &generic_classes,
                            &mut func_insts,
                            &mut struct_insts,
                            &mut enum_insts,
                            &mut class_insts,
                        );
                        body.clear();
                    }
                }
            }
            let struct_seeds: Vec<(String, Vec<Type>)> = struct_insts.iter().cloned().collect();
            for (name, type_args) in &struct_seeds {
                let def = match program.structs.iter().find(|s| {
                    &s.name == name && s.type_params.len() == type_args.len()
                }) {
                    Some(d) => d,
                    None => continue,
                };
                let subst: HashMap<_, _> = def
                    .type_params
                    .iter()
                    .cloned()
                    .zip(type_args.iter().cloned())
                    .collect();
                for field in &def.fields {
                    collect_from_type(
                        &substitute_type(&field.ty, &subst),
                        &generic_structs,
                        &generic_enums,
                        &generic_classes,
                        &mut struct_insts,
                        &mut enum_insts,
                        &mut class_insts,
                    );
                }
            }
            let after = struct_insts.len() + enum_insts.len() + class_insts.len();
            if after == before {
                break;
            }
        }
    }

    (func_insts, struct_insts, enum_insts, class_insts)
}

/// w67c（D9）：收集程序中出现的 `Array<T>`/`VArray<T>` 的元素类型 `T`。
///
/// 内建泛型容器不是 `ClassDef`，其泛型 extend 方法（`extend<T> Array<T> { … }`）
/// 不会被 `class_insts` 驱动特化；需要以出现过的具体元素类型为实例化集合，
/// 生成 `Array$<T>.method` 版本供调用点解析。
fn collect_array_elem_types(program: &Program) -> HashSet<Type> {
    fn from_type(ty: &Type, out: &mut HashSet<Type>) {
        match ty {
            Type::Array(inner) | Type::VArray(inner, _) => {
                out.insert((**inner).clone());
                from_type(inner, out);
            }
            Type::Option(inner) | Type::Slice(inner) => from_type(inner, out),
            Type::Result(a, b) => {
                from_type(a, out);
                from_type(b, out);
            }
            Type::Map(k, v) => {
                from_type(k, out);
                from_type(v, out);
            }
            Type::Tuple(ts) => {
                for t in ts {
                    from_type(t, out);
                }
            }
            Type::Function { params, ret } => {
                for p in params {
                    from_type(p, out);
                }
                if let Some(r) = ret.as_ref() {
                    from_type(r, out);
                }
            }
            Type::Struct(_, args) => {
                for a in args {
                    from_type(a, out);
                }
            }
            _ => {}
        }
    }
    fn from_stmts(stmts: &[crate::ast::Stmt], out: &mut HashSet<Type>) {
        use crate::ast::Stmt;
        for st in stmts {
            match st {
                Stmt::Let { ty, .. } | Stmt::Var { ty, .. } | Stmt::Const { ty, .. } => {
                    if let Some(t) = ty {
                        from_type(t, out);
                    }
                }
                Stmt::While { body, .. }
                | Stmt::DoWhile { body, .. }
                | Stmt::WhileLet { body, .. }
                | Stmt::For { body, .. }
                | Stmt::Loop { body }
                | Stmt::UnsafeBlock { body } => from_stmts(body, out),
                _ => {}
            }
        }
    }
    let mut out = HashSet::new();
    for f in &program.functions {
        for p in &f.params {
            from_type(&p.ty, &mut out);
        }
        if let Some(r) = &f.return_type {
            from_type(r, &mut out);
        }
        from_stmts(&f.body, &mut out);
    }
    for s in &program.structs {
        for f in &s.fields {
            from_type(&f.ty, &mut out);
        }
    }
    for c in &program.classes {
        for f in &c.fields {
            from_type(&f.ty, &mut out);
        }
        for m in &c.methods {
            for p in &m.func.params {
                from_type(&p.ty, &mut out);
            }
            if let Some(r) = &m.func.return_type {
                from_type(r, &mut out);
            }
            from_stmts(&m.func.body, &mut out);
        }
    }
    for e in &program.extends {
        for m in &e.methods {
            for p in &m.params {
                from_type(&p.ty, &mut out);
            }
            if let Some(r) = &m.return_type {
                from_type(r, &mut out);
            }
            from_stmts(&m.body, &mut out);
        }
    }
    out
}

/// w190a：收集程序中出现的 `Option<T>` / `Result<T,E>` 具体实例化（载荷类型）。
///
/// 内建泛型枚举 Option/Result 不是 `EnumDef`（内建于 lowering），其泛型 extend
/// 方法（`extend<T> Option<T> { … }`）不会被 enum_insts 驱动特化。与
/// `collect_array_elem_types` 同理，需要以出现过的具体载荷类型为实例化集合，
/// 生成 `Option$<T>.method` 供调用点解析。此前这类扩展方法只有泛型模板，
/// 模板内 `this?.size` 的载荷类型未知 → 落裸 Field 读成 0（08_01 a02_01 的
/// e3/e6/e7/e8）。除类型注解外还扫描表达式显式类型实参
/// （`Option<String>.Some(...)` 的 GenericFunctionRef/构造调用）。
fn collect_option_result_insts(
    program: &Program,
) -> (HashSet<Type>, HashSet<(Type, Type)>) {
    let mut opts: HashSet<Type> = HashSet::new();
    let mut ress: HashSet<(Type, Type)> = HashSet::new();
    fn from_type(ty: &Type, opts: &mut HashSet<Type>, ress: &mut HashSet<(Type, Type)>) {
        match ty {
            Type::Option(i) => {
                if !contains_type_param(i) {
                    opts.insert((**i).clone());
                }
                from_type(i, opts, ress);
            }
            Type::Result(a, b) => {
                if !contains_type_param(a) && !contains_type_param(b) {
                    ress.insert(((**a).clone(), (**b).clone()));
                }
                from_type(a, opts, ress);
                from_type(b, opts, ress);
            }
            Type::Array(i) | Type::Slice(i) | Type::VArray(i, _) => from_type(i, opts, ress),
            Type::Map(k, v) => {
                from_type(k, opts, ress);
                from_type(v, opts, ress);
            }
            Type::Tuple(ts) => {
                for t in ts {
                    from_type(t, opts, ress);
                }
            }
            Type::Function { params, ret } => {
                for p in params {
                    from_type(p, opts, ress);
                }
                if let Some(r) = ret.as_ref() {
                    from_type(r, opts, ress);
                }
            }
            Type::Struct(_, args) => {
                for a in args {
                    from_type(a, opts, ress);
                }
            }
            _ => {}
        }
    }
    fn from_targs(
        name: &str,
        tas: &[Type],
        opts: &mut HashSet<Type>,
        ress: &mut HashSet<(Type, Type)>,
    ) {
        if name == "Option"
            && tas.len() == 1
            && !contains_type_param(&tas[0])
        {
            opts.insert(tas[0].clone());
        } else if name == "Result"
            && tas.len() == 2
            && !tas.iter().any(contains_type_param)
        {
            ress.insert((tas[0].clone(), tas[1].clone()));
        }
    }
    fn from_expr(e: &Expr, opts: &mut HashSet<Type>, ress: &mut HashSet<(Type, Type)>) {
        // 字面量静态类型（仅用于 `Option<T>.Some(字面量)` 的载荷类型收集）。
        fn lit_ty(e: &Expr) -> Option<Type> {
            match e {
                Expr::String(_) | Expr::Interpolate(_) => Some(Type::String),
                Expr::Integer(_) | Expr::IntegerSuffixed(..) | Expr::IntegerOverflow(..) => {
                    Some(Type::Int64)
                }
                Expr::Float(_) | Expr::FloatSuffixed(..) => Some(Type::Float64),
                Expr::Float32(_) => Some(Type::Float32),
                Expr::Bool(_) => Some(Type::Bool),
                Expr::Rune(_) => Some(Type::Rune),
                _ => None,
            }
        }
        match e {
            Expr::GenericFunctionRef { name, type_args } => {
                from_targs(name, type_args, opts, ress)
            }
            Expr::Call { name, type_args: Some(tas), .. }
            | Expr::ConstructorCall { name, type_args: Some(tas), .. }
            | Expr::StructInit { name, type_args: Some(tas), .. } => {
                from_targs(name, tas, opts, ress)
            }
            Expr::VariantConst { enum_name, type_args: Some(tas), .. } => {
                from_targs(enum_name, tas, opts, ress)
            }
            // `Option<T>.Some(arg)` 在无显式 AST 类型实参时（parser 折叠为
            // MethodCall{object:Var("Option"),method:"Some"}）按字面量实参推断
            // 载荷类型；`Some(arg)` 简写同理。非字面量实参不收集（保守）。
            Expr::MethodCall { object, method, args, .. } if method == "Some" => {
                if matches!(object.as_ref(), Expr::Var(n) if n == "Option")
                    && args.len() == 1
                {
                    if let Some(t) = lit_ty(&args[0]) {
                        if !contains_type_param(&t) {
                            opts.insert(t);
                        }
                    }
                }
            }
            Expr::Some(inner) => {
                if let Some(t) = lit_ty(inner) {
                    if !contains_type_param(&t) {
                        opts.insert(t);
                    }
                }
            }
            _ => {}
        }
    }
    fn from_stmts(
        ss: &[crate::ast::Stmt],
        opts: &mut HashSet<Type>,
        ress: &mut HashSet<(Type, Type)>,
    ) {
        use crate::ast::Stmt;
        for st in ss {
            match st {
                Stmt::Let { ty, .. } | Stmt::Var { ty, .. } | Stmt::Const { ty, .. } => {
                    if let Some(t) = ty {
                        from_type(t, opts, ress);
                    }
                }
                _ => {}
            }
            st.walk(&mut |e: &Expr| from_expr(e, opts, ress));
        }
    }
    for f in &program.functions {
        for p in &f.params {
            from_type(&p.ty, &mut opts, &mut ress);
        }
        if let Some(r) = &f.return_type {
            from_type(r, &mut opts, &mut ress);
        }
        from_stmts(&f.body, &mut opts, &mut ress);
    }
    for c in &program.classes {
        for f in &c.fields {
            from_type(&f.ty, &mut opts, &mut ress);
        }
        for m in &c.methods {
            for p in &m.func.params {
                from_type(&p.ty, &mut opts, &mut ress);
            }
            if let Some(r) = &m.func.return_type {
                from_type(r, &mut opts, &mut ress);
            }
            from_stmts(&m.func.body, &mut opts, &mut ress);
        }
    }
    for s in &program.structs {
        for f in &s.fields {
            from_type(&f.ty, &mut opts, &mut ress);
        }
    }
    for e in &program.extends {
        for m in &e.methods {
            for p in &m.params {
                from_type(&p.ty, &mut opts, &mut ress);
            }
            if let Some(r) = &m.return_type {
                from_type(r, &mut opts, &mut ress);
            }
            from_stmts(&m.body, &mut opts, &mut ress);
        }
    }
    for it in &program.interfaces {
        for m in &it.methods {
            if let Some(b) = &m.default_body {
                from_stmts(b, &mut opts, &mut ress);
            }
        }
    }
    (opts, ress)
}

/// w60c：泛型继承链实例化补全。
///
/// `collect_instantiations` 只收集显式出现的类型实参（构造、注解等）。当
/// `class B<T> <: A<T>` 且仅实例化 `B<Int64>` 时，父类 `A<Int64>` 不会进入
/// `class_insts`——父类 `A<T>` 的方法停留在泛型形态（如 `A.get` 返回 i32 默认
/// 类型），子类特化方法体内 `get()` 解析到泛型父方法，产生错误的返回/参数类型
/// （与闭包 ABI 不匹配时触发 indirect call type mismatch）。
///
/// 这里对每个泛型类实例化，按父类型实参做类型替换后递归补全父类实例化，直到
/// 不动点。只补全「泛型类」父类型（接口不在此集合内，保持现状）。
fn expand_class_super_insts(program: &Program, class_insts: &mut HashSet<(String, Vec<Type>)>) {
    let generic_classes: HashMap<String, usize> = program
        .classes
        .iter()
        .filter(|c| !c.type_params.is_empty())
        .map(|c| (c.name.clone(), c.type_params.len()))
        .collect();
    // w91c-fix：非泛型类的泛型父类型直接入实例化集合（`C <: B<Int64>` 构造 C
    // 时，父类 B<Int64> 同样是被实例化的类）。此前集合只从表达式级实例化点
    // 收集，具体子类的父实例化缺失 → 特化父类副本（B$Int64）不会生成，子类
    // 委派/方法解析落到泛型模板，参数按未绑定 TypeParam 读（b68_g01
    // C(5)→A(0) 丢参）。含未绑定类型变量的泛型父类型仍交给下方 worklist。
    for c in program.classes.iter() {
        if !c.type_params.is_empty() {
            continue;
        }
        for (pname, pargs) in &c.supertype_args {
            let is_generic = generic_classes
                .get(pname)
                .map(|n| *n == pargs.len())
                .unwrap_or(false);
            if is_generic && !pargs.iter().any(contains_type_param) {
                class_insts.insert((pname.clone(), pargs.clone()));
            }
        }
    }
    let mut worklist: Vec<(String, Vec<Type>)> = class_insts.iter().cloned().collect();
    while let Some((cname, cargs)) = worklist.pop() {
        let def = match program
            .classes
            .iter()
            .find(|c| c.name == cname && c.type_params.len() == cargs.len())
        {
            Some(d) => d,
            None => continue,
        };
        let subst: HashMap<String, Type> = def
            .type_params
            .iter()
            .cloned()
            .zip(cargs.iter().cloned())
            .collect();
        for (pname, pargs) in &def.supertype_args {
            // 仅补全泛型类父类型（同名非泛型类不会出现在 generic_classes）
            let is_generic = generic_classes
                .get(pname)
                .map(|n| *n == pargs.len())
                .unwrap_or(false);
            if !is_generic {
                continue;
            }
            let concrete: Vec<Type> = pargs
                .iter()
                .map(|t| substitute_type(t, &subst))
                .collect();
            // 替换后仍含未绑定类型变量（父类实参引用无关类型参数）则跳过
            if concrete.iter().any(|t| contains_type_param(t)) {
                continue;
            }
            if class_insts.insert((pname.clone(), concrete.clone())) {
                worklist.push((pname.clone(), concrete));
            }
        }
    }
}

/// 类型中是否仍含未绑定的类型变量。
fn contains_type_param(ty: &Type) -> bool {
    match ty {
        Type::TypeParam(_) => true,
        Type::Struct(_, args) => args.iter().any(contains_type_param),
        Type::Array(inner) | Type::VArray(inner, _) | Type::Option(inner) | Type::Slice(inner) => {
            contains_type_param(inner)
        }
        Type::Map(k, v) => contains_type_param(k) || contains_type_param(v),
        Type::Result(ok, err) => contains_type_param(ok) || contains_type_param(err),
        Type::Tuple(types) => types.iter().any(contains_type_param),
        Type::Function { params, ret } => {
            params.iter().any(contains_type_param)
                || ret.as_ref().as_ref().map(contains_type_param).unwrap_or(false)
        }
        _ => false,
    }
}

/// w154c：类型实参名表——各泛型定义的类型参数名全集 + 非泛型类型名全集。
/// 解析器把泛型体内的裸类型形参记为 `Struct("V", [])`（w88c 口径），
/// `contains_type_param` 只查 `Type::TypeParam` 存在盲区：模板体内的
/// `Graphs<V,E>` 前缀调用实参为 [Struct("V",[]), Struct("E",[])]，守卫放行
/// → 合成伪单态化 `Graphs$V$E`（方法体接收者类型未解析 → 非法 wasm）。
/// 宽松判定把「与某泛型定义形参同名、且不是真实类型名的空实参 Struct」
/// 视为未绑定形参。
pub(crate) fn tp_name_tables(program: &Program) -> (HashSet<String>, HashSet<String>) {
    let mut tps: HashSet<String> = HashSet::new();
    for c in &program.classes {
        if !c.type_params.is_empty() {
            tps.extend(c.type_params.iter().cloned());
        }
    }
    for s in &program.structs {
        if !s.type_params.is_empty() {
            tps.extend(s.type_params.iter().cloned());
        }
    }
    for e in &program.enums {
        if !e.type_params.is_empty() {
            tps.extend(e.type_params.iter().cloned());
        }
    }
    for f in &program.functions {
        if !f.type_params.is_empty() {
            tps.extend(f.type_params.iter().cloned());
        }
    }
    let real: HashSet<String> = program
        .classes
        .iter()
        .map(|c| c.name.clone())
        .chain(program.structs.iter().map(|s| s.name.clone()))
        .chain(program.enums.iter().map(|e| e.name.clone()))
        .chain(program.interfaces.iter().map(|i| i.name.clone()))
        .collect();
    (tps, real)
}

pub(crate) fn contains_type_param_loose(
    ty: &Type,
    tps: &HashSet<String>,
    real: &HashSet<String>,
) -> bool {
    match ty {
        Type::TypeParam(_) => true,
        Type::Struct(n, args) if args.is_empty() && tps.contains(n) && !real.contains(n) => true,
        Type::Struct(_, args) => args.iter().any(|t| contains_type_param_loose(t, tps, real)),
        Type::Array(i) | Type::VArray(i, _) | Type::Option(i) | Type::Slice(i) => {
            contains_type_param_loose(i, tps, real)
        }
        Type::Map(k, v) => {
            contains_type_param_loose(k, tps, real) || contains_type_param_loose(v, tps, real)
        }
        Type::Result(ok, err) => {
            contains_type_param_loose(ok, tps, real) || contains_type_param_loose(err, tps, real)
        }
        Type::Tuple(ts) => ts.iter().any(|t| contains_type_param_loose(t, tps, real)),
        Type::Function { params, ret } => {
            params.iter().any(|t| contains_type_param_loose(t, tps, real))
                || matches!(&**ret, Some(r) if contains_type_param_loose(r, tps, real))
        }
        _ => false,
    }
}

/// 为 Expr/Stmt 提供 walk
/// w62b：改为 `pub(crate)`，供 CHIR lowering 复用（一等函数值引用扫描，见
/// `chir::lower::lower_program`），避免重复实现一份完整 AST 遍历。
pub(crate) trait AstWalk {
    fn walk<F: FnMut(&Expr)>(&self, f: &mut F);
}

impl AstWalk for Box<Expr> {
    fn walk<F: FnMut(&Expr)>(&self, f: &mut F) {
        self.as_ref().walk(f);
    }
}

impl AstWalk for Expr {
    fn walk<F: FnMut(&Expr)>(&self, f: &mut F) {
        f(self);
        use crate::ast::Expr::*;
        match self {
            Unary { expr, .. } => expr.walk(f),
            Binary { left, right, .. } => {
                left.walk(f);
                right.walk(f);
            }
            // w84b(D1)：具名实参同样可能携带函数值/λ（如 `sort(xs, by: cmpP)`），
            // 遗漏会使被值引用的顶层函数不生成 `__funcval_*` thunk，比较器入口
            // 按未初始化指针调用 → indirect call type mismatch。
            Call { args, named_args, .. } => {
                args.iter().for_each(|a| a.walk(f));
                named_args.iter().for_each(|(_, a)| a.walk(f));
            }
            MethodCall { object, args, named_args, .. } => {
                object.walk(f);
                args.iter().for_each(|a| a.walk(f));
                named_args.iter().for_each(|(_, a)| a.walk(f));
            }
            Invoke { callee, args, named_args } => {
                callee.walk(f);
                args.iter().for_each(|a| a.walk(f));
                named_args.iter().for_each(|(_, a)| a.walk(f));
            }
            SuperCall { args, named_args, .. } => {
                args.iter().for_each(|a| a.walk(f));
                named_args.iter().for_each(|(_, a)| a.walk(f));
            }
            If {
                cond,
                then_branch,
                else_branch,
            } => {
                cond.walk(f);
                then_branch.walk(f);
                if let Option::Some(e) = else_branch.as_ref() {
                    e.as_ref().walk(f);
                }
            }
            IfLet {
                expr,
                then_branch,
                else_branch,
                ..
            } => {
                expr.walk(f);
                then_branch.walk(f);
                if let Option::Some(e) = else_branch.as_ref() {
                    e.as_ref().walk(f);
                }
            }
            Block(stmts, expr) => {
                for s in stmts {
                    s.walk(f);
                }
                if let Option::Some(e) = expr.as_ref() {
                    e.as_ref().walk(f);
                }
            }
            Array(elems) => elems.iter().for_each(|a| a.walk(f)),
            Tuple(elems) => elems.iter().for_each(|a| a.walk(f)),
            TupleIndex { object, .. } => object.walk(f),
            NullCoalesce { option, default } => {
                option.walk(f);
                default.walk(f);
            }
            Interpolate(parts) => {
                for p in parts {
                    if let crate::ast::InterpolatePart::Expr(ref e) = p {
                        e.as_ref().walk(f);
                    }
                }
            }
            Index { array, index } => {
                array.walk(f);
                index.walk(f);
            }
            StructInit { fields, .. } => {
                for (_, v) in fields {
                    v.walk(f);
                }
            }
            ConstructorCall { args, named_args, .. } => {
                args.iter().for_each(|a| a.walk(f));
                named_args.iter().for_each(|(_, a)| a.walk(f));
            }
            Field { object, .. } => object.walk(f),
            Range { start, end, .. } => {
                start.walk(f);
                end.walk(f);
            }
            VariantConst { arg, .. } => {
                if let Option::Some(e) = arg.as_ref() {
                    e.as_ref().walk(f);
                }
            }
            Match { expr, arms, .. } => {
                expr.walk(f);
                for a in arms {
                    a.body.as_ref().walk(f);
                    if let Option::Some(g) = a.guard.as_ref() {
                        g.as_ref().walk(f);
                    }
                }
            }
            Cast { expr, .. } => expr.walk(f),
            Lambda { body, .. } => body.walk(f),
            Some(e) | Ok(e) | Err(e) | Try(e) | Throw(e) | Inout(e) => e.as_ref().walk(f),
            TryBlock {
                body, catch_body, ..
            } => {
                for s in body {
                    s.walk(f);
                }
                for s in catch_body {
                    s.walk(f);
                }
            }
            SliceExpr { array, start, end } => {
                array.walk(f);
                start.walk(f);
                end.walk(f);
            }
            PostfixIncr(inner) | PostfixDecr(inner) => inner.walk(f),
            Break | Continue => {}
            MapLiteral { entries } => {
                for (k, v) in entries {
                    k.walk(f);
                    v.walk(f);
                }
            }
            _ => {}
        }
    }
}

impl AstWalk for Stmt {
    fn walk<F: FnMut(&Expr)>(&self, f: &mut F) {
        use crate::ast::Stmt::*;
        match self {
            Let { value, .. } => value.walk(f),
            Var { value, .. } => value.walk(f),
            Expr(e) => e.walk(f),
            Assign { value, .. } => value.walk(f),
            Return(Some(e)) => e.walk(f),
            While { cond, body } => {
                cond.walk(f);
                for s in body {
                    s.walk(f);
                }
            }
            WhileLet { expr, body, .. } => {
                expr.walk(f);
                for s in body {
                    s.walk(f);
                }
            }
            For { iterable, body, .. } => {
                iterable.walk(f);
                for s in body {
                    s.walk(f);
                }
            }
            Loop { body } => {
                for s in body {
                    s.walk(f);
                }
            }
            _ => {}
        }
    }
}

trait StmtWalkExprs {
    fn walk_exprs<F: FnMut(&Expr)>(&self, f: &mut F);
}

impl StmtWalkExprs for Stmt {
    fn walk_exprs<F: FnMut(&Expr)>(&self, f: &mut F) {
        use crate::ast::Stmt::*;
        match self {
            Let { value, .. } => value.walk(f),
            Var { value, .. } => value.walk(f),
            Expr(e) => e.walk(f),
            Assign { value, .. } => value.walk(f),
            Return(Some(e)) => e.walk(f),
            While { cond, body } => {
                cond.walk(f);
                for s in body {
                    s.walk_exprs(f);
                }
            }
            WhileLet { expr, body, .. } => {
                expr.walk(f);
                for s in body {
                    s.walk_exprs(f);
                }
            }
            For { iterable, body, .. } => {
                iterable.walk(f);
                for s in body {
                    s.walk_exprs(f);
                }
            }
            Loop { body } => {
                for s in body {
                    s.walk_exprs(f);
                }
            }
            _ => {}
        }
    }
}

impl Pattern {
    fn walk<F: FnMut(&Expr)>(&self, _f: &mut F) {
        match self {
            Pattern::Struct { fields, .. } => {
                for (_, p) in fields {
                    p.walk(_f);
                }
            }
            _ => {}
        }
    }
}

impl MatchArm {
    fn walk<F: FnMut(&Expr)>(&self, f: &mut F) {
        self.body.walk(f);
        if let Some(ref g) = self.guard {
            g.walk(f);
        }
    }
}

impl Pattern {
    fn walk_exprs<F: FnMut(&Expr)>(&self, _f: &mut F) {}
}

/// 收集类型的接口实现信息，用于约束检查
fn collect_type_implementations(program: &Program) -> HashMap<String, HashSet<String>> {
    let mut impls: HashMap<String, HashSet<String>> = HashMap::new();
    // w58c：仓颉语法 `class Dog <: Named` 中若没有显式父类，parser 会把第一个
    // 父类型记入 extends。若该名字实际是接口（program.interfaces），它也是
    // 接口实现 —— 否则 `where T <: Named` 约束检查会误报不满足。
    let iface_names: HashSet<&str> = program.interfaces.iter().map(|i| i.name.as_str()).collect();
    // 类的 implements 声明
    for c in &program.classes {
        let entry = impls.entry(c.name.clone()).or_default();
        for iface in &c.implements {
            entry.insert(iface.clone());
        }
        if let Some(parent) = &c.extends {
            if iface_names.contains(parent.as_str()) {
                entry.insert(parent.clone());
            }
        }
    }
    // 可扩展：也可从 extension/conform 声明中收集
    impls
}

/// 检查类型约束是否满足
/// 返回不满足的约束描述列表（空列表表示全部满足）
fn check_constraints(
    constraints: &[crate::ast::TypeConstraint],
    type_params: &[String],
    type_args: &[Type],
    type_impls: &HashMap<String, HashSet<String>>,
) -> Vec<String> {
    let subst: HashMap<_, _> = type_params
        .iter()
        .cloned()
        .zip(type_args.iter().cloned())
        .collect();
    let mut violations = Vec::new();

    for constraint in constraints {
        if let Some(actual_type) = subst.get(&constraint.param) {
            let type_name = match actual_type {
                Type::Int8 => "Int8",
                Type::Int16 => "Int16",
                Type::Int32 => "Int32",
                Type::Int64 => "Int64",
                Type::UInt8 => "UInt8",
                Type::UInt16 => "UInt16",
                Type::UInt32 => "UInt32",
                Type::UInt64 => "UInt64",
                Type::Float32 => "Float32",
                Type::Float64 => "Float64",
                Type::Bool => "Bool",
                Type::Rune => "Rune",
                Type::IntNative => "IntNative",
                Type::UIntNative => "UIntNative",
                Type::Float16 => "Float16",
                Type::Nothing => "Nothing",
                Type::String => "String",
                Type::Struct(name, _) => name.as_str(),
                _ => continue, // 复杂类型跳过约束检查
            };

            // 内建类型隐含实现常见接口
            let builtin_impls: HashSet<&str> = match type_name {
                "Int8" | "Int16" | "Int32" | "Int64" | "UInt8" | "UInt16" | "UInt32" | "UInt64"
                | "Float32" | "Float64" => {
                    ["Comparable", "Hashable", "Equatable", "ToString", "Numeric"]
                        .iter()
                        .copied()
                        .collect()
                }
                "Bool" => ["Comparable", "Hashable", "Equatable", "ToString"]
                    .iter()
                    .copied()
                    .collect(),
                "Char" => ["Comparable", "Hashable", "Equatable", "ToString"]
                    .iter()
                    .copied()
                    .collect(),
                "String" => [
                    "Comparable",
                    "Hashable",
                    "Equatable",
                    "ToString",
                    "Collection",
                ]
                .iter()
                .copied()
                .collect(),
                _ => HashSet::new(),
            };

            for bound in &constraint.bounds {
                // w128b：上界可能带泛型实参（`Comparable<T>`），比较时取基名；
                // 否则已满足的内建约束会被误判为违例而刷出额外警告。
                let bound_base = bound.split('<').next().unwrap_or(bound.as_str()).trim();
                // w128b：`CType` 是 C 互操作标记接口，cjwasm 未建模其实现集合；
                // cjc 1.0.5 对 Unit/Bool/整数/浮点/CPointer/CString/CFunc 等全部
                // 视为满足（实测无警告），此处一律放行，避免虚假约束警告。
                let satisfied = bound_base == "CType"
                    || builtin_impls.contains(bound_base)
                    || type_impls
                        .get(type_name)
                        .map(|s| {
                            s.iter().any(|b| {
                                b.split('<').next().unwrap_or(b.as_str()).trim() == bound_base
                            })
                        })
                        .unwrap_or(false);
                if !satisfied {
                    violations.push(format!(
                        "类型 {} 不满足约束 {}: {}",
                        type_name, constraint.param, bound
                    ));
                }
            }
        }
    }
    violations
}

/// w72c：扫描 stmt 中 `obj.method<T,...>(...)` 的显式泛型方法调用，收集具体
/// 类型实参（不含类型参数者）到 `out`。
fn scan_method_calls(stmts: &[Stmt], program: &Program, out: &mut HashSet<(String, Vec<Type>)>) {
    for s in stmts {
        s.walk(&mut |e: &Expr| {
            if let Expr::MethodCall { method, type_args: Some(tas), .. } = e {
                if !tas.is_empty() && !tas.iter().any(contains_type_param) {
                    out.insert((method.clone(), tas.clone()));
                }
            }
            // w88d(D2)：类内裸调用「方法级泛型方法」（`show<Int64>(7)`）——
            // 此前只收集 Expr::MethodCall，不收裸 Expr::Call{show<Int64>}，故
            // monomorph 不生成 `C.show$Int64`，调用点降级为零值（空串）。这里
            // 补充收集显式类型实参的裸调用（仅当存在同名方法级泛型类方法）。
            if let Expr::Call { name, type_args: Some(tas), .. } = e {
                if !tas.is_empty() && !tas.iter().any(contains_type_param) {
                    let short = name.rsplit('.').next().unwrap_or(name.as_str());
                    let matches = program.classes.iter().any(|c| {
                        c.methods.iter().any(|m| {
                            let ms = m
                                .func
                                .name
                                .rsplit('.')
                                .next()
                                .unwrap_or(m.func.name.as_str());
                            ms == short
                                && !m.func.type_params.is_empty()
                                && m.func.type_params.len() == tas.len()
                        })
                    })
                        // w114a：结构体/枚举成员函数被 lift 为顶级函数 `S.m`，
                        // 其方法级泛型实例同样需要收集（否则 `S.id<String>` 不改名、
                        // 不特化，调用落到未代入类型参数的模板方法读零值）。
                        || program.functions.iter().any(|f| {
                            f.name.contains('.')
                                && !f.type_params.is_empty()
                                && f.name.rsplit('.').next().unwrap_or(f.name.as_str())
                                    == short
                                && f.type_params.len() == tas.len()
                        });
                    if matches {
                        out.insert((short.to_string(), tas.clone()));
                    }
                }
            }
        });
    }
}

/// w72c：方法级类型实参 → 方法短名修饰后缀（`map` + [Int64] → `map$Int64`）。
pub(crate) fn method_mangled_short(short: &str, type_args: &[Type]) -> String {
    if type_args.is_empty() {
        short.to_string()
    } else {
        format!(
            "{}${}",
            short,
            type_args
                .iter()
                .map(type_mangle_suffix)
                .collect::<Vec<_>>()
                .join("$")
        )
    }
}

/// w138c：按形参列表与可直接定型的实参推断类型实参（全部解得且无类型形参）。
fn infer_tas_for_params(
    tps: &[String],
    params: &[Param],
    args: &[Expr],
    named_args: &[(String, Expr)],
) -> Option<Vec<Type>> {
    infer_tas_for_params_ctx(tps, params, args, named_args, &HashMap::new(), &HashMap::new())
}

/// w154c：实参为局部变量（`DijkstraShortestPath(g, Float64.Inf)` 的 `g`）时，
/// 经 P3.1 locals 表推断实参类型；实参类型是形参声明类型的**实现类/子类型**
/// （形参 `Graph<V,E>`、实参 `DirectedWeightedPseudograph<String,..>`）时沿
/// supertype_args 上取父接口实参再统一。此前只用字面量推断且要求类型名精确
/// 相等 → 隐式泛型类构造的实例从不收集（类无单态化副本，调用落零值）。
fn infer_tas_for_params_ctx(
    tps: &[String],
    params: &[Param],
    args: &[Expr],
    named_args: &[(String, Expr)],
    locals: &HashMap<String, Type>,
    supers: &HashMap<String, (Vec<String>, Vec<(String, Vec<Type>)>)>,
) -> Option<Vec<Type>> {
    let mut bindings: HashMap<String, Type> = HashMap::new();
    for (param, arg) in params.iter().zip(args.iter()) {
        if let Some(mut at) = infer_static_arg_ast_type(arg).or_else(|| match arg {
            Expr::Var(n) => locals.get(n).cloned(),
            _ => None,
        }) {
            // 形参类型中裸形参名（解析器记为 Struct("V",[])）规范为 TypeParam，
            // 使 unify_static_tp 的 TypeParam 臂能绑定（Graph<V,E> → Graph<TP>）。
            let pty = canon_bare_tps(&param.ty, tps);
            if let Some(adapted) = adapt_supertype(&at, &pty, supers) {
                at = adapted;
            }
            unify_static_tp(&pty, &at, &mut bindings);
        }
    }
    for (n, arg) in named_args {
        if let Some(param) = params.iter().find(|p| &p.name == n) {
            if let Some(mut at) = infer_static_arg_ast_type(arg).or_else(|| match arg {
                Expr::Var(n2) => locals.get(n2).cloned(),
                _ => None,
            }) {
                let pty = canon_bare_tps(&param.ty, tps);
                if let Some(adapted) = adapt_supertype(&at, &pty, supers) {
                    at = adapted;
                }
                unify_static_tp(&pty, &at, &mut bindings);
            }
        }
    }
    let inferred: Option<Vec<Type>> =
        tps.iter().map(|tp| bindings.get(tp).cloned()).collect();
    inferred.filter(|v| !v.iter().any(contains_type_param))
}

/// 形参类型中裸形参名规范化：解析器把 `V` 记为 `Struct("V",[])`，而
/// unify_static_tp 只认 `Type::TypeParam` 臂绑定；沿容器递归把本泛型的
/// 形参名（无实参 Struct 形态）改写为 TypeParam。
fn canon_bare_tps(ty: &Type, tps: &[String]) -> Type {
    match ty {
        Type::Struct(n, args) if args.is_empty() && tps.contains(n) => {
            Type::TypeParam(n.clone())
        }
        Type::Array(t) => Type::Array(Box::new(canon_bare_tps(t, tps))),
        Type::Option(t) => Type::Option(Box::new(canon_bare_tps(t, tps))),
        Type::Slice(t) => Type::Slice(Box::new(canon_bare_tps(t, tps))),
        Type::Map(k, v) => Type::Map(
            Box::new(canon_bare_tps(k, tps)),
            Box::new(canon_bare_tps(v, tps)),
        ),
        Type::Tuple(ts) => {
            Type::Tuple(ts.iter().map(|t| canon_bare_tps(t, tps)).collect())
        }
        Type::Struct(n, args) => Type::Struct(
            n.clone(),
            args.iter().map(|t| canon_bare_tps(t, tps)).collect(),
        ),
        Type::Function { params, ret } => Type::Function {
            params: params.iter().map(|t| canon_bare_tps(t, tps)).collect(),
            ret: Box::new(match ret.as_ref() {
                Some(r) => Some(canon_bare_tps(r, tps)),
                None => None,
            }),
        },
        _ => ty.clone(),
    }
}

/// 实参类型与形参声明头部不同名（实现类 vs 接口）时，沿 supertype_args
/// 链式上溯取形参头部类型的实参（如 DirectedWeightedPseudograph<String,
/// DWE<String>> 对 Graph<V,E> 形参：DWP → DirectedPseudograph →
/// AbstractBaseGraph → Graph，每跳将当前具体实参按本类 type_params 代换
/// 进父条目，父条目实参以本类形参名书写）。
fn adapt_supertype(
    at: &Type,
    formal: &Type,
    supers: &HashMap<String, (Vec<String>, Vec<(String, Vec<Type>)>)>,
) -> Option<Type> {
    let (Type::Struct(cn, cargs), Type::Struct(pn, _)) = (at, formal) else {
        return None;
    };
    if cn == pn {
        return None;
    }
    // BFS 上溯：队列项 (类名, 当前具体实参)；命中目标头即返回。
    let mut queue: Vec<(String, Vec<Type>)> = vec![(cn.clone(), cargs.clone())];
    let mut hops = 0usize;
    while let Some((cur_name, cur_args)) = queue.pop() {
        hops += 1;
        if hops > 16 || cur_name == *pn {
            if cur_name == *pn {
                return Some(Type::Struct(cur_name, cur_args));
            }
            return None;
        }
        let Some((tps, parents)) = supers.get(&cur_name) else {
            continue;
        };
        let mut subst: HashMap<String, Type> = HashMap::new();
        for (tp, concrete) in tps.iter().zip(cur_args.iter()) {
            subst.insert(tp.clone(), concrete.clone());
        }
        for (parent_name, pargs) in parents {
            let substituted: Vec<Type> = pargs
                .iter()
                .map(|t| substitute_type(t, &subst))
                .collect();
            queue.push((parent_name.clone(), substituted));
        }
    }
    None
}

/// w138c：无显式类型实参的泛型函数调用 → 单态化名。按可直接定型的实参
/// （字面量/数组/构造/元组等）推断类型实参，全部解得且实例存在时返回改名后的
/// 名字。供 `substitute_expr` 在改写期把调用点改名为 `name$Args`，使 λ 预扫描
/// 能查到特化形参类型（未标注 λ 注入 String 而非默认 Int64）。
fn infer_implicit_func_rewrite(
    rewrites: &RewriteMap,
    name: &str,
    args: &[Expr],
) -> Option<String> {
    let defs = rewrites.generic_fn_defs.get(name)?;
    let def = defs.iter().find(|d| d.params.len() == args.len())?;
    let mut bindings: HashMap<String, Type> = HashMap::new();
    for (param, arg) in def.params.iter().zip(args.iter()) {
        if let Some(at) = infer_static_arg_ast_type(arg) {
            unify_static_tp(&param.ty, &at, &mut bindings);
        }
    }
    let inferred: Option<Vec<Type>> =
        def.type_params.iter().map(|tp| bindings.get(tp).cloned()).collect();
    let inferred = inferred?;
    if inferred.iter().any(contains_type_param) {
        return None;
    }
    rewrites.func_rewrites.get(&(name.to_string(), inferred)).cloned()
}

/// w138c：无显式类型实参的泛型类构造调用 → (单态化类名, 具体类型实参)。
/// 按构造实参（位置/命名）对构造函数形参推断类级类型实参；`Box("hi")` →
/// (`Box$String`, [String])，使静态类型保留 `Box<String>`（否则 `b.get()`
/// 的返回类型按模板 TypeParam 推断，println 打印指针）。
fn infer_implicit_ctor_rewrite(
    rewrites: &RewriteMap,
    name: &str,
    args: &[Expr],
    named_args: &[(String, Expr)],
) -> Option<(String, Vec<Type>)> {
    let key = format!("@ctor:{}", name);
    let defs = rewrites.generic_fn_defs.get(&key)?;
    let def = defs
        .iter()
        .find(|d| d.params.len() == args.len() + named_args.len())?;
    let mut bindings: HashMap<String, Type> = HashMap::new();
    for (param, arg) in def.params.iter().zip(args.iter()) {
        if let Some(at) = infer_static_arg_ast_type(arg) {
            unify_static_tp(&param.ty, &at, &mut bindings);
        }
    }
    for (n, arg) in named_args {
        if let Some(param) = def.params.iter().find(|p| &p.name == n) {
            if let Some(at) = infer_static_arg_ast_type(arg) {
                unify_static_tp(&param.ty, &at, &mut bindings);
            }
        }
    }
    let inferred: Option<Vec<Type>> =
        def.type_params.iter().map(|tp| bindings.get(tp).cloned()).collect();
    let inferred = inferred?;
    if inferred.iter().any(contains_type_param) {
        return None;
    }
    let mangled = rewrites
        .struct_rewrites
        .get(&(name.to_string(), inferred.clone()))
        .cloned()?;
    Some((mangled, inferred))
}

/// w73b（项 3）：`Type<Args>.method(args)`（无显式方法类型实参）的实参类型
/// 简单推断——用于按实参推断静态泛型方法的类型参数（如 `Gen<String>.of("hi")`
/// 推断 `of<U>` 的 U=String）。仅处理无需局部环境即可判定的实参形态。
fn infer_static_arg_ast_type(expr: &Expr) -> Option<Type> {
    match expr {
        Expr::Integer(_) => Some(Type::Int64),
        Expr::Float(_) => Some(Type::Float64),
        Expr::Float32(_) => Some(Type::Float32),
        Expr::Bool(_) => Some(Type::Bool),
        Expr::Rune(_) => Some(Type::Rune),
        Expr::String(_) | Expr::Interpolate(_) => Some(Type::String),
        Expr::ConstructorCall { name, type_args, .. }
        | Expr::StructInit { name, type_args, .. } => Some(Type::Struct(
            name.clone(),
            type_args.clone().unwrap_or_default(),
        )),
        Expr::Array(elems) => elems
            .first()
            .and_then(infer_static_arg_ast_type)
            .map(|t| Type::Array(Box::new(t))),
        Expr::Some(e) => infer_static_arg_ast_type(e.as_ref()).map(|t| Type::Option(Box::new(t))),
        Expr::Cast { target_ty, .. } => Some(target_ty.clone()),
        // w226a：静态浮点常量实参（`Float32.Max/NaN/Inf` 等）的类型，用于隐式
        // 泛型调用的类型实参推断。此前无法定型 → 不生成特化实例，调用落到泛型
        // 模板按 i64 处理并把 f32 值截断成 i64（整数溢出 trap）。
        Expr::Field { object, field } => match object.as_ref() {
            Expr::Var(tn) => match tn.as_str() {
                "Float16" if matches!(field.as_str(), "Max" | "Min" | "NaN" | "Inf") => {
                    Some(Type::Float16)
                }
                "Float32" if matches!(field.as_str(), "Max" | "Min" | "NaN" | "Inf") => {
                    Some(Type::Float32)
                }
                "Float64" if matches!(field.as_str(), "Max" | "Min" | "NaN" | "Inf") => {
                    Some(Type::Float64)
                }
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// w73b（项 3）：把泛型形参模式与具体实参类型统一，把 TypeParam 绑定到具体类型。
fn unify_static_tp(param: &Type, actual: &Type, bindings: &mut HashMap<String, Type>) {
    match (param, actual) {
        (Type::TypeParam(name), ty) if !matches!(ty, Type::TypeParam(_)) => {
            bindings.entry(name.clone()).or_insert_with(|| ty.clone());
        }
        (Type::Array(p), Type::Array(c)) => unify_static_tp(p, c, bindings),
        (Type::Option(p), Type::Option(c)) => unify_static_tp(p, c, bindings),
        // w153c：`Option<T>` 形参在泛型定义中可能被解析为类型糖 `Type::Option`，
        // 而实参静态类型（`Some(9)`）同样是 `Type::Option`；但类型注解解析出的
        // 显式形态是 `Struct("Option", [T])`。两种表示须互认同义，否则 `first(Some(9))`
        // 无法绑定 T，隐式实例化改名失败，调用落到已被移除的泛型模板（空输出）。
        (Type::Struct(pn, pa), Type::Option(c)) if pn == "Option" && pa.len() == 1 => {
            unify_static_tp(&pa[0], c, bindings)
        }
        (Type::Option(p), Type::Struct(cn, ca)) if cn == "Option" && ca.len() == 1 => {
            unify_static_tp(p, &ca[0], bindings)
        }
        (Type::Slice(p), Type::Slice(c)) => unify_static_tp(p, c, bindings),
        (Type::Struct(pn, pa), Type::Struct(cn, ca)) if pn == cn => {
            for (p, c) in pa.iter().zip(ca.iter()) {
                unify_static_tp(p, c, bindings);
            }
        }
        (Type::Map(pk, pv), Type::Map(ck, cv)) => {
            unify_static_tp(pk, ck, bindings);
            unify_static_tp(pv, cv, bindings);
        }
        (Type::Tuple(ps), Type::Tuple(cs)) => {
            for (p, c) in ps.iter().zip(cs.iter()) {
                unify_static_tp(p, c, bindings);
            }
        }
        _ => {}
    }
}

/// w73b（项 3）：扫描 `Type<Args>.method(args)` 静态前缀调用，按实参类型推断
/// 方法级泛型实参并收集（与显式 `method<T>` 的收集结果合并去重）。
/// w120b：给定静态调用点的 owner（接口名 / 实现类 / 实现结构体 / 枚举 /
/// 子接口），返回其可达的接口名列表（owner 自身若为接口则在前，随后沿
/// parents / extends+implements / constraints 展开，去重并保持声明序）。
fn owner_interface_chain(owner: &str, program: &Program) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: Vec<String> = vec![owner.to_string()];
    while let Some(cur) = queue.pop() {
        if !seen.insert(cur.clone()) {
            continue;
        }
        if let Some(it) = program.interfaces.iter().find(|i| i.name == cur) {
            out.push(cur.clone());
            for p in &it.parents {
                queue.push(p.clone());
            }
            continue;
        }
        if let Some(c) = program.classes.iter().find(|c| c.name == cur) {
            if let Some(p) = &c.extends {
                queue.push(p.clone());
            }
            for (n, _) in &c.supertype_args {
                queue.push(n.clone());
            }
            continue;
        }
        if let Some(s) = program.structs.iter().find(|s| s.name == cur) {
            for cst in &s.constraints {
                if cst.param == s.name {
                    for b in &cst.bounds {
                        queue.push(b.clone());
                    }
                }
            }
            continue;
        }
        if let Some(en) = program.enums.iter().find(|e| e.name == cur) {
            for cst in &en.constraints {
                if cst.param == en.name {
                    for b in &cst.bounds {
                        queue.push(b.clone());
                    }
                }
            }
        }
    }
    out
}

/// w121a：泛型接口静态方法调用点的 owner 实例（`I<Int64>.id(...)`、子接口
/// `D<Int64>.id(...)`、实现类/结构体/枚举 `C.make(...)`）。
///
/// `owner`/`owner_args` 是调用点写出的前缀（决定实例名 `Owner$Args.method`），
/// `iface` 是解析到的声明接口，`subst` 把声明处的类型形参（沿 owner 链逐层
/// 代入）映射到具体类型实参，生成实例时再叠加 `margs`（方法级）。
#[derive(Clone)]
struct IfaceStaticOwnerCall {
    owner: String,
    owner_args: Vec<Type>,
    iface: String,
    method: String,
    margs: Vec<Type>,
    subst: HashMap<String, Type>,
}

/// w121a：owner 实例的去重键（owner 前缀 + 声明接口 + 方法级实参 + 替换表）。
fn iface_owner_call_key(c: &IfaceStaticOwnerCall) -> String {
    let mut k = String::new();
    k.push_str(&c.owner);
    k.push('|');
    k.push_str(&mangle_name("", &c.owner_args));
    k.push('|');
    k.push_str(&c.iface);
    k.push('|');
    k.push_str(&method_mangled_short(&c.method, &c.margs));
    let mut sub: Vec<String> = c
        .subst
        .iter()
        .map(|(n, t)| format!("{}={}", n, type_mangle_suffix(t)))
        .collect();
    sub.sort();
    k.push('|');
    k.push_str(&sub.join(","));
    k
}

/// w121a：静态调用点 owner（接口/实现类/结构体/枚举 + 显式类型实参）可达的
/// 接口实例链，返回 (接口名, 该接口声明处的类型形参→具体实参替换表)。
/// 沿接口 parent_types、类 supertype_args、结构体/枚举 constraints 逐层代入；
/// 类型实参未具体化（含 TypeParam）或缺省的泛型节点跳过。
fn iface_inst_chain_with_subst(
    owner: &str,
    owner_args: &[Type],
    program: &Program,
) -> Vec<(String, HashMap<String, Type>)> {
    let mut out: Vec<(String, HashMap<String, Type>)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: Vec<(String, Vec<Type>)> = vec![(owner.to_string(), owner_args.to_vec())];
    while let Some((name, args)) = queue.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let (type_params, parents, is_iface): (Vec<String>, Vec<(String, Vec<Type>)>, bool) =
            if let Some(it) = program.interfaces.iter().find(|i| i.name == name) {
                let mut ps: Vec<(String, Vec<Type>)> = Vec::new();
                for pt in &it.parent_types {
                    if let Type::Struct(pn, pa) = pt {
                        ps.push((pn.clone(), pa.clone()));
                    }
                }
                // 旧构造路径未填充 parent_types 时按名字补（无实参）兜底。
                if ps.is_empty() {
                    for p in &it.parents {
                        ps.push((p.clone(), Vec::new()));
                    }
                }
                (it.type_params.clone(), ps, true)
            } else if let Some(c) = program.classes.iter().find(|c| c.name == name) {
                (c.type_params.clone(), c.supertype_args.clone(), false)
            } else if let Some(s) = program.structs.iter().find(|s| s.name == name) {
                let mut ps: Vec<(String, Vec<Type>)> = Vec::new();
                for cst in &s.constraints {
                    if cst.param != s.name {
                        continue;
                    }
                    for (bi, b) in cst.bounds.iter().enumerate() {
                        ps.push((b.clone(), cst.bound_args.get(bi).cloned().unwrap_or_default()));
                    }
                }
                (s.type_params.clone(), ps, false)
            } else if let Some(en) = program.enums.iter().find(|e| e.name == name) {
                let mut ps: Vec<(String, Vec<Type>)> = Vec::new();
                for cst in &en.constraints {
                    if cst.param != en.name {
                        continue;
                    }
                    for (bi, b) in cst.bounds.iter().enumerate() {
                        ps.push((b.clone(), cst.bound_args.get(bi).cloned().unwrap_or_default()));
                    }
                }
                (en.type_params.clone(), ps, false)
            } else {
                continue;
            };
        if args.len() != type_params.len() || args.iter().any(contains_type_param) {
            continue;
        }
        let subst: HashMap<String, Type> =
            type_params.iter().cloned().zip(args.iter().cloned()).collect();
        if is_iface {
            out.push((name.clone(), subst.clone()));
        }
        for (pn, pargs) in parents {
            if pargs.is_empty() {
                // 无实参父类型：泛型父接口无法确定实例，跳过。
                if let Some(pi) = program.interfaces.iter().find(|i| i.name == pn) {
                    if !pi.type_params.is_empty() {
                        continue;
                    }
                }
                queue.push((pn, Vec::new()));
            } else {
                let sub: Vec<Type> =
                    pargs.iter().map(|t| substitute_type(t, &subst)).collect();
                queue.push((pn, sub));
            }
        }
    }
    out
}

/// w121a：扫描函数体中的接口静态方法调用点，收集 owner 实例。
///
/// - 非泛型接口上的方法级泛型方法（`I.id(7)`）仍走 w120b 路径：把
///   `(method, margs)` 并入 `method_insts`，由既有合成器生成 `I.id$Int64`。
/// - 泛型接口/实现类/子接口前缀（`I<Int64>.id(...)`、`C.make(...)`）收集为
///   owner 实例，供 monomorph 生成 `Owner$Args.method[$MArgs]` 实体。
///
/// 实参为外层泛型函数的类型参数时此处推断失败（TypeParam 过滤）；对已单态化
/// 的函数实例体重扫（见 `expand_iface_static_owner_calls_from_func_insts`）
/// 即可按具体类型收集（w121a 项 3）。
fn scan_iface_static_owner_calls(
    body: &[Stmt],
    params: &[Param],
    program: &Program,
    method_insts: &mut HashSet<(String, Vec<Type>)>,
    owner_calls: &mut Vec<IfaceStaticOwnerCall>,
    class_owner_insts: &mut Vec<(String, Vec<Type>)>,
) {
    let mut locals: HashMap<String, Type> = HashMap::new();
    for p in params {
        if !matches!(p.ty, Type::TypeParam(_)) && !contains_type_param(&p.ty) {
            locals.insert(p.name.clone(), p.ty.clone());
        }
    }
    collect_annot_locals(body, &mut locals);
    let mut visit = |e: &Expr| {
        let Expr::MethodCall {
            object,
            method,
            args,
            named_args,
            type_args,
            ..
        } = e
        else {
            return;
        };
        // owner 前缀：`Name<Args>`（Call 折叠）或裸类型名（实现类侧）。
        let (owner, owner_args) = match object.as_ref() {
            Expr::Call {
                name,
                type_args: Some(tas),
                args: cargs,
                named_args: cn,
            } if cargs.is_empty() && cn.is_empty() && !tas.is_empty() => {
                (name.clone(), tas.clone())
            }
            Expr::Var(n) => (n.clone(), Vec::new()),
            _ => return,
        };
        if owner_args.iter().any(contains_type_param) {
            return;
        }
        for (iface_name, subst) in iface_inst_chain_with_subst(&owner, &owner_args, program) {
            let Some(it) = program.interfaces.iter().find(|i| i.name == iface_name) else {
                continue;
            };
            // 方法级类型实参：显式给出则直接采用；否则按实参静态类型推断。
            let cands: Vec<&crate::ast::InterfaceMethod> = it
                .methods
                .iter()
                .filter(|m| {
                    m.is_static
                        && m.name == *method
                        && m.default_body.is_some()
                        && match type_args {
                            Some(tas) => m.type_params.len() == tas.len(),
                            None => m.params.len() == args.len(),
                        }
                })
                .collect();
            let Some(m) = cands.first().copied() else {
                continue;
            };
            let margs: Vec<Type> = match type_args {
                Some(tas) => tas.clone(),
                None if m.type_params.is_empty() => Vec::new(),
                None => {
                    let mut bindings: HashMap<String, Type> = HashMap::new();
                    for (pty, a) in m.params.iter().zip(args.iter()) {
                        let pty = substitute_type(&pty.ty, &subst);
                        if let Some(at) = deep_expr_ast_ty(a, &locals, program)
                            .or_else(|| infer_static_arg_ast_type(a))
                        {
                            unify_static_tp(&pty, &at, &mut bindings);
                        }
                    }
                    let mut tas: Vec<Type> = Vec::new();
                    let mut ok = true;
                    for tp in &m.type_params {
                        match bindings.get(tp) {
                            Some(t) if !contains_type_param(t) => tas.push(t.clone()),
                            _ => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        continue;
                    }
                    tas
                }
            };
            if margs.iter().any(contains_type_param) {
                continue;
            }
            if it.type_params.is_empty() {
                // 非泛型接口：沿用 w120b 的 method_insts 合成路径。
                if !margs.is_empty() {
                    method_insts.insert((m.name.clone(), margs));
                }
            } else {
                owner_calls.push(IfaceStaticOwnerCall {
                    owner: owner.clone(),
                    owner_args: owner_args.clone(),
                    iface: iface_name.clone(),
                    method: m.name.clone(),
                    margs,
                    subst: subst.clone(),
                });
            }
            return;
        }
        // w154r：泛型类静态方法臂。接口链未匹配（owner=类）且 owner 是泛型类
        // 时，按同类 static 方法形参 × 实参静态类型推断 owner 类型实参，登记
        // owner 类实例——特化后 `Graphs$Args.getOppositeVertex` 进 func_indices，
        // lowering 的裸类静态解析臂（try_lower_bare_generic_class_static_call）
        // 即可解析。仅登记不改写调用点（保守：AST 保持裸形态）。
        if owner_args.iter().any(contains_type_param) {
            return;
        }
        let Some(cls) = program.classes.iter().find(|c| {
            c.name == owner && !c.type_params.is_empty()
                // 裸 owner（owner_args 空）不约束 arity；显式 owner 须长度一致。
                && (owner_args.is_empty() || c.type_params.len() == owner_args.len())
        }) else {
            return;
        };
        let arity = args.len() + named_args.len();
        let Some(m) = cls.methods.iter().find(|m| {
            m.is_static
                && m.func.type_params.is_empty()
                && m.func
                    .name
                    .rsplit('.')
                    .next()
                    .map_or(false, |s| s == method)
                && (m.func.params.len() == arity
                    || (m.func.params.len() > arity
                        && m.func.params[arity..].iter().all(|p| p.default.is_some())))
        }) else {
            return;
        };
        let owner_args2: Vec<Type> = if owner_args.is_empty() {
            // 裸 owner：形参（类级类型参数）× 实参静态类型统一推断。
            let mut bindings: HashMap<String, Type> = HashMap::new();
            for (p, a) in m.func.params.iter().zip(args.iter()) {
                let pty = canon_bare_tps(&p.ty, &cls.type_params);
                if let Some(at) = deep_expr_ast_ty(a, &locals, program)
                    .or_else(|| infer_static_arg_ast_type(a))
                {
                    unify_static_tp(&pty, &at, &mut bindings);
                }
            }
            let mut tas: Vec<Type> = Vec::new();
            for tp in &cls.type_params {
                match bindings.get(tp) {
                    Some(t) if !contains_type_param(t) => tas.push(t.clone()),
                    _ => return,
                }
            }
            tas
        } else {
            owner_args.clone()
        };
        class_owner_insts.push((owner.clone(), owner_args2));
    };
    for s in body {
        s.walk(&mut visit);
    }
}

/// w121a（项 3）：外层泛型函数实例体的代入后扫描。`func f<T>(x: T) { I.id(x) }`
/// 的模板体在首次扫描时实参类型仍是 TypeParam，无法收集实例；此处对每个已
/// 单态化的函数实例（f$Int64 / f$String）代入后重扫，把 `I.id(7)` /
/// `I<Int64>.id(7)` 等具体调用补入集合。
fn expand_iface_static_owner_calls_from_func_insts(
    program: &Program,
    func_insts: &HashSet<(String, Vec<Type>)>,
    method_insts: &mut HashSet<(String, Vec<Type>)>,
    owner_calls: &mut Vec<IfaceStaticOwnerCall>,
    class_owner_insts: &mut Vec<(String, Vec<Type>)>,
) {
    let empty = RewriteMap {
        func_rewrites: HashMap::new(),
        struct_rewrites: HashMap::new(),
        struct_pattern_rewrites: HashMap::new(),
        method_renames: HashMap::new(),
        bare_static_renames: HashMap::new(),
        // 保留泛型接口 owner 的类型实参（`I<T>` 代入 T 后仍为 `I<Int64>`）。
        iface_prefix_names: program
            .interfaces
            .iter()
            .filter(|i| !i.type_params.is_empty())
            .map(|i| i.name.clone())
            .collect(),
        generic_fn_defs: HashMap::new(),
    };
    let mut insts: Vec<&(String, Vec<Type>)> = func_insts.iter().collect();
    insts.sort_by_cached_key(|(n, a)| mangle_name(n, a));
    for (name, args) in insts {
        let Some(f) = program
            .functions
            .iter()
            .find(|f| &f.name == name && f.type_params.len() == args.len())
        else {
            continue;
        };
        if f.type_params.is_empty() || args.iter().any(contains_type_param) {
            continue;
        }
        let subst: HashMap<String, Type> =
            f.type_params.iter().cloned().zip(args.iter().cloned()).collect();
        let body: Vec<Stmt> = f
            .body
            .iter()
            .cloned()
            .map(|s| substitute_stmt(s, &subst, &empty))
            .collect();
        let sub_params: Vec<Param> = f
            .params
            .iter()
            .map(|p| Param {
                name: p.name.clone(),
                ty: substitute_type(&p.ty, &subst),
                default: None,
                variadic: p.variadic,
                is_named: p.is_named,
                is_inout: p.is_inout,
            })
            .collect();
        scan_iface_static_owner_calls(&body, &sub_params, program, method_insts, owner_calls, class_owner_insts);
    }
}

/// w154j：泛型**类**实例的方法体/构造体/字段默认值中的泛型接口静态方法
/// 调用补收集（镜像 `expand_iface_static_owner_calls_from_func_insts`）。
///
/// 此前只对泛型**函数**实例体按代入后的类型实参重扫；泛型类方法体在模板
/// 扫描时 owner 实参仍是 `TypeParam`，被 `scan_iface_static_owner_calls` 的
/// 守卫跳过。典型：`AbstractBaseGraph<V,E>.vertexSet` 内的
/// `UnmodifiableSet<V>.from(specifics.getVertexSet())` —— 当 V 已单态化为
/// String 时 `UnmodifiableSet$String.from` 从不合成，CHIR 调用点解析不到
/// 实现后连同实参整体丢弃（内层 getVertexSet 不执行），运行期 vertexSet()
/// 恒为空集（size=0 / containsVertex=false）。
fn expand_iface_static_owner_calls_from_class_insts(
    program: &Program,
    class_insts: &HashSet<(String, Vec<Type>)>,
    method_insts: &mut HashSet<(String, Vec<Type>)>,
    owner_calls: &mut Vec<IfaceStaticOwnerCall>,
    ctor_out: &mut Vec<(String, Vec<Type>)>,
    class_owner_insts: &mut Vec<(String, Vec<Type>)>,
) {
    let empty = RewriteMap {
        func_rewrites: HashMap::new(),
        struct_rewrites: HashMap::new(),
        struct_pattern_rewrites: HashMap::new(),
        method_renames: HashMap::new(),
        bare_static_renames: HashMap::new(),
        // 保留泛型接口 owner 的类型实参（`I<T>` 代入 T 后仍为 `I<Int64>`）。
        iface_prefix_names: program
            .interfaces
            .iter()
            .filter(|i| !i.type_params.is_empty())
            .map(|i| i.name.clone())
            .collect(),
        generic_fn_defs: HashMap::new(),
    };
    let mut insts: Vec<&(String, Vec<Type>)> = class_insts.iter().collect();
    insts.sort_by_cached_key(|(n, a)| mangle_name(n, a));
    for (name, args) in insts {
        let Some(c) = program
            .classes
            .iter()
            .find(|c| &c.name == name && c.type_params.len() == args.len())
        else {
            continue;
        };
        if c.type_params.is_empty() || args.iter().any(contains_type_param) {
            continue;
        }
        let subst: HashMap<String, Type> = c
            .type_params
            .iter()
            .cloned()
            .zip(args.iter().cloned())
            .collect();
        let sub_body = |body: &[Stmt]| -> Vec<Stmt> {
            body.iter()
                .cloned()
                .map(|s| substitute_stmt(s, &subst, &empty))
                .collect()
        };
        let sub_params = |params: &[Param]| -> Vec<Param> {
            params
                .iter()
                .map(|p| Param {
                    name: p.name.clone(),
                    ty: substitute_type(&p.ty, &subst),
                    default: None,
                    variadic: p.variadic,
                    is_named: p.is_named,
                    is_inout: p.is_inout,
                })
                .collect()
        };
        for m in &c.methods {
            let body = sub_body(&m.func.body);
            // w154r：合成 `this` 形参（代入后类类型），使扫描的实参类型推断可
            // 解析 `this.field` 实参（`Gs.id(this.v)` → 经 deep_expr_ast_ty 的
            // Field 臂解析字段声明类型）。deinit/static_init/字段默认值无 this。
            let mut ps = vec![Param {
                name: "this".to_string(),
                ty: Type::Struct(c.name.clone(), args.clone()),
                default: None,
                variadic: false,
                is_named: false,
                is_inout: false,
            }];
            // 跳过解析器隐式 this（模板名+空实参的 Struct，代入后仍无实参——
            // 会让 Field 臂的类实例查找 arity 失配）。合成 this 已带正确实参。
            ps.extend(
                sub_params(&m.func.params)
                    .into_iter()
                    .filter(|p| p.name != "this"),
            );
            scan_iface_static_owner_calls(&body, &ps, program, method_insts, owner_calls, class_owner_insts);
        }
        if let Some(i) = &c.init {
            let body = sub_body(&i.body);
            let ps = sub_params(&i.params);
            scan_iface_static_owner_calls(&body, &ps, program, method_insts, owner_calls, class_owner_insts);
        }
        for i in &c.inits {
            let body = sub_body(&i.body);
            let ps = sub_params(&i.params);
            scan_iface_static_owner_calls(&body, &ps, program, method_insts, owner_calls, class_owner_insts);
        }
        if let Some(d) = &c.deinit {
            let body = sub_body(d);
            scan_iface_static_owner_calls(&body, &[], program, method_insts, owner_calls, class_owner_insts);
        }
        if let Some(s) = &c.static_init {
            let body = sub_body(s);
            scan_iface_static_owner_calls(&body, &[], program, method_insts, owner_calls, class_owner_insts);
        }
        for f in &c.fields {
            if let Some(d) = &f.default {
                let body = sub_body(&[Stmt::Expr(d.clone())]);
                scan_iface_static_owner_calls(&body, &[], program, method_insts, owner_calls, class_owner_insts);
            }
        }
        // w154k：本实例实现的泛型接口的【默认方法体】同样按实例实参代换后扫描
        // 泛型类构造调用——`interface GraphSpecificsStrategy<V,E> { func
        // getEdgeSetFactory(): EdgeSetFactory<V,E> { HashSetEdgeSetFactory<V,E>() } }`
        // 被实现类实例（`DefaultGraphSpecificsStrategy$String$DWE`）继承时，
        // 体内的 `HashSetEdgeSetFactory<V,E>()` 需代入 V/E 合成
        // `HashSetEdgeSetFactory$String$DWE` 类实例，否则工厂方法只做裸分配、
        // createEdgeSet 虚派发无候选（边容器 outgoing 恒空 → addEdge/寻路全断）。
        for (iname, iargs) in &c.supertype_args {
            let Some(it) = program.interfaces.iter().find(|i| &i.name == iname) else {
                continue;
            };
            if it.type_params.is_empty() || it.type_params.len() != iargs.len() {
                continue;
            }
            let iargs_sub: Vec<Type> = iargs
                .iter()
                .map(|t| substitute_type(t, &subst))
                .collect();
            if iargs_sub.iter().any(contains_type_param) {
                continue;
            }
            let isubst: HashMap<String, Type> = it
                .type_params
                .iter()
                .cloned()
                .zip(iargs_sub.iter().cloned())
                .collect();
            for m in &it.methods {
                let Some(db) = &m.default_body else { continue };
                let sbody: Vec<Stmt> = db
                    .iter()
                    .cloned()
                    .map(|st| substitute_stmt(st, &isubst, &empty))
                    .collect();
                for st in &sbody {
                    st.walk(&mut |e: &Expr| {
                        let (name, tas) = match e {
                            Expr::Call { name, type_args: Some(tas), .. }
                            | Expr::StructInit { name, type_args: Some(tas), .. }
                            | Expr::ConstructorCall { name, type_args: Some(tas), .. } => {
                                (name, tas)
                            }
                            _ => return,
                        };
                        let arity = program
                            .classes
                            .iter()
                            .find(|cc| cc.name == *name && !cc.type_params.is_empty())
                            .map(|cc| cc.type_params.len());
                        if arity != Some(tas.len()) || tas.iter().any(contains_type_param) {
                            return;
                        }
                        ctor_out.push((name.clone(), tas.clone()));
                    });
                }
            }
        }
    }
}

/// w120b：接口静态泛型方法的隐式调用（`I.id(7)`，无显式 `<T>`）——按实参的
/// 静态类型推断方法级类型实参，使 monomorph 合成 `I.id$Int64` 供调用点解析。
/// owner 可为接口本身、子接口、实现类/结构体/枚举（沿接口链上溯查找声明）。
fn collect_iface_static_insts(
    owner: &str,
    method: &str,
    args: &[Expr],
    locals: &HashMap<String, Type>,
    program: &Program,
    out: &mut HashSet<(String, Vec<Type>)>,
) {
    for iface_name in owner_interface_chain(owner, program) {
        let Some(it) = program.interfaces.iter().find(|i| i.name == iface_name) else {
            continue;
        };
        // 泛型接口（`interface I<T>`）的静态方法暂不特化：owner 的类型实参
        // 在调用点上与接口名分离（`I<Int64>.id(...)`），超出本任务形态。
        if !it.type_params.is_empty() {
            continue;
        }
        for m in &it.methods {
            if !m.is_static
                || m.name != method
                || m.type_params.is_empty()
                || m.params.len() != args.len()
            {
                continue;
            }
            let mut bindings: HashMap<String, Type> = HashMap::new();
            for (pty, a) in m.params.iter().zip(args.iter()) {
                if let Some(at) = deep_expr_ast_ty(a, locals, program)
                    .or_else(|| infer_static_arg_ast_type(a))
                {
                    unify_static_tp(&pty.ty, &at, &mut bindings);
                }
            }
            let mut tas: Vec<Type> = Vec::new();
            let mut ok = true;
            for tp in &m.type_params {
                match bindings.get(tp) {
                    Some(t) if !contains_type_param(t) => tas.push(t.clone()),
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                out.insert((m.name.clone(), tas));
            }
        }
    }
}

/// w120b：接口静态泛型方法体内对其它泛型方法的调用（如
/// `static func twice<T>(x: T): T { return I.id<T>(I.id<T>(x)) }`）在
/// collect_method_insts 扫描时类型实参仍是外层方法的 `T`（TypeParam），被
/// 「具体类型实参」过滤丢弃；这里对每个已收集的接口静态方法实例，按方法级
/// 替换重扫其默认体，补收集具体类型实参的接口静态泛型调用实例（迭代到不动点，
/// 覆盖递归/相互调用）。除静态方法体外的 owner 扫描仍由原路径负责。
fn expand_iface_static_body_insts(
    program: &Program,
    method_insts: &mut Vec<(String, Vec<Type>)>,
) {
    let mut known: HashSet<(String, Vec<Type>)> = method_insts.iter().cloned().collect();
    for _round in 0..32 {
        let before = known.len();
        let snapshot: Vec<(String, Vec<Type>)> = known.iter().cloned().collect();
        for (mname, margs) in &snapshot {
            for it in program.interfaces.iter().filter(|i| i.type_params.is_empty()) {
                for m in &it.methods {
                    if !m.is_static
                        || m.type_params.is_empty()
                        || m.name != *mname
                        || m.type_params.len() != margs.len()
                    {
                        continue;
                    }
                    let Some(body) = &m.default_body else {
                        continue;
                    };
                    let subst: HashMap<String, Type> = m
                        .type_params
                        .iter()
                        .cloned()
                        .zip(margs.iter().cloned())
                        .collect();
                    for st in body {
                        st.walk(&mut |e: &Expr| {
                            let (name, tas) = match e {
                                Expr::MethodCall {
                                    method,
                                    type_args: Some(tas),
                                    ..
                                } => (method.clone(), tas.clone()),
                                Expr::Call {
                                    name,
                                    type_args: Some(tas),
                                    ..
                                } => (
                                    name.rsplit('.').next().unwrap_or(name.as_str()).to_string(),
                                    tas.clone(),
                                ),
                                _ => return,
                            };
                            let concrete: Vec<Type> = tas
                                .iter()
                                .map(|t| substitute_type(t, &subst))
                                .collect();
                            if concrete.is_empty()
                                || concrete.iter().any(contains_type_param)
                            {
                                return;
                            }
                            let is_iface_static = program.interfaces.iter().any(|i| {
                                i.methods.iter().any(|mm| {
                                    mm.is_static
                                        && mm.name == name
                                        && mm.type_params.len() == concrete.len()
                                })
                            });
                            if is_iface_static {
                                known.insert((name, concrete));
                            }
                        });
                    }
                }
            }
        }
        if known.len() == before {
            break;
        }
    }
    method_insts.clear();
    method_insts.extend(known);
    method_insts.sort_by_cached_key(|(n, a)| method_mangled_short(n, a));
    method_insts.dedup();
}

fn scan_implicit_static_method_calls(
    stmts: &[Stmt],
    params: &[Param],
    program: &Program,
    out: &mut HashSet<(String, Vec<Type>)>,
) {
    // w116a：登记外层形参与带注解/可推断的局部变量类型，使隐式静态泛型调用
    //（`Wrap<String>.wrap(n)` 的 n 为变量/构造转换）也能按实参静态类型推断
    // 方法级类型实参。此前仅用空局部表，变量实参推断失败 → 方法实例不收集，
    // 调用点落到泛型模板，返回值按类级实参误判（读零值/类型错配）。
    let mut locals: HashMap<String, Type> = HashMap::new();
    for p in params {
        if !matches!(p.ty, Type::TypeParam(_)) {
            locals.insert(p.name.clone(), p.ty.clone());
        }
    }
    collect_annot_locals(stmts, &mut locals);
    for s in stmts {
        s.walk(&mut |e: &Expr| {
            // w120b：接口静态泛型方法的隐式调用（`I.id(7)`，对象为接口名/
            // 子接口/实现类型名，无显式类型实参）。
            if let Expr::MethodCall {
                object,
                method,
                args,
                named_args,
                type_args: None,
                ..
            } = e
            {
                if named_args.is_empty() {
                    if let Expr::Var(owner) = object.as_ref() {
                        collect_iface_static_insts(owner, method, args, &locals, program, out);
                        // w228a：非泛型类上的「静态方法级泛型」隐式调用
                        // （`C.less(Float64.Max, Float64.Max)`）——此前无收集臂，
                        // 不生成 `C.less$Float64`，调用落到泛型模板按 i64 截断实参
                        //（f64→i64 对 Max/NaN 触发 invalid conversion to integer）。
                        for c in program.classes.iter().filter(|c| &c.name == owner) {
                            for m in &c.methods {
                                let short = m
                                    .func
                                    .name
                                    .rsplit('.')
                                    .next()
                                    .unwrap_or(m.func.name.as_str());
                                if m.is_static
                                    && short == method.as_str()
                                    && !m.func.type_params.is_empty()
                                    && m.func.params.len() == args.len()
                                {
                                    let mut bindings: HashMap<String, Type> = HashMap::new();
                                    for (p, a) in m.func.params.iter().zip(args.iter()) {
                                        if let Some(at) = deep_expr_ast_ty(a, &locals, program)
                                            .or_else(|| infer_static_arg_ast_type(a))
                                        {
                                            unify_static_tp(&p.ty, &at, &mut bindings);
                                        }
                                    }
                                    let inferred: Option<Vec<Type>> = m
                                        .func
                                        .type_params
                                        .iter()
                                        .map(|tp| bindings.get(tp).cloned())
                                        .collect();
                                    if let Some(tas) = inferred {
                                        if !tas.iter().any(contains_type_param) {
                                            out.insert((method.clone(), tas));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let Expr::MethodCall {
                object,
                method,
                args,
                type_args: None,
                ..
            } = e
            else {
                return;
            };
            let Expr::Call {
                name,
                type_args: Some(class_tas),
                args: ctor_args,
                named_args: ctor_named,
                ..
            } = object.as_ref()
            else {
                return;
            };
            if !ctor_args.is_empty() || !ctor_named.is_empty() || class_tas.is_empty() {
                return;
            }
            // w114a：除泛型类外，泛型结构体/枚举的静态泛型方法（lift 为顶级函数
            // `Owner.method`）同样按实参类型推断方法级实参。
            let (method_tps, param_tys, class_subst): (Vec<String>, Vec<Type>, HashMap<String, Type>) =
                if let Some(cdef) = program
                    .classes
                    .iter()
                    .find(|c| &c.name == name && c.type_params.len() == class_tas.len())
                {
                    let Some(m) = cdef.methods.iter().find(|m| {
                        let short = m.func.name.rsplit('.').next().unwrap_or(m.func.name.as_str());
                        short == method.as_str()
                            && !m.func.type_params.is_empty()
                            && m.func.params.iter().filter(|p| p.name != "this").count()
                                == args.len()
                    }) else {
                        return;
                    };
                    let subst: HashMap<String, Type> = cdef
                        .type_params
                        .iter()
                        .cloned()
                        .zip(class_tas.iter().cloned())
                        .collect();
                    (
                        m.func.type_params.clone(),
                        m.func
                            .params
                            .iter()
                            .filter(|p| p.name != "this")
                            .map(|p| p.ty.clone())
                            .collect(),
                        subst,
                    )
                } else {
                    let fname = format!("{}.{}", name, method);
                    let Some(f) = program.functions.iter().find(|f| {
                        f.name == fname
                            && !f.type_params.is_empty()
                            && f.params.iter().filter(|p| p.name != "this").count()
                                == args.len()
                    }) else {
                        return;
                    };
                    let Some(tps) = program
                        .structs
                        .iter()
                        .find(|s| &s.name == name)
                        .map(|s| s.type_params.clone())
                        .or_else(|| {
                            program
                                .enums
                                .iter()
                                .find(|e| &e.name == name)
                                .map(|e| e.type_params.clone())
                        })
                    else {
                        return;
                    };
                    if tps.len() != class_tas.len() {
                        return;
                    }
                    let subst: HashMap<String, Type> =
                        tps.iter().cloned().zip(class_tas.iter().cloned()).collect();
                    (
                        f.type_params.clone(),
                        f.params
                            .iter()
                            .filter(|p| p.name != "this")
                            .map(|p| p.ty.clone())
                            .collect(),
                        subst,
                    )
                };
            let mut bindings: HashMap<String, Type> = HashMap::new();
            for (pty, a) in param_tys.iter().zip(args.iter()) {
                let pty = substitute_type(pty, &class_subst);
                let at = deep_expr_ast_ty(a, &locals, program)
                    .or_else(|| infer_static_arg_ast_type(a));
                if let Some(at) = at {
                    unify_static_tp(&pty, &at, &mut bindings);
                }
            }
            let mut tas: Vec<Type> = Vec::new();
            for tp in &method_tps {
                match bindings.get(tp) {
                    Some(t) if !contains_type_param(t) => tas.push(t.clone()),
                    _ => return,
                }
            }
            out.insert((method.clone(), tas));
        });
    }
}

/// w75b（项 4）：收集「实例方法隐式方法级类型实参」调用——实参为 λ 且方法
/// 泛型（如 `b.map { s => s.size }`）。由接收者静态类型获得类级实参代入 λ
/// 形参类型，再用 `TypeInferenceContext` 推断 λ 体返回类型，绑定方法级类型
/// 参数（如 `U = Int64`）。
fn collect_implicit_lambda_method_insts(program: &Program) -> HashSet<(String, Vec<Type>)> {
    use crate::chir::type_inference::TypeInferenceContext;
    let ctx = TypeInferenceContext::from_program(program);
    let mut out: HashSet<(String, Vec<Type>)> = HashSet::new();
    for f in &program.functions {
        scan_body_lambda_calls(program, &ctx, &f.params, &f.body, &mut out);
    }
    for c in &program.classes {
        for m in &c.methods {
            scan_body_lambda_calls(program, &ctx, &m.func.params, &m.func.body, &mut out);
        }
        if let Some(i) = &c.init {
            scan_body_lambda_calls(program, &ctx, &i.params, &i.body, &mut out);
        }
        for i in &c.inits {
            scan_body_lambda_calls(program, &ctx, &i.params, &i.body, &mut out);
        }
        if let Some(d) = &c.deinit {
            scan_body_lambda_calls(program, &ctx, &[], d, &mut out);
        }
        if let Some(s) = &c.static_init {
            scan_body_lambda_calls(program, &ctx, &[], s, &mut out);
        }
    }
    for it in &program.interfaces {
        for m in &it.methods {
            if let Some(b) = &m.default_body {
                scan_body_lambda_calls(program, &ctx, &m.params, b, &mut out);
            }
        }
    }
    for e in &program.extends {
        for m in &e.methods {
            scan_body_lambda_calls(program, &ctx, &m.params, &m.body, &mut out);
        }
    }
    out
}

/// w75b（项 4）：扫描函数体中的「隐式方法级泛型 + λ 实参」调用。
fn scan_body_lambda_calls(
    program: &Program,
    ctx: &crate::chir::type_inference::TypeInferenceContext,
    params: &[Param],
    body: &[Stmt],
    out: &mut HashSet<(String, Vec<Type>)>,
) {
    if body.is_empty() {
        return;
    }
    let mut locals: HashMap<String, Type> = HashMap::new();
    for p in params {
        if !matches!(p.ty, Type::TypeParam(_)) {
            locals.insert(p.name.clone(), p.ty.clone());
        }
    }
    collect_annot_locals(body, &mut locals);
    for s in body {
        s.walk(&mut |e: &Expr| {
            let Expr::MethodCall {
                object,
                method,
                args,
                named_args,
                type_args: None,
                ..
            } = e
            else {
                return;
            };
            if !named_args.is_empty() {
                return;
            }
            let Some(Type::Struct(recv_base, recv_args)) = infer_ast_ty(object, &locals) else {
                return;
            };
            for c in &program.classes {
                if c.name != recv_base {
                    continue;
                }
                for m in &c.methods {
                    let short = m.func.name.rsplit('.').next().unwrap_or(m.func.name.as_str());
                    // w76a（D1）：实例方法签名含隐式 this（首个形参），实参索引需
                    // 偏移 1。此前按 `params.len() == args.len()` 比较，类方法永远
                    // 少一（this）而匹配失败 —— 隐式方法级泛型（无显式 `<U>`）的
                    // λ 实参实例（如 `Wrap$Int64.map$String`）从不生成，调用点回退
                    // 到泛型模板 `Wrap$Int64.map`（U 未代入）→ 错误签名/值损坏。
                    if short == method.as_str()
                        && !m.func.type_params.is_empty()
                        && m.func.params.len() == args.len() + 1
                    {
                        if let Some(tas) = infer_lambda_tas(
                            program,
                            &c.type_params, &recv_args, &m.func.params,
                            &m.func.type_params, args, &locals, ctx, 1,
                        ) {
                            out.insert((method.clone(), tas));
                        }
                    }
                }
            }
            for it in &program.interfaces {
                if it.name != recv_base {
                    continue;
                }
                for m in &it.methods {
                    if m.name == *method
                        && !m.type_params.is_empty()
                        && m.params.len() >= args.len()
                        && m.params.len() <= args.len() + 1
                    {
                        let off = m.params.len() - args.len();
                        if let Some(tas) = infer_lambda_tas(
                            program,
                            &it.type_params, &recv_args, &m.params,
                            &m.type_params, args, &locals, ctx, off,
                        ) {
                            out.insert((method.clone(), tas));
                        }
                    }
                }
            }
            // w88c（D7）：`extend<T> Wrap<T> { func mapped<U>(...) }` 上的隐式方法级
            // 泛型 + λ 实参（`w.mapped({x: Int64 => ...})`）。此前只扫描类方法，
            // 扩展方法被遗漏 → `Wrap$Int64.mapped$Int64` 从不生成，调用点回退到
            // 模板 `Wrap$Int64.mapped`（U 未代入，按 i32 占位）→ 非法 wasm。
            for ext in &program.extends {
                if ext.target_type != recv_base {
                    continue;
                }
                let ext_tps: Vec<String> = ext.type_params.clone();
                for m in &ext.methods {
                    let short = m.name.rsplit('.').next().unwrap_or(m.name.as_str());
                    if short == method.as_str()
                        && !m.type_params.is_empty()
                        && m.params.len() == args.len() + 1
                    {
                        if let Some(tas) = infer_lambda_tas(
                            program,
                            &ext_tps, &recv_args, &m.params,
                            &m.type_params, args, &locals, ctx, 1,
                        ) {
                            out.insert((method.clone(), tas));
                        }
                    }
                }
            }
        });
    }
}

/// w76a（D2）：AST 级「深度」表达式类型推断（仅用于方法级泛型 λ 实参绑定）。
///
/// `type_inference` 在单态化前只能看到方法模板（返回 `Box<U>` 含 TypeParam），
/// 嵌套隐式泛型 λ 体（`{ x => Box<Int64>(x).map { y => y * 10 } }`）的返回类型因此
/// 无法确定，方法级类型实参不收集（`map$Box_Int64` 不生成 → 嵌套调用 trap）。
/// 这里在 AST 上递归：对 MethodCall 取接收者类型代入类级类型参数，由内层 λ 体
/// 推断方法级类型参数，再代入方法返回类型，从而得到 `Box<Int64>` 这样的具体类型。
/// 内建类型方法的返回类型（仅 λ 体推断所需的最小子集；参数类型不参与）。
fn builtin_method_return_ty(recv: &Type, method: &str) -> Option<Type> {
    match recv {
        Type::String => match method {
            "size" => Some(Type::Int64),
            "toRuneArray" => Some(Type::Array(Box::new(Type::Rune))),
            "toArray" => Some(Type::Array(Box::new(Type::UInt8))),
            "toString" | "trimAscii" | "toAsciiUpper" | "toAsciiLower" | "clone" => Some(Type::String),
            "isEmpty" | "startsWith" | "endsWith" | "contains" | "isAscii" | "isUtf8" => Some(Type::Bool),
            _ => Some(Type::Int64),
        },
        Type::Array(_) => match method {
            "size" => Some(Type::Int64),
            "isEmpty" => Some(Type::Bool),
            "clone" => Some(recv.clone()),
            _ => Some(Type::Int64),
        },
        Type::Int8 | Type::Int16 | Type::Int32 | Type::Int64 | Type::UInt8 | Type::UInt16
        | Type::UInt32 | Type::UInt64 | Type::Float32 | Type::Float64 | Type::Bool | Type::Rune => {
            match method {
                "toString" => Some(Type::String),
                _ => Some(recv.clone()),
            }
        }
        _ => Option::None,
    }
}

/// w116a：内建标量类型名 → AST 类型（用于 `Int64(x)` 之类构造调用实参推断）。
fn core_scalar_ast_type(name: &str) -> Option<Type> {
    match name {
        "Int8" => Option::Some(Type::Int8),
        "Int16" => Option::Some(Type::Int16),
        "Int32" => Option::Some(Type::Int32),
        "Int64" => Option::Some(Type::Int64),
        "IntNative" => Option::Some(Type::IntNative),
        "UInt8" => Option::Some(Type::UInt8),
        "UInt16" => Option::Some(Type::UInt16),
        "UInt32" => Option::Some(Type::UInt32),
        "UInt64" => Option::Some(Type::UInt64),
        "UIntNative" => Option::Some(Type::UIntNative),
        "Float16" => Option::Some(Type::Float16),
        "Float32" => Option::Some(Type::Float32),
        "Float64" => Option::Some(Type::Float64),
        "Bool" => Option::Some(Type::Bool),
        "Rune" => Option::Some(Type::Rune),
        "String" => Option::Some(Type::String),
        _ => Option::None,
    }
}

fn deep_expr_ast_ty(
    e: &Expr,
    locals: &HashMap<String, Type>,
    program: &Program,
) -> Option<Type> {
    use crate::ast::Expr as E;
    match e {
        E::Var(n) => locals.get(n).cloned(),
        E::Integer(_) | E::IntegerSuffixed(..) | E::IntegerOverflow(..) => Option::Some(Type::Int64),
        E::Float(_) | E::FloatSuffixed(..) => Option::Some(Type::Float64),
        E::Float32(_) => Option::Some(Type::Float32),
        E::Bool(_) => Option::Some(Type::Bool),
        E::Rune(_) => Option::Some(Type::Rune),
        E::String(_) | E::Interpolate(_) => Option::Some(Type::String),
        E::Cast { target_ty, .. } => Option::Some(target_ty.clone()),
        // w116a：内建标量类型转换 `Int64(x)`/`UInt32(r)` 等（parser 归为 Call）。
        E::Call { name, type_args: None, args, named_args }
            if named_args.is_empty() && args.len() == 1 =>
        {
            core_scalar_ast_type(name)
        }
        E::Some(inner) => {
            deep_expr_ast_ty(inner, locals, program).map(|t| Type::Option(Box::new(t)))
        }
        E::Array(elems) => elems
            .first()
            .and_then(|x| deep_expr_ast_ty(x, locals, program))
            .map(|t| Type::Array(Box::new(t))),
        E::Binary { op, left, right } => {
            let l = deep_expr_ast_ty(left, locals, program)?;
            let r = deep_expr_ast_ty(right, locals, program)?;
            let res = match op {
                crate::ast::BinOp::Eq
                | crate::ast::BinOp::NotEq
                | crate::ast::BinOp::Lt
                | crate::ast::BinOp::LtEq
                | crate::ast::BinOp::Gt
                | crate::ast::BinOp::GtEq
                | crate::ast::BinOp::LogicalAnd
                | crate::ast::BinOp::LogicalOr => Type::Bool,
                _ => l,
            };
            if contains_type_param(&r) {
                Option::None
            } else {
                Option::Some(res)
            }
        }
        E::Unary { expr, .. } => deep_expr_ast_ty(expr, locals, program),
        // w154r：字段访问实参类型（`Gs.id(this.v)` 的 this.v）。接收者类型为
        // 泛型类/结构体实例（已代入）时，按声明字段类型代入实例实参解析；
        // 类沿 extends 链向上找（父类形参经 supertype_args 代换到子类实参，
        // 如 DijkstraShortestPath$String$DWE 的 this.graph → 父类
        // BaseShortestPathAlgorithm 的 graph: Graph<V,E> → Graph<String,DWE>）。
        // 解析不到保持 None（保守）。
        E::Field { object, field } => {
            // w226a：静态浮点常量（`Float32.Max` 等）。
            if let E::Var(tn) = object.as_ref() {
                match tn.as_str() {
                    "Float16" if matches!(field.as_str(), "Max" | "Min" | "NaN" | "Inf") => {
                        return Option::Some(Type::Float16)
                    }
                    "Float32" if matches!(field.as_str(), "Max" | "Min" | "NaN" | "Inf") => {
                        return Option::Some(Type::Float32)
                    }
                    "Float64" if matches!(field.as_str(), "Max" | "Min" | "NaN" | "Inf") => {
                        return Option::Some(Type::Float64)
                    }
                    _ => {}
                }
            }
            let ot = deep_expr_ast_ty(object, locals, program)?;
            let mut cur = match &ot {
                Type::Struct(n, a) => (n.clone(), a.clone()),
                _ => return Option::None,
            };
            loop {
                if let Some(c) = program
                    .classes
                    .iter()
                    .find(|c| &c.name == &cur.0 && c.type_params.len() == cur.1.len())
                {
                    let subst: HashMap<String, Type> = c
                        .type_params
                        .iter()
                        .cloned()
                        .zip(cur.1.iter().cloned())
                        .collect();
                    if let Some(f) = c.fields.iter().find(|f| &f.name == field) {
                        return Option::Some(substitute_type(&f.ty, &subst));
                    }
                    if let Some(pname) = &c.extends {
                        if let Some((_, pargs)) =
                            c.supertype_args.iter().find(|(n, _)| n == pname)
                        {
                            let concrete: Vec<Type> = pargs
                                .iter()
                                .map(|t| substitute_type(t, &subst))
                                .collect();
                            if !concrete.iter().any(contains_type_param) {
                                cur = (pname.clone(), concrete);
                                continue;
                            }
                        }
                    }
                    return Option::None;
                }
                if let Some(s) = program
                    .structs
                    .iter()
                    .find(|s| &s.name == &cur.0 && s.type_params.len() == cur.1.len())
                {
                    let subst: HashMap<String, Type> = s
                        .type_params
                        .iter()
                        .cloned()
                        .zip(cur.1.iter().cloned())
                        .collect();
                    let f = s.fields.iter().find(|f| &f.name == field)?;
                    return Option::Some(substitute_type(&f.ty, &subst));
                }
                return Option::None;
            }
        }
        E::ConstructorCall { name, type_args, .. } | E::StructInit { name, type_args, .. } => {
            if type_args.is_none() {
                if let Option::Some(t) = core_scalar_ast_type(name) {
                    return Option::Some(t);
                }
            }
            match type_args {
                Option::Some(tas) if !tas.iter().any(contains_type_param) => {
                    Option::Some(Type::Struct(name.clone(), tas.clone()))
                }
                _ => Option::None,
            }
        }
        E::MethodCall { object, method, args, type_args, named_args, .. } => {
            if !named_args.is_empty() {
                return Option::None;
            }
            // w114a：类型前缀静态调用 `Type<Args>.m(args)` 作为类型推断来源
            // （静态泛型工厂嵌套：`G<Int64>.make(G<Int64>.make(7))` 的外层实参）。
            if let E::Call { name, type_args: Option::Some(otas), args: oargs, .. } = &**object {
                if oargs.is_empty() && !otas.iter().any(contains_type_param) {
                    if let Option::Some(ret) = infer_type_prefixed_static_call_ty(
                        program, name, otas, method, args, locals, type_args.as_deref(),
                    ) {
                        return Option::Some(ret);
                    }
                }
            }
            let recv = deep_expr_ast_ty(object, locals, program)?;
            let (base, rargs) = match recv {
                Type::Struct(n, a) => (n, a),
                // 内建接收者（String/Int64/Array 等）的方法：按 cjc 签名给出返回类型，
                // 供 λ 体推断（如 `b.map { s => s.size }` 的 U=Int64）。
                _ => return builtin_method_return_ty(&recv, method),
            };
            let c = program.classes.iter().find(|c| c.name == base)?;
            let m = c.methods.iter().find(|m| {
                let short = m.func.name.rsplit('.').next().unwrap_or(m.func.name.as_str());
                short == method.as_str() && m.func.params.len() == args.len() + 1
            })?;
            let mut cb: HashMap<std::string::String, Type> = HashMap::new();
            if c.type_params.len() == rargs.len() {
                for (tp, a) in c.type_params.iter().zip(rargs.iter()) {
                    cb.insert(tp.clone(), a.clone());
                }
            }
            let mut mb: HashMap<std::string::String, Type> = HashMap::new();
            for (p, a) in m.func.params.iter().skip(1).zip(args.iter()) {
                let pty = substitute_type(&p.ty, &cb);
                match (&pty, a) {
                    (
                        Type::Function { params: fps, ret },
                        E::Lambda { params: lps, body, .. },
                    ) => {
                        let mut sub_locals = locals.clone();
                        for ((n, _), ft) in lps.iter().zip(fps.iter()) {
                            sub_locals.insert(n.clone(), ft.clone());
                        }
                        if let Option::Some(bt) = deep_expr_ast_ty(body, &sub_locals, program) {
                            if let Option::Some(Type::TypeParam(mn)) = ret.as_ref().as_ref() {
                                if !contains_type_param(&bt) {
                                    mb.insert(mn.clone(), bt);
                                }
                            }
                        }
                    }
                    _ => {
                        if let Option::Some(at) = deep_expr_ast_ty(a, locals, program) {
                            unify_static_tp(&pty, &at, &mut mb);
                        }
                    }
                }
            }
            let mtas: Vec<Type> = match type_args {
                Option::Some(tas) if !tas.iter().any(contains_type_param) => tas.clone(),
                _ => m
                    .func
                    .type_params
                    .iter()
                    .map(|tp| mb.get(tp).cloned())
                    .collect::<Option<Vec<_>>>()?,
            };
            if mtas.len() != m.func.type_params.len() {
                return Option::None;
            }
            let mut all = cb;
            for (tp, ta) in m.func.type_params.iter().zip(mtas.iter()) {
                all.insert(tp.clone(), ta.clone());
            }
            let ret = substitute_type(m.func.return_type.as_ref()?, &all);
            if contains_type_param(&ret) {
                Option::None
            } else {
                Option::Some(ret)
            }
        }
        _ => Option::None,
    }
}

/// w114a：推断「类型前缀静态调用」`Owner<OwnerArgs>.method(args)` 的返回类型。
///
/// 用于静态泛型工厂的嵌套/链式调用（`G<Int64>.make(G<Int64>.make(7))`）：
/// 外层实参本身是内层静态调用，`infer_static_arg_ast_type` 无法得知其类型，
/// 导致外层方法级类型实参推断失败、调用不特化而读到零值。
/// 支持类方法（`ClassDef.methods`）与结构体/枚举成员（lift 出的 `Owner.method`）。
fn infer_type_prefixed_static_call_ty(
    program: &Program,
    owner: &str,
    owner_args: &[Type],
    method: &str,
    args: &[Expr],
    locals: &HashMap<String, Type>,
    explicit_tas: Option<&[Type]>,
) -> Option<Type> {
    let owner_tps: Vec<String>;
    let method_tps: Vec<String>;
    let param_tys: Vec<Type>;
    let ret_ty: Type;
    if let Some(c) = program
        .classes
        .iter()
        .find(|c| c.name == owner && c.type_params.len() == owner_args.len())
    {
        let m = c.methods.iter().find(|m| {
            let short = m.func.name.rsplit('.').next().unwrap_or(m.func.name.as_str());
            short == method
                && m.is_static
                && m.func.params.iter().filter(|p| p.name != "this").count() == args.len()
        })?;
        owner_tps = c.type_params.clone();
        method_tps = m.func.type_params.clone();
        param_tys = m
            .func
            .params
            .iter()
            .filter(|p| p.name != "this")
            .map(|p| p.ty.clone())
            .collect();
        ret_ty = m.func.return_type.clone()?;
    } else {
        let fname = format!("{}.{}", owner, method);
        let f = program.functions.iter().find(|f| {
            f.name == fname
                && f.params.iter().filter(|p| p.name != "this").count() == args.len()
        })?;
        owner_tps = program
            .structs
            .iter()
            .find(|s| s.name == owner)
            .map(|s| s.type_params.clone())
            .or_else(|| {
                program
                    .enums
                    .iter()
                    .find(|e| e.name == owner)
                    .map(|e| e.type_params.clone())
            })?;
        if owner_tps.len() != owner_args.len() {
            return Option::None;
        }
        method_tps = f.type_params.clone();
        param_tys = f
            .params
            .iter()
            .filter(|p| p.name != "this")
            .map(|p| p.ty.clone())
            .collect();
        ret_ty = f.return_type.clone()?;
    }
    let mut cb: HashMap<String, Type> = HashMap::new();
    for (tp, ta) in owner_tps.iter().zip(owner_args.iter()) {
        cb.insert(tp.clone(), ta.clone());
    }
    let mtas: Vec<Type> = match explicit_tas {
        Option::Some(tas) if tas.len() == method_tps.len() => tas.to_vec(),
        _ => {
            let mut mb: HashMap<String, Type> = HashMap::new();
            for (pty, a) in param_tys.iter().zip(args.iter()) {
                let pty = substitute_type(pty, &cb);
                if let Option::Some(at) = deep_expr_ast_ty(a, locals, program) {
                    unify_static_tp(&pty, &at, &mut mb);
                }
            }
            method_tps
                .iter()
                .map(|tp| mb.get(tp).cloned())
                .collect::<Option<Vec<_>>>()?
        }
    };
    let mut all = cb;
    for (tp, ta) in method_tps.iter().zip(mtas.iter()) {
        all.insert(tp.clone(), ta.clone());
    }
    let ret = substitute_type(&ret_ty, &all);
    if contains_type_param(&ret) {
        Option::None
    } else {
        Option::Some(ret)
    }
}

/// w75b（项 4）：由类级实参代入 + λ 体类型推断，绑定方法级类型参数。
fn infer_lambda_tas(
    program: &Program,
    class_tps: &[String],
    recv_args: &[Type],
    params: &[Param],
    method_tps: &[String],
    args: &[Expr],
    locals: &HashMap<String, Type>,
    ctx: &crate::chir::type_inference::TypeInferenceContext,
    arg_offset: usize,
) -> Option<Vec<Type>> {
    if method_tps.is_empty() {
        return None;
    }
    let mut cb: HashMap<String, Type> = HashMap::new();
    if class_tps.len() == recv_args.len() {
        for (tp, a) in class_tps.iter().zip(recv_args.iter()) {
            cb.insert(tp.clone(), a.clone());
        }
    }
    let mut mb: HashMap<String, Type> = HashMap::new();
    // w76a：arg_offset 跳过隐式 this —— 类实例方法 params[0]=this，实参从 1 起。
    for (p, a) in params.iter().skip(arg_offset).zip(args.iter()) {
        let pty = substitute_type(&p.ty, &cb);
        match (&pty, a) {
            (Type::Function { params: fps, ret }, Expr::Lambda { params: lps, body, .. }) => {
                let mut sub = ctx.clone();
                let mut sub_locals: HashMap<String, Type> = locals.clone();
                for ((n, _), ft) in lps.iter().zip(fps.iter()) {
                    sub.add_local(n.clone(), ft.clone());
                    sub_locals.insert(n.clone(), ft.clone());
                }
                for (k, v) in locals {
                    sub.add_local(k.clone(), v.clone());
                }
                // w76a（D2）：嵌套隐式泛型 λ 体（内层 `map<...>`）在单态化前
                // type_inference 只能得到含 TypeParam 的模板返回，故回退到 AST 深度
                // 推断（deep_expr_ast_ty）得到具体类型（如 `Box<Int64>`）。
                let bt = sub
                    .infer_expr(body)
                    .ok()
                    .filter(|t| !contains_type_param(t))
                    .or_else(|| deep_expr_ast_ty(body, &sub_locals, program));
                if let Some(bt) = bt {
                    if let Some(Type::TypeParam(m)) = ret.as_ref().as_ref() {
                        if !contains_type_param(&bt)
                            && !matches!(bt, Type::Unit | Type::Nothing)
                        {
                            mb.insert(m.clone(), bt);
                        }
                    }
                }
            }
            _ => {
                if let Some(at) = infer_static_arg_ast_type(a)
                    .or_else(|| deep_expr_ast_ty(a, locals, program))
                {
                    unify_static_tp(&pty, &at, &mut mb);
                }
            }
        }
    }
    let tas: Option<Vec<Type>> =
        method_tps.iter().map(|tp| mb.get(tp).cloned()).collect();
    tas.filter(|v| !v.is_empty())
}

/// w75b（项 4）：从 AST 表达式读取静态类型（局部变量注解 / 构造 / 强制转换）。
fn infer_ast_ty(e: &Expr, locals: &HashMap<String, Type>) -> Option<Type> {
    match e {
        Expr::Var(n) => locals.get(n).cloned(),
        Expr::ConstructorCall { name, type_args, .. }
        | Expr::StructInit { name, type_args, .. } => Some(Type::Struct(
            name.clone(),
            type_args.clone().unwrap_or_default(),
        )),
        Expr::Call { name, type_args: Some(tas), args, named_args, .. }
            if args.is_empty() && named_args.is_empty() =>
        {
            Some(Type::Struct(name.clone(), tas.clone()))
        }
        Expr::Cast { target_ty, .. } => Some(target_ty.clone()),
        _ => None,
    }
}

/// w75b（项 4）：收集函数体内带类型注解/可推断的局部绑定类型。
fn collect_annot_locals(stmts: &[Stmt], locals: &mut HashMap<String, Type>) {
    for s in stmts {
        match s {
            Stmt::Let { pattern, ty, value } | Stmt::Var { pattern, ty, value } => {
                let t = ty.clone().or_else(|| infer_ast_ty(value, locals));
                if let Some(t) = t {
                    if !matches!(t, Type::TypeParam(_)) {
                        if let Pattern::Binding(n) = pattern {
                            locals.insert(n.clone(), t);
                        }
                    }
                }
            }
            Stmt::Const { name, ty, value, .. } => {
                if let Some(t) = ty.clone().or_else(|| infer_ast_ty(value, locals)) {
                    locals.insert(name.clone(), t);
                }
            }
            Stmt::While { body, .. }
            | Stmt::WhileLet { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::For { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body } => collect_annot_locals(body, locals),
            _ => {}
        }
    }
}

/// w72c：收集方法级泛型调用 `obj.method<T,...>(...)` 的具体类型实参。
///
/// 仅保留能对应到某个类上「同名、同元数类型参数」泛型方法定义的实例化，避免
/// 误改内建/非泛型方法调用。返回按修饰名稳定排序去重后的 (方法短名, 类型实参)。
fn collect_method_insts(program: &Program) -> Vec<(String, Vec<Type>)> {
    let mut raw: HashSet<(String, Vec<Type>)> = HashSet::new();
    for f in &program.functions {
        scan_method_calls(&f.body, program, &mut raw);
        scan_implicit_static_method_calls(&f.body, &f.params, program, &mut raw);
    }
    for c in &program.classes {
        for m in &c.methods {
            scan_method_calls(&m.func.body, program, &mut raw);
            scan_implicit_static_method_calls(&m.func.body, &m.func.params, program, &mut raw);
        }
        if let Some(i) = &c.init {
            scan_method_calls(&i.body, program, &mut raw);
            scan_implicit_static_method_calls(&i.body, &i.params, program, &mut raw);
        }
        for i in &c.inits {
            scan_method_calls(&i.body, program, &mut raw);
            scan_implicit_static_method_calls(&i.body, &i.params, program, &mut raw);
        }
        if let Some(d) = &c.deinit {
            scan_method_calls(d, program, &mut raw);
            scan_implicit_static_method_calls(d, &[], program, &mut raw);
        }
        if let Some(s) = &c.static_init {
            scan_method_calls(s, program, &mut raw);
            scan_implicit_static_method_calls(s, &[], program, &mut raw);
        }
    }
    for it in &program.interfaces {
        for m in &it.methods {
            if let Some(b) = &m.default_body {
                scan_method_calls(b, program, &mut raw);
                scan_implicit_static_method_calls(b, &m.params, program, &mut raw);
            }
        }
    }
    for ext in &program.extends {
        for m in &ext.methods {
            scan_method_calls(&m.body, program, &mut raw);
            scan_implicit_static_method_calls(&m.body, &m.params, program, &mut raw);
        }
    }
    // w75b（项 4）：`b.map { s => s.size }` —— 实例方法泛型实参由 λ 体返回类型推断
    // （无显式 `<U>`）。收集到的 (方法短名, 类型实参) 使 monomorph 生成
    // `GenBox$String.map$Int64` 等特化方法，调用点方可解析到它。
    raw.extend(collect_implicit_lambda_method_insts(program));

    let mut out: Vec<(String, Vec<Type>)> = raw
        .into_iter()
        .filter(|(mname, margs)| {
            program.classes.iter().any(|c| {
                c.methods.iter().any(|m| {
                    let short = m.func.name.rsplit('.').next().unwrap_or(m.func.name.as_str());
                    !m.func.type_params.is_empty()
                        && short == mname.as_str()
                        && m.func.type_params.len() == margs.len()
                })
            })
            // w74a（D3）：extend 中的方法级泛型成员（`extend<T> Box<T> { func
            // map2<U> }`）同样要收集其实例化，否则调用点不改名、且 monomorph
            // 的 extend 特化无法合成 `Box$Int64.map2$String`。
            || program.extends.iter().any(|e| {
                e.methods.iter().any(|m| {
                    let short = m.name.rsplit('.').next().unwrap_or(m.name.as_str());
                    !m.type_params.is_empty()
                        && short == mname.as_str()
                        && m.type_params.len() == margs.len()
                })
            })
            // w114a：结构体/枚举成员函数以顶级函数 `S.m` 形式存在，其方法级
            // 泛型实例需同样收集，否则 `S.id<String>` 不参与改名/特化。
            || program.functions.iter().any(|f| {
                f.name.contains('.')
                    && !f.type_params.is_empty()
                    && f.name.rsplit('.').next().unwrap_or(f.name.as_str()) == mname.as_str()
                    && f.type_params.len() == margs.len()
            })
            // w120b：接口静态泛型方法（`interface I { static func id<T>(x: T): T }`）
            // 的显式/隐式实例同样需收集，否则 monomorph 不合成 `I.id$Int64`，
            // `I.id<Int64>(7)` 的调用点解析不到实现（输出零值）。
            || program.interfaces.iter().any(|it| {
                it.methods.iter().any(|m| {
                    m.is_static
                        && !m.type_params.is_empty()
                        && m.name == mname.as_str()
                        && m.type_params.len() == margs.len()
                })
            })
        })
        .collect();
    out.sort_by_cached_key(|(n, args)| method_mangled_short(n, args));
    out
}

/// w72c：以方法级泛型实例化为种子，把「代入方法类型实参后新出现的」泛型类/
/// 结构体/枚举实例补入集合（迭代到不动点）。类级类型参数保持不变（仍为
/// TypeParam），含类型参数的类型跳过，避免产生伪实例。
fn expand_insts_from_method_insts(
    program: &Program,
    method_insts: &[(String, Vec<Type>)],
    struct_insts: &mut HashSet<(String, Vec<Type>)>,
    enum_insts: &mut HashSet<(String, Vec<Type>)>,
    class_insts: &mut HashSet<(String, Vec<Type>)>,
) {
    let gs: HashMap<String, usize> = program
        .structs
        .iter()
        .filter(|s| !s.type_params.is_empty())
        .map(|s| (s.name.clone(), s.type_params.len()))
        .collect();
    let ge: HashMap<String, usize> = program
        .enums
        .iter()
        .filter(|e| !e.type_params.is_empty())
        .map(|e| (e.name.clone(), e.type_params.len()))
        .collect();
    let gc: HashMap<String, usize> = program
        .classes
        .iter()
        .filter(|c| !c.type_params.is_empty())
        .map(|c| (c.name.clone(), c.type_params.len()))
        .collect();

    fn collect_ty(
        ty: &Type,
        gs: &HashMap<String, usize>,
        ge: &HashMap<String, usize>,
        gc: &HashMap<String, usize>,
        si: &mut HashSet<(String, Vec<Type>)>,
        ei: &mut HashSet<(String, Vec<Type>)>,
        ci: &mut HashSet<(String, Vec<Type>)>,
    ) {
        match ty {
            Type::Struct(name, args) if !args.is_empty() => {
                if !args.iter().any(contains_type_param) {
                    if gs.get(name) == Some(&args.len()) {
                        si.insert((name.clone(), args.clone()));
                    }
                    if ge.get(name) == Some(&args.len()) {
                        ei.insert((name.clone(), args.clone()));
                    }
                    if gc.get(name) == Some(&args.len()) {
                        ci.insert((name.clone(), args.clone()));
                    }
                }
                for a in args {
                    collect_ty(a, gs, ge, gc, si, ei, ci);
                }
            }
            Type::Array(i) | Type::Option(i) | Type::Slice(i) => {
                collect_ty(i, gs, ge, gc, si, ei, ci)
            }
            Type::Map(k, v) => {
                collect_ty(k, gs, ge, gc, si, ei, ci);
                collect_ty(v, gs, ge, gc, si, ei, ci);
            }
            Type::Result(a, b) => {
                collect_ty(a, gs, ge, gc, si, ei, ci);
                collect_ty(b, gs, ge, gc, si, ei, ci);
            }
            Type::Tuple(ts) => {
                for t in ts {
                    collect_ty(t, gs, ge, gc, si, ei, ci);
                }
            }
            Type::Function { params, ret } => {
                for p in params {
                    collect_ty(p, gs, ge, gc, si, ei, ci);
                }
                if let Some(r) = ret.as_ref() {
                    collect_ty(r, gs, ge, gc, si, ei, ci);
                }
            }
            _ => {}
        }
    }

    let empty = RewriteMap {
        func_rewrites: HashMap::new(),
        struct_rewrites: HashMap::new(),
        struct_pattern_rewrites: HashMap::new(),
        method_renames: HashMap::new(),
        bare_static_renames: HashMap::new(),
        iface_prefix_names: HashSet::new(),
        generic_fn_defs: HashMap::new(),
    };

    for _round in 0..32 {
        let before = struct_insts.len() + enum_insts.len() + class_insts.len();
        for (mname, margs) in method_insts {
            for c in &program.classes {
                for m in &c.methods {
                    let short = m.func.name.rsplit('.').next().unwrap_or(m.func.name.as_str());
                    if short != mname.as_str() || m.func.type_params.len() != margs.len() {
                        continue;
                    }
                    let subst: HashMap<String, Type> = m
                        .func
                        .type_params
                        .iter()
                        .cloned()
                        .zip(margs.iter().cloned())
                        .collect();
                    for p in &m.func.params {
                        collect_ty(
                            &substitute_type(&p.ty, &subst),
                            &gs, &ge, &gc, struct_insts, enum_insts, class_insts,
                        );
                    }
                    if let Some(r) = &m.func.return_type {
                        collect_ty(
                            &substitute_type(r, &subst),
                            &gs, &ge, &gc, struct_insts, enum_insts, class_insts,
                        );
                    }
                    let body_sub: Vec<Stmt> = m
                        .func
                        .body
                        .iter()
                        .cloned()
                        .map(|s| substitute_stmt(s, &subst, &empty))
                        .collect();
                    for s in &body_sub {
                        s.walk(&mut |e: &Expr| match e {
                            Expr::ConstructorCall { name, type_args: Some(tas), .. }
                            | Expr::StructInit { name, type_args: Some(tas), .. }
                            | Expr::Call { name, type_args: Some(tas), .. } => {
                                if !tas.is_empty() && !tas.iter().any(contains_type_param) {
                                    if gs.get(name) == Some(&tas.len()) {
                                        struct_insts.insert((name.clone(), tas.clone()));
                                    }
                                    if ge.get(name) == Some(&tas.len()) {
                                        enum_insts.insert((name.clone(), tas.clone()));
                                    }
                                    if gc.get(name) == Some(&tas.len()) {
                                        class_insts.insert((name.clone(), tas.clone()));
                                    }
                                }
                            }
                            _ => {}
                        });
                    }
                }
            }
        }
        // w114a：结构体/枚举成员函数被 lift 为顶级函数 `S.m`，其方法级泛型实参
        // 代入同样需要补全实例：如 `SB.of<U>` 返回 `SB<U>`，U=String 时须把
        // `SB<String>` 加入结构体实例集合（否则特化方法体内构造的实例无布局）。
        for (mname, margs) in method_insts {
            for f in &program.functions {
                if !f.name.contains('.') {
                    continue;
                }
                let short = f.name.rsplit('.').next().unwrap_or(f.name.as_str());
                if short != mname.as_str() || f.type_params.len() != margs.len() {
                    continue;
                }
                let subst: HashMap<String, Type> = f
                    .type_params
                    .iter()
                    .cloned()
                    .zip(margs.iter().cloned())
                    .collect();
                for p in &f.params {
                    collect_ty(
                        &substitute_type(&p.ty, &subst),
                        &gs, &ge, &gc, struct_insts, enum_insts, class_insts,
                    );
                }
                if let Some(r) = &f.return_type {
                    collect_ty(
                        &substitute_type(r, &subst),
                        &gs, &ge, &gc, struct_insts, enum_insts, class_insts,
                    );
                }
                let body_sub: Vec<Stmt> = f
                    .body
                    .iter()
                    .cloned()
                    .map(|s| substitute_stmt(s, &subst, &empty))
                    .collect();
                for s in &body_sub {
                    s.walk(&mut |e: &Expr| match e {
                        Expr::ConstructorCall { name, type_args: Some(tas), .. }
                        | Expr::StructInit { name, type_args: Some(tas), .. }
                        | Expr::Call { name, type_args: Some(tas), .. } => {
                            if !tas.is_empty() && !tas.iter().any(contains_type_param) {
                                if gs.get(name) == Some(&tas.len()) {
                                    struct_insts.insert((name.clone(), tas.clone()));
                                }
                                if ge.get(name) == Some(&tas.len()) {
                                    enum_insts.insert((name.clone(), tas.clone()));
                                }
                                if gc.get(name) == Some(&tas.len()) {
                                    class_insts.insert((name.clone(), tas.clone()));
                                }
                            }
                        }
                        _ => {}
                    });
                }
            }
        }
        // w74a（D3）：extend 方法级泛型（`extend<T> Box<T> { func map2<U> }`）的
        // 方法实参代入：补入其形参/返回类型/体内构造出现的具体泛型实参
        // （如 `map2<String>` 体内 `Box<U>` → `Box<String>`）。否则 Box$String 等
        // 不被实例化，布局表缺失使 `.v` 字段类型退回模板 TypeParam(T)。
        for (mname, margs) in method_insts {
            for e in &program.extends {
                for m in &e.methods {
                    let short = m.name.rsplit('.').next().unwrap_or(m.name.as_str());
                    if short != mname.as_str() || m.type_params.len() != margs.len() {
                        continue;
                    }
                    let subst: HashMap<String, Type> = m
                        .type_params
                        .iter()
                        .cloned()
                        .zip(margs.iter().cloned())
                        .collect();
                    for p in &m.params {
                        collect_ty(
                            &substitute_type(&p.ty, &subst),
                            &gs, &ge, &gc, struct_insts, enum_insts, class_insts,
                        );
                    }
                    if let Some(r) = &m.return_type {
                        collect_ty(
                            &substitute_type(r, &subst),
                            &gs, &ge, &gc, struct_insts, enum_insts, class_insts,
                        );
                    }
                    let body_sub: Vec<Stmt> = m
                        .body
                        .iter()
                        .cloned()
                        .map(|s| substitute_stmt(s, &subst, &empty))
                        .collect();
                    for s in &body_sub {
                        s.walk(&mut |e: &Expr| match e {
                            Expr::ConstructorCall { name, type_args: Some(tas), .. }
                            | Expr::StructInit { name, type_args: Some(tas), .. }
                            | Expr::Call { name, type_args: Some(tas), .. } => {
                                if !tas.is_empty() && !tas.iter().any(contains_type_param) {
                                    if gs.get(name) == Some(&tas.len()) {
                                        struct_insts.insert((name.clone(), tas.clone()));
                                    }
                                    if ge.get(name) == Some(&tas.len()) {
                                        enum_insts.insert((name.clone(), tas.clone()));
                                    }
                                    if gc.get(name) == Some(&tas.len()) {
                                        class_insts.insert((name.clone(), tas.clone()));
                                    }
                                }
                            }
                            _ => {}
                        });
                    }
                }
            }
        }
        // w120b：接口静态泛型方法（`interface I { static func boxed<T>(x:T): Box<T> }`）
        // 的形参/返回/体内构造同样补全泛型实例；否则 `I.boxed<String>(…)` 返回的
        // `Box<String>` 无布局（`Box$String` 未被实例化，字段读垃圾）。
        for (mname, margs) in method_insts {
            for it in &program.interfaces {
                if !it.type_params.is_empty() {
                    continue;
                }
                for m in &it.methods {
                    if !m.is_static
                        || m.type_params.is_empty()
                        || m.name != *mname
                        || m.type_params.len() != margs.len()
                    {
                        continue;
                    }
                    let Some(body) = &m.default_body else {
                        continue;
                    };
                    let subst: HashMap<String, Type> = m
                        .type_params
                        .iter()
                        .cloned()
                        .zip(margs.iter().cloned())
                        .collect();
                    for p in &m.params {
                        collect_ty(
                            &substitute_type(&p.ty, &subst),
                            &gs, &ge, &gc, struct_insts, enum_insts, class_insts,
                        );
                    }
                    if let Some(r) = &m.return_type {
                        collect_ty(
                            &substitute_type(r, &subst),
                            &gs, &ge, &gc, struct_insts, enum_insts, class_insts,
                        );
                    }
                    let body_sub: Vec<Stmt> = body
                        .iter()
                        .cloned()
                        .map(|s| substitute_stmt(s, &subst, &empty))
                        .collect();
                    for s in &body_sub {
                        s.walk(&mut |e: &Expr| match e {
                            Expr::ConstructorCall { name, type_args: Some(tas), .. }
                            | Expr::StructInit { name, type_args: Some(tas), .. }
                            | Expr::Call { name, type_args: Some(tas), .. } => {
                                if !tas.is_empty() && !tas.iter().any(contains_type_param) {
                                    if gs.get(name) == Some(&tas.len()) {
                                        struct_insts.insert((name.clone(), tas.clone()));
                                    }
                                    if ge.get(name) == Some(&tas.len()) {
                                        enum_insts.insert((name.clone(), tas.clone()));
                                    }
                                    if gc.get(name) == Some(&tas.len()) {
                                        class_insts.insert((name.clone(), tas.clone()));
                                    }
                                }
                            }
                            _ => {}
                        });
                    }
                }
            }
        }
        if struct_insts.len() + enum_insts.len() + class_insts.len() == before {
            break;
        }
    }
}


/// w122a：接口静态方法 owner 实例合成函数的**体内泛型实例**补收。
///
/// owner 实例（`I<Int64>.make(...)`、实现类 `C.boxed(...)`）的函数体在
/// `collect_instantiations` / `expand_insts_from_method_insts` 之后才按 owner 链
/// 与方法级类型实参代入合成。若体内构造/返回的是泛型结构体（`Holder<T>` 代入
/// 后为 `Holder<Int64>`/`Holder<String>`），不在此补入 `struct_insts`，则
/// `Holder$Int64`/`Holder$String` 不被单态化，调用点只能拿到泛型模板布局
/// （字段按 TypeParam 处理 → String 载荷读垃圾；Int64 恰好同宽度而不暴露）。
/// 此处以合成时相同的替换表重扫形参/返回/体，迭代到不动点。
fn expand_iface_owner_func_insts(
    program: &Program,
    owner_calls: &[IfaceStaticOwnerCall],
    struct_insts: &mut HashSet<(String, Vec<Type>)>,
    enum_insts: &mut HashSet<(String, Vec<Type>)>,
    class_insts: &mut HashSet<(String, Vec<Type>)>,
) {
    let gs: HashMap<String, usize> = program
        .structs
        .iter()
        .filter(|s| !s.type_params.is_empty())
        .map(|s| (s.name.clone(), s.type_params.len()))
        .collect();
    let ge: HashMap<String, usize> = program
        .enums
        .iter()
        .filter(|e| !e.type_params.is_empty())
        .map(|e| (e.name.clone(), e.type_params.len()))
        .collect();
    let gc: HashMap<String, usize> = program
        .classes
        .iter()
        .filter(|c| !c.type_params.is_empty())
        .map(|c| (c.name.clone(), c.type_params.len()))
        .collect();

    fn collect_ty(
        ty: &Type,
        gs: &HashMap<String, usize>,
        ge: &HashMap<String, usize>,
        gc: &HashMap<String, usize>,
        si: &mut HashSet<(String, Vec<Type>)>,
        ei: &mut HashSet<(String, Vec<Type>)>,
        ci: &mut HashSet<(String, Vec<Type>)>,
    ) {
        match ty {
            Type::Struct(name, args) if !args.is_empty() => {
                if !args.iter().any(contains_type_param) {
                    if gs.get(name) == Some(&args.len()) {
                        si.insert((name.clone(), args.clone()));
                    }
                    if ge.get(name) == Some(&args.len()) {
                        ei.insert((name.clone(), args.clone()));
                    }
                    if gc.get(name) == Some(&args.len()) {
                        ci.insert((name.clone(), args.clone()));
                    }
                }
                for a in args {
                    collect_ty(a, gs, ge, gc, si, ei, ci);
                }
            }
            Type::Array(i) | Type::Option(i) | Type::Slice(i) => {
                collect_ty(i, gs, ge, gc, si, ei, ci)
            }
            Type::Map(k, v) => {
                collect_ty(k, gs, ge, gc, si, ei, ci);
                collect_ty(v, gs, ge, gc, si, ei, ci);
            }
            Type::Result(a, b) => {
                collect_ty(a, gs, ge, gc, si, ei, ci);
                collect_ty(b, gs, ge, gc, si, ei, ci);
            }
            Type::Tuple(ts) => {
                for t in ts {
                    collect_ty(t, gs, ge, gc, si, ei, ci);
                }
            }
            Type::Function { params, ret } => {
                for p in params {
                    collect_ty(p, gs, ge, gc, si, ei, ci);
                }
                if let Some(r) = ret.as_ref() {
                    collect_ty(r, gs, ge, gc, si, ei, ci);
                }
            }
            _ => {}
        }
    }

    let empty = RewriteMap {
        func_rewrites: HashMap::new(),
        struct_rewrites: HashMap::new(),
        struct_pattern_rewrites: HashMap::new(),
        method_renames: HashMap::new(),
        bare_static_renames: HashMap::new(),
        iface_prefix_names: HashSet::new(),
        generic_fn_defs: HashMap::new(),
    };

    for _round in 0..32 {
        let before = struct_insts.len() + enum_insts.len() + class_insts.len();
        for call in owner_calls {
            let Some(it) = program.interfaces.iter().find(|i| i.name == call.iface) else {
                continue;
            };
            let Some(m) = it.methods.iter().find(|m| {
                m.is_static
                    && m.name == call.method
                    && m.type_params.len() == call.margs.len()
                    && m.default_body.is_some()
            }) else {
                continue;
            };
            let mut subst = call.subst.clone();
            for (tp, ta) in m.type_params.iter().zip(call.margs.iter()) {
                subst.insert(tp.clone(), ta.clone());
            }
            for p in &m.params {
                collect_ty(
                    &substitute_type(&p.ty, &subst),
                    &gs, &ge, &gc, struct_insts, enum_insts, class_insts,
                );
            }
            if let Some(r) = &m.return_type {
                collect_ty(
                    &substitute_type(r, &subst),
                    &gs, &ge, &gc, struct_insts, enum_insts, class_insts,
                );
            }
            let body_sub: Vec<Stmt> = m
                .default_body
                .as_ref()
                .unwrap()
                .iter()
                .cloned()
                .map(|s| substitute_stmt(s, &subst, &empty))
                .collect();
            for s in &body_sub {
                s.walk(&mut |e: &Expr| match e {
                    Expr::ConstructorCall { name, type_args: Some(tas), .. }
                    | Expr::StructInit { name, type_args: Some(tas), .. }
                    | Expr::Call { name, type_args: Some(tas), .. } => {
                        if !tas.is_empty() && !tas.iter().any(contains_type_param) {
                            if gs.get(name) == Some(&tas.len()) {
                                struct_insts.insert((name.clone(), tas.clone()));
                            }
                            if ge.get(name) == Some(&tas.len()) {
                                enum_insts.insert((name.clone(), tas.clone()));
                            }
                            if gc.get(name) == Some(&tas.len()) {
                                class_insts.insert((name.clone(), tas.clone()));
                            }
                        }
                    }
                    _ => {}
                });
            }
        }
        if struct_insts.len() + enum_insts.len() + class_insts.len() == before {
            break;
        }
    }
}

/// w93a(NF13)：泛型类特化时修正隐式接收者形参（`this`/`self`）的类型。
///
/// parser 为泛型类方法插入的 `this` 形参写作 `Struct("Box", [])`（类名不带
/// 类型实参，见 parser/decl.rs 接收者插入）。`substitute_type` 无法从空的
/// 实参列表恢复 T，特化方法体内的 `this` 静态类型仍是泛型模板名 `Box`，
/// 于是函数类型字段 `f: (T,T)->Bool` 经字段类型表解析回未代入的
/// `Function([TypeParam("T"), TypeParam("T")], Bool)`，call_indirect 实参按
/// TypeParam→i32 插入 `i32.wrap_i64`，与函数值 thunk 的 `(i32,i64,i64)` 签名
/// 失配（indirect call type mismatch trap）。此处把接收者类型改写为特化类名
/// `Box$Int64`，使字段/方法解析命中特化类条目。
fn specialize_this_param_ty(
    param_name: &str,
    ty: Type,
    orig_class: &str,
    mangled_class: &str,
) -> Type {
    if (param_name == "this" || param_name == "self") && orig_class != mangled_class {
        if let Type::Struct(n, _) = &ty {
            if n == orig_class {
                return Type::Struct(mangled_class.to_string(), vec![]);
            }
        }
    }
    ty
}

/// w72c：从（类级已单态化的）泛型方法定义构造一个完全具体的 `ClassMethod`。
///
/// `subst` 同时代入类级与（可选的）方法级类型参数；`method_args` 为方法级类型
/// 实参（None 表示不追加方法名后缀）。`orig_class`/`mangled_class` 用于把方法名
/// 前缀替换为单态化类名。
fn build_specialized_class_method(
    m: &ClassMethod,
    subst: &HashMap<String, Type>,
    orig_class: &str,
    mangled_class: &str,
    method_args: Option<&[Type]>,
    rewrites: &RewriteMap,
) -> ClassMethod {
    build_specialized_class_method_named(m, subst, orig_class, mangled_class, method_args, rewrites, &HashSet::new())
}

fn build_specialized_class_method_named(
    m: &ClassMethod,
    subst: &HashMap<String, Type>,
    orig_class: &str,
    mangled_class: &str,
    method_args: Option<&[Type]>,
    rewrites: &RewriteMap,
    static_short_names: &HashSet<String>,
) -> ClassMethod {
    let mut method_name = if m.func.name.starts_with(&format!("{}.", orig_class)) {
        m.func.name.replacen(orig_class, mangled_class, 1)
    } else {
        m.func.name.clone()
    };
    if let Some(args) = method_args {
        let short = method_name
            .rsplit('.')
            .next()
            .unwrap_or(method_name.as_str())
            .to_string();
        let suffix = method_mangled_short(&short, args);
        method_name = match method_name.rfind('.') {
            Some(pos) => format!("{}.{}", &method_name[..pos], suffix),
            None => suffix,
        };
    }
    ClassMethod {
        override_: m.override_,
        has_override_kw: m.has_override_kw,
        is_static: m.is_static,
        is_open: m.is_open,
        is_abstract: m.is_abstract,
        has_body: m.has_body,
        is_prop_mut: m.is_prop_mut,
        is_const: m.is_const,
        func: Function {
            is_unsafe: false,
            is_mut: false,
            is_c_func: false,
            is_const: false,
            visibility: m.func.visibility.clone(),
            name: method_name,
            type_params: vec![],
            constraints: vec![],
            params: m
                .func
                .params
                .iter()
                .map(|p| Param {
                    name: p.name.clone(),
                    ty: specialize_this_param_ty(
                        &p.name,
                        substitute_type(&p.ty, subst),
                        orig_class,
                        mangled_class,
                    ),
                    default: p
                        .default
                        .as_ref()
                        .map(|d| substitute_expr(d.clone(), subst, rewrites)),
                    variadic: p.variadic,
                    is_named: p.is_named,
                    is_inout: p.is_inout,
                })
                .collect(),
            return_type: m.func.return_type.as_ref().map(|t| substitute_type(t, subst)),
            throws: m.func.throws.clone(),
            body: {
                let mut body: Vec<Stmt> = m
                    .func
                    .body
                    .iter()
                    .cloned()
                    .map(|s| substitute_stmt(s, subst, rewrites))
                    .collect();
                // w154c：同类 static 方法以裸名作一等值（`MinHeap<T>(cmpT)`）
                // 时，特化体中的 Var("cmpT") 仍指向模板 static——thunk 按模板
                // 签名合成（形参含未代入 T 的元组），与调用点期望的特化签名
                // 类型身份不一致 → 运行期 indirect call type mismatch
                // （DijkstraClosestFirstIterator.compareTuples 即此形态）。
                // 特化体内裸名引用同类 static 方法改写到特化名，thunk 随特化
                // static 的代入签名合成。
                if !static_short_names.is_empty() {
                    walk_all_exprs_mut(&mut body, &mut |e: &mut Expr| {
                        match e {
                            Expr::Var(n) => {
                                if static_short_names.contains(n) {
                                    *n = format!("{}.{}", mangled_class, n);
                                }
                            }
                            Expr::GenericFunctionRef { name, .. } => {
                                if static_short_names.contains(name) {
                                    *name = format!("{}.{}", mangled_class, name);
                                }
                            }
                            _ => {}
                        }
                    });
                }
                body
            },
            extern_import: None,
        },
    }
}

/// w72c：就地特化一个「非泛型类」上的方法级泛型方法（`class C { func f<U>() }`）。
/// 每个匹配的方法级实例化生成一个 `C.f$U`；原泛型方法保留（供同类中以「未显式
/// 类型实参」调用时按旧行为解析）。无匹配实例化时仅保留原样。
fn specialize_class_generic_methods(
    class: &mut ClassDef,
    method_insts: &[(String, Vec<Type>)],
    rewrites: &RewriteMap,
) {
    if class.methods.iter().all(|m| m.func.type_params.is_empty()) {
        return;
    }
    let class_name = class.name.clone();
    let old = std::mem::take(&mut class.methods);
    let mut out: Vec<ClassMethod> = Vec::with_capacity(old.len());
    for m in old {
        if !m.func.type_params.is_empty() {
            let short = m
                .func
                .name
                .rsplit('.')
                .next()
                .unwrap_or(m.func.name.as_str())
                .to_string();
            let mut matches: Vec<&Vec<Type>> = method_insts
                .iter()
                .filter(|(n, ta)| n == &short && ta.len() == m.func.type_params.len())
                .map(|(_, ta)| ta)
                .collect();
            matches.sort_by_cached_key(|ta| {
                ta.iter().map(type_mangle_suffix).collect::<Vec<_>>().join("$")
            });
            for margs in matches {
                let subst: HashMap<String, Type> =
                    m.func.type_params.iter().cloned().zip(margs.iter().cloned()).collect();
                out.push(build_specialized_class_method(
                    &m,
                    &subst,
                    &class_name,
                    &class_name,
                    Some(margs),
                    rewrites,
                ));
            }
        }
        // 保留原泛型方法：非泛型类上的 free-U 方法在同类中以「未显式类型实参」
        // 调用时仍可（旧行为）解析到它；显式 `obj.m<T>(...)` 已改名为 `m$T`。
        out.push(m);
    }
    class.methods = out;
}

// ═══════════════════════════════════════════════════════════════════════════
// w147a：局部泛型函数单态化
//
// `Stmt::LocalFunc` 声明的泛型函数（`func id<T>(x: T): T`）此前不被单态化：
// 其合成闭包保留 `TypeParam` 形参/返回，运行期 `TypeParam → i32` 透传，导致
// Int64/Float64 实参被截断、返回类型在调用点退化为 TypeParam（`String + String`
// 走数值加法 → 输出空串）。这里在 monomorph 末尾对每个语句块内直接声明的泛型
// 局部函数按调用点类型实参生成特化副本（`id$String`），并用既有 `substitute_stmt`
// 重写调用点。
// ═══════════════════════════════════════════════════════════════════════════

/// 可变遍历语句列表中所有表达式（含嵌套块、λ、局部函数体，传递式）。
pub(crate) fn walk_all_exprs_mut(stmts: &mut [Stmt], f: &mut dyn FnMut(&mut Expr)) {
    for s in stmts {
        walk_stmt_exprs_mut(s, f);
    }
}

fn walk_assign_target_mut(t: &mut AssignTarget, f: &mut dyn FnMut(&mut Expr)) {
    match t {
        AssignTarget::Index { index, .. } | AssignTarget::IndexPath { index, .. } => {
            walk_expr_exprs_mut(index, f)
        }
        AssignTarget::ExprIndex { expr, index } => {
            walk_expr_exprs_mut(expr, f);
            walk_expr_exprs_mut(index, f);
        }
        AssignTarget::ExprField { object, .. } | AssignTarget::OptionalField { object, .. } => {
            walk_expr_exprs_mut(object, f)
        }
        AssignTarget::Slice { array, start, end } => {
            walk_expr_exprs_mut(array, f);
            walk_expr_exprs_mut(start, f);
            walk_expr_exprs_mut(end, f);
        }
        AssignTarget::Tuple(items) => {
            for sub in items {
                walk_assign_target_mut(sub, f);
            }
        }
        _ => {}
    }
}

fn walk_stmt_exprs_mut(s: &mut Stmt, f: &mut dyn FnMut(&mut Expr)) {
    use crate::ast::Stmt::*;
    match s {
        Let { value, .. } | Var { value, .. } | Expr(value) => walk_expr_exprs_mut(value, f),
        Const { value, .. } => walk_expr_exprs_mut(value, f),
        Assign { target, value } => {
            walk_assign_target_mut(target, f);
            walk_expr_exprs_mut(value, f);
        }
        Return(Option::Some(e)) => walk_expr_exprs_mut(e, f),
        While { cond, body } => {
            walk_expr_exprs_mut(cond, f);
            for s in body {
                walk_stmt_exprs_mut(s, f);
            }
        }
        WhileLet { expr, body, .. } => {
            walk_expr_exprs_mut(expr, f);
            for s in body {
                walk_stmt_exprs_mut(s, f);
            }
        }
        DoWhile { body, cond } => {
            for s in body {
                walk_stmt_exprs_mut(s, f);
            }
            walk_expr_exprs_mut(cond, f);
        }
        For { iterable, body, .. } => {
            walk_expr_exprs_mut(iterable, f);
            for s in body {
                walk_stmt_exprs_mut(s, f);
            }
        }
        Loop { body } | UnsafeBlock { body } => {
            for s in body {
                walk_stmt_exprs_mut(s, f);
            }
        }
        Assert { left, right, .. } | Expect { left, right, .. } => {
            walk_expr_exprs_mut(left, f);
            walk_expr_exprs_mut(right, f);
        }
        LocalFunc(func) => {
            for p in &mut func.params {
                if let Option::Some(d) = &mut p.default {
                    walk_expr_exprs_mut(d, f);
                }
            }
            for s in &mut func.body {
                walk_stmt_exprs_mut(s, f);
            }
        }
        Break | Continue | Return(Option::None) => {}
    }
}

fn walk_expr_exprs_mut(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    f(e);
    use crate::ast::Expr::*;
    match e {
        Unary { expr, .. } => walk_expr_exprs_mut(expr, f),
        Binary { left, right, .. } => {
            walk_expr_exprs_mut(left, f);
            walk_expr_exprs_mut(right, f);
        }
        Call { args, named_args, .. } => {
            for a in args {
                walk_expr_exprs_mut(a, f);
            }
            for (_, a) in named_args {
                walk_expr_exprs_mut(a, f);
            }
        }
        MethodCall {
            object,
            args,
            named_args,
            ..
        } => {
            walk_expr_exprs_mut(object, f);
            for a in args {
                walk_expr_exprs_mut(a, f);
            }
            for (_, a) in named_args {
                walk_expr_exprs_mut(a, f);
            }
        }
        Invoke {
            callee,
            args,
            named_args,
        } => {
            walk_expr_exprs_mut(callee, f);
            for a in args {
                walk_expr_exprs_mut(a, f);
            }
            for (_, a) in named_args {
                walk_expr_exprs_mut(a, f);
            }
        }
        SuperCall { args, named_args, .. } => {
            for a in args {
                walk_expr_exprs_mut(a, f);
            }
            for (_, a) in named_args {
                walk_expr_exprs_mut(a, f);
            }
        }
        If {
            cond,
            then_branch,
            else_branch,
        } => {
            walk_expr_exprs_mut(cond, f);
            walk_expr_exprs_mut(then_branch, f);
            if let Option::Some(x) = else_branch.as_deref_mut() {
                walk_expr_exprs_mut(x, f);
            }
        }
        IfLet {
            expr,
            then_branch,
            else_branch,
            ..
        } => {
            walk_expr_exprs_mut(expr, f);
            walk_expr_exprs_mut(then_branch, f);
            if let Option::Some(x) = else_branch.as_deref_mut() {
                walk_expr_exprs_mut(x, f);
            }
        }
        Block(stmts, tail) => {
            for s in stmts {
                walk_stmt_exprs_mut(s, f);
            }
            if let Option::Some(x) = tail.as_deref_mut() {
                walk_expr_exprs_mut(x, f);
            }
        }
        Tuple(xs) | Array(xs) | Quote { interpolations: xs } => {
            for x in xs {
                walk_expr_exprs_mut(x, f);
            }
        }
        TupleIndex { object, .. } => walk_expr_exprs_mut(object, f),
        NullCoalesce { option, default } => {
            walk_expr_exprs_mut(option, f);
            walk_expr_exprs_mut(default, f);
        }
        Interpolate(parts) => {
            for p in parts {
                if let crate::ast::InterpolatePart::Expr(x) = p {
                    walk_expr_exprs_mut(x, f);
                }
            }
        }
        Index { array, index } => {
            walk_expr_exprs_mut(array, f);
            walk_expr_exprs_mut(index, f);
        }
        StructInit { fields, .. } => {
            for (_, x) in fields {
                walk_expr_exprs_mut(x, f);
            }
        }
        ConstructorCall {
            args, named_args, ..
        } => {
            for a in args {
                walk_expr_exprs_mut(a, f);
            }
            for (_, a) in named_args {
                walk_expr_exprs_mut(a, f);
            }
        }
        Field { object, .. } | OptionalChain { object, .. } => {
            walk_expr_exprs_mut(object, f)
        }
        Range {
            start, end, step, ..
        } => {
            walk_expr_exprs_mut(start, f);
            walk_expr_exprs_mut(end, f);
            if let Option::Some(s) = step.as_deref_mut() {
                walk_expr_exprs_mut(s, f);
            }
        }
        VariantConst { arg, .. } => {
            if let Option::Some(a) = arg.as_deref_mut() {
                walk_expr_exprs_mut(a, f);
            }
        }
        Match { expr, arms } => {
            walk_expr_exprs_mut(expr, f);
            for arm in arms {
                if let Option::Some(g) = arm.guard.as_deref_mut() {
                    walk_expr_exprs_mut(g, f);
                }
                walk_expr_exprs_mut(&mut arm.body, f);
            }
        }
        Cast { expr, .. }
        | IsType { expr, .. }
        | Some(expr)
        | Ok(expr)
        | Err(expr)
        | Try(expr)
        | Throw(expr)
        | Inout(expr)
        | PostfixIncr(expr)
        | PostfixDecr(expr)
        | PrefixIncr(expr)
        | PrefixDecr(expr) => walk_expr_exprs_mut(expr, f),
        Lambda { body, .. } => walk_expr_exprs_mut(body, f),
        Return(opt) => {
            if let Option::Some(x) = opt.as_deref_mut() {
                walk_expr_exprs_mut(x, f);
            }
        }
        TryBlock {
            resources,
            body,
            catch_body,
            finally_body,
            ..
        } => {
            for (_, x) in resources {
                walk_expr_exprs_mut(x, f);
            }
            for s in body {
                walk_stmt_exprs_mut(s, f);
            }
            for s in catch_body {
                walk_stmt_exprs_mut(s, f);
            }
            if let Option::Some(b) = finally_body.as_mut() {
                for s in b.iter_mut() {
                    walk_stmt_exprs_mut(s, f);
                }
            }
        }
        SliceExpr { array, start, end } => {
            walk_expr_exprs_mut(array, f);
            walk_expr_exprs_mut(start, f);
            walk_expr_exprs_mut(end, f);
        }
        MapLiteral { entries } => {
            for (k, v) in entries {
                walk_expr_exprs_mut(k, f);
                walk_expr_exprs_mut(v, f);
            }
        }
        Spawn { body } => {
            for s in body {
                walk_stmt_exprs_mut(s, f);
            }
        }
        Synchronized { lock, body } => {
            walk_expr_exprs_mut(lock, f);
            for s in body {
                walk_stmt_exprs_mut(s, f);
            }
        }
        TrailingClosure {
            callee,
            args,
            closure,
        } => {
            walk_expr_exprs_mut(callee, f);
            for a in args {
                walk_expr_exprs_mut(a, f);
            }
            walk_expr_exprs_mut(closure, f);
        }
        Macro { args, .. } => {
            for a in args {
                walk_expr_exprs_mut(a, f);
            }
        }
        _ => {}
    }
}

/// 从一次调用点取出泛型局部函数的具体类型实参（显式优先，否则按实参静态类型推断）。
fn local_generic_call_tas(def: &Function, call: &Expr) -> Option<Vec<Type>> {
    let Expr::Call {
        type_args,
        args,
        named_args,
        ..
    } = call
    else {
        return None;
    };
    if let Option::Some(tas) = type_args {
        if tas.len() != def.type_params.len() || tas.iter().any(contains_type_param) {
            return None;
        }
        return Some(tas.clone());
    }
    infer_tas_for_params(&def.type_params, &def.params, args, named_args)
}

/// w147a：对单个语句块内**直接声明**的泛型局部函数做单态化，并递归进入各局部
/// 函数体（嵌套局部函数内的泛型声明）。语句块中更深层的控制流块（if/while 内
/// 声明的泛型局部函数）暂不处理——保留旧行为，不引入回归。
fn specialize_local_generics_in_stmts(stmts: &mut Vec<Stmt>, base: &RewriteMap) {
    // 1. 收集本块直接声明的泛型局部函数。
    let defs: Vec<(usize, Function)> = stmts
        .iter()
        .enumerate()
        .filter_map(|(i, s)| match s {
            Stmt::LocalFunc(f) if !f.type_params.is_empty() => Option::Some((i, f.clone())),
            _ => Option::None,
        })
        .collect();
    if defs.is_empty() {
        // 仍要递归局部函数体（其内部可能声明泛型局部函数）。
        for s in stmts.iter_mut() {
            if let Stmt::LocalFunc(f) = s {
                specialize_local_generics_in_stmts(&mut f.body, base);
            }
        }
        return;
    }

    // 2. 扫描整个块（含嵌套/LocalFunc 体）的调用点，按 (def, tas) 收集实例。
    let mut call_snapshot: Vec<Expr> = Vec::new();
    {
        let mut snapshot = stmts.clone();
        walk_all_exprs_mut(&mut snapshot, &mut |e| {
            if matches!(e, Expr::Call { .. }) {
                call_snapshot.push(e.clone());
            }
        });
    }
    let mut insts: Vec<Vec<Vec<Type>>> = vec![Vec::new(); defs.len()];
    for (di, (_, def)) in defs.iter().enumerate() {
        let mut set: HashSet<Vec<Type>> = HashSet::new();
        for call in &call_snapshot {
            if let Expr::Call { name, .. } = call {
                if name == &def.name {
                    if let Option::Some(tas) = local_generic_call_tas(def, call) {
                        set.insert(tas);
                    }
                }
            }
        }
        let mut v: Vec<Vec<Type>> = set.into_iter().collect();
        v.sort_by_cached_key(|tas| mangle_name(&def.name, tas));
        insts[di] = v;
    }
    if insts.iter().all(|v| v.is_empty()) {
        for s in stmts.iter_mut() {
            if let Stmt::LocalFunc(f) = s {
                specialize_local_generics_in_stmts(&mut f.body, base);
            }
        }
        return;
    }

    // 3. 计算特化名（避免与块内已有局部函数重名）。
    let existing: HashSet<String> = stmts
        .iter()
        .filter_map(|s| match s {
            Stmt::LocalFunc(f) => Option::Some(f.name.clone()),
            _ => Option::None,
        })
        .collect();
    let mut used_names: HashSet<String> = existing.clone();
    let mut mangled: Vec<Vec<String>> = vec![Vec::new(); defs.len()];
    for (di, (_, def)) in defs.iter().enumerate() {
        for tas in &insts[di] {
            let mut name = mangle_name(&def.name, tas);
            while used_names.contains(&name) {
                name.push_str("$b147a");
            }
            used_names.insert(name.clone());
            mangled[di].push(name);
        }
    }

    // 4. 构造本块的局部改写表：显式类型实参走 func_rewrites，隐式实参靠
    //    generic_fn_defs + func_rewrites 推断（与顶层泛型函数一致）。
    let mut local_rw = RewriteMap {
        func_rewrites: base.func_rewrites.clone(),
        struct_rewrites: base.struct_rewrites.clone(),
        struct_pattern_rewrites: base.struct_pattern_rewrites.clone(),
        method_renames: base.method_renames.clone(),
        bare_static_renames: base.bare_static_renames.clone(),
        iface_prefix_names: base.iface_prefix_names.clone(),
        generic_fn_defs: base.generic_fn_defs.clone(),
    };
    for (di, (_, def)) in defs.iter().enumerate() {
        local_rw
            .generic_fn_defs
            .entry(def.name.clone())
            .or_default()
            .push(GenericFnDef {
                name: def.name.clone(),
                type_params: def.type_params.clone(),
                params: def.params.clone(),
                ret: def.return_type.clone(),
            });
        for (i, tas) in insts[di].iter().enumerate() {
            local_rw
                .func_rewrites
                .insert((def.name.clone(), tas.clone()), mangled[di][i].clone());
        }
    }

    // 5. 生成特化局部函数（类型/返回/体代入，自递归调用改名为特化名）。
    let mut specs: Vec<Vec<Function>> = vec![Vec::new(); defs.len()];
    for (di, (_, def)) in defs.iter().enumerate() {
        for (i, tas) in insts[di].iter().enumerate() {
            let subst: HashMap<String, Type> = def
                .type_params
                .iter()
                .cloned()
                .zip(tas.iter().cloned())
                .collect();
            let new_name = mangled[di][i].clone();
            let orig_name = def.name.clone();
            let mut sf = def.clone();
            sf.name = new_name.clone();
            sf.type_params.clear();
            sf.constraints.clear();
            for p in &mut sf.params {
                p.ty = substitute_type(&p.ty, &subst);
                p.default = p
                    .default
                    .take()
                    .map(|d| substitute_expr(d, &subst, &local_rw));
            }
            sf.return_type = def.return_type.as_ref().map(|t| substitute_type(t, &subst));
            sf.body = def
                .body
                .iter()
                .cloned()
                .map(|s| substitute_stmt(s, &subst, &local_rw))
                .collect();
            // 自递归：特化体内对原名的调用（无类型实参或与本次实例一致）改名为
            // 特化名，避免递归落回泛型模板（Int64 截断 / String 类型退化）。
            walk_all_exprs_mut(&mut sf.body, &mut |e| {
                if let Expr::Call {
                    name, type_args, ..
                } = e
                {
                    if name == &orig_name {
                        let same = match type_args {
                            Option::None => true,
                            Option::Some(tas2) => tas2.is_empty() || !tas2.iter().any(contains_type_param),
                        };
                        if same {
                            *name = new_name.clone();
                            *type_args = None;
                        }
                    }
                }
            });
            specs[di].push(sf);
        }
    }

    // 6. 改写整块调用点（substitute_stmt 传递式覆盖嵌套块 / λ / 局部函数体）。
    let taken = std::mem::take(stmts);
    let empty_subst: HashMap<String, Type> = HashMap::new();
    *stmts = taken
        .into_iter()
        .map(|s| substitute_stmt(s, &empty_subst, &local_rw))
        .collect();

    // 7. 在每个泛型声明原位置之后插入特化声明（保持捕获可见性顺序）。
    let mut out: Vec<Stmt> = Vec::with_capacity(stmts.len() + specs.iter().map(|v| v.len()).sum::<usize>());
    let old = std::mem::take(stmts);
    for (i, s) in old.into_iter().enumerate() {
        out.push(s);
        if let Option::Some((di, _)) = defs.iter().enumerate().find(|(_, (idx, _))| *idx == i) {
            for sf in &specs[di] {
                out.push(Stmt::LocalFunc(sf.clone()));
            }
        }
    }
    *stmts = out;

    // 8. 递归各局部函数体（含新插入的特化体，其中嵌套的泛型局部函数也处理）。
    for s in stmts.iter_mut() {
        if let Stmt::LocalFunc(f) = s {
            specialize_local_generics_in_stmts(&mut f.body, base);
        }
    }
}

/// 对程序执行单态化
/// w154c：隐式泛型类/结构构造调用预改写（详见 monomorphize_program 内注释）。
/// 按语句序维护 locals；对 `Name(args)` / `ConstructorCall{Name(args)}` 且
/// Name 是泛型类/结构、无显式 type_args 的调用，按 @ctor 形参 + locals +
/// supertype_args 推断类型实参，命中则插入显式 type_args。
fn prepass_implicit_ctor_calls(program: &mut Program) {
    let generic_gc: HashMap<String, usize> = program
        .classes
        .iter()
        .filter(|c| !c.type_params.is_empty())
        .map(|c| (c.name.clone(), c.type_params.len()))
        .collect();
    let generic_gs: HashMap<String, usize> = program
        .structs
        .iter()
        .filter(|st| !st.type_params.is_empty())
        .map(|st| (st.name.clone(), st.type_params.len()))
        .collect();
    // 值携带本类 type_params，供 adapt_supertype 链式上溯时按形参名代换。
    let supers: HashMap<String, (Vec<String>, Vec<(String, Vec<Type>)>)> = program
        .classes
        .iter()
        .map(|c| {
            (
                c.name.clone(),
                (c.type_params.clone(), c.supertype_args.clone()),
            )
        })
        .collect();
    // 泛型类/结构的构造形参表（主 init + inits 各 arity 候选）。
    let ctor_params: HashMap<String, Vec<Vec<crate::ast::Param>>> = {
        let mut m: HashMap<String, Vec<Vec<crate::ast::Param>>> = HashMap::new();
        for c in program.classes.iter() {
            if c.type_params.is_empty() {
                continue;
            }
            let mut cands: Vec<Vec<crate::ast::Param>> = Vec::new();
            if let Some(i) = &c.init {
                cands.push(i.params.clone());
            }
            for i in &c.inits {
                cands.push(i.params.clone());
            }
            m.insert(c.name.clone(), cands);
        }
        for st in program.structs.iter() {
            if st.type_params.is_empty() {
                continue;
            }
            let mut cands: Vec<Vec<crate::ast::Param>> = Vec::new();
            for i in &st.inits {
                cands.push(i.params.clone());
            }
            m.insert(st.name.clone(), cands);
        }
        m
    };
    let tps_map: HashMap<String, usize> = generic_gc
        .iter()
        .chain(generic_gs.iter())
        .map(|(n, c)| (n.clone(), *c))
        .collect();
    // name -> type_params clone（快照避免借用冲突）。
    let tps_names: HashMap<String, Vec<String>> = {
        let mut m: HashMap<String, Vec<String>> = HashMap::new();
        for c in program.classes.iter() {
            if !c.type_params.is_empty() {
                m.insert(c.name.clone(), c.type_params.clone());
            }
        }
        for st in program.structs.iter() {
            if !st.type_params.is_empty() {
                m.insert(st.name.clone(), st.type_params.clone());
            }
        }
        m
    };

    fn rewrite_expr_implicit_ctor(
        e: &mut Expr,
        locals: &HashMap<String, Type>,
        gc: &HashMap<String, usize>,
        gs: &HashMap<String, usize>,
        ctor_params: &HashMap<String, Vec<Vec<crate::ast::Param>>>,
        tps_names: &HashMap<String, Vec<String>>,
        supers: &HashMap<String, (Vec<String>, Vec<(String, Vec<Type>)>)>,
    ) {
        let (name, tas_slot, args, named_args) = match e {
            Expr::ConstructorCall { name, type_args, args, named_args }
                if type_args.is_none() => (name, type_args, args, named_args),
            Expr::Call { name, type_args, args, named_args }
                if type_args.is_none() => (name, type_args, args, named_args),
            _ => return,
        };
        let is_generic = gc.contains_key(name) || gs.contains_key(name);
        if !is_generic {
            return;
        }
        let Some(tps) = tps_names.get(name) else { return };
        if tps.is_empty() {
            return;
        }
        let Some(cands) = ctor_params.get(name) else { return };
        let Some(params) = cands
            .iter()
            .find(|ps| ps.len() == args.len() + named_args.len())
        else {
            return;
        };
        if let Some(tas) = crate::monomorph::infer_tas_for_params_ctx(
            tps, params, args, named_args, locals, supers,
        ) {
            *tas_slot = Some(tas);
        }
    }

    fn prepass_stmts(
        stmts: &mut [Stmt],
        locals: &mut HashMap<String, Type>,
        gc: &HashMap<String, usize>,
        gs: &HashMap<String, usize>,
        ctor_params: &HashMap<String, Vec<Vec<crate::ast::Param>>>,
        tps_names: &HashMap<String, Vec<String>>,
        supers: &HashMap<String, (Vec<String>, Vec<(String, Vec<Type>)>)>,
    ) {
        for stmt in stmts {
            match stmt {
                Stmt::Let { pattern, ty, value, .. } | Stmt::Var { pattern, ty, value, .. } => {
                    // 先改写 init 内的嵌套构造调用，再推断本 let 的类型。
                    prepass_expr_deep(value, locals, gc, gs, ctor_params, tps_names, supers);
                    let bind_name = match pattern {
                        crate::ast::Pattern::Binding(n) => Some(n.clone()),
                        _ => None,
                    };
                    let lty = ty.clone().or_else(|| match value {
                        Expr::ConstructorCall { name, type_args: Some(tas), .. }
                        | Expr::Call { name, type_args: Some(tas), .. }
                        | Expr::StructInit { name, type_args: Some(tas), .. } => {
                            let n = gc.get(name).or_else(|| gs.get(name))?;
                            if *n == tas.len() {
                                Some(Type::Struct(name.clone(), tas.clone()))
                            } else {
                                None
                            }
                        }
                        _ => None,
                    });
                    if let (Some(bind), Some(t)) = (bind_name, lty) {
                        if !contains_type_param(&t) {
                            locals.insert(bind, t);
                        }
                    }
                }
                other => {
                    // 其余语句：改写其表达体内的构造调用并递归子块（顺序作用域）。
                    prepass_expr_deep_stmt(other, locals, gc, gs, ctor_params, tps_names, supers);
                }
            }
        }
    }

    fn prepass_expr_deep(
        e: &mut Expr,
        locals: &mut HashMap<String, Type>,
        gc: &HashMap<String, usize>,
        gs: &HashMap<String, usize>,
        ctor_params: &HashMap<String, Vec<Vec<crate::ast::Param>>>,
        tps_names: &HashMap<String, Vec<String>>,
        supers: &HashMap<String, (Vec<String>, Vec<(String, Vec<Type>)>)>,
    ) {
        // 先深后浅：子表达式改写完（可能产生新的显式 tas 供 locals 推断），
        // 再检查本节点。
        match e {
            Expr::Block(stmts, trailing) => {
                let mut inner = locals.clone();
                prepass_stmts(stmts, &mut inner, gc, gs, ctor_params, tps_names, supers);
                if let Some(t) = trailing {
                    prepass_expr_deep(t, &mut inner, gc, gs, ctor_params, tps_names, supers);
                }
            }
            Expr::If { cond, then_branch, else_branch, .. } => {
                prepass_expr_deep(cond, locals, gc, gs, ctor_params, tps_names, supers);
                prepass_expr_deep(then_branch, locals, gc, gs, ctor_params, tps_names, supers);
                if let Some(b) = else_branch {
                    let mut inner2 = locals.clone();
                    prepass_expr_deep(b, &mut inner2, gc, gs, ctor_params, tps_names, supers);
                }
            }
            Expr::Lambda { body, .. } => {
                prepass_expr_deep(body, locals, gc, gs, ctor_params, tps_names, supers);
            }
            // w154c：链式调用的 ctor 在 MethodCall 的 object 里
            // （`DijkstraShortestPath(g, Inf).getPath(...)`），必须下降。
            Expr::MethodCall { object, args, named_args, .. } => {
                prepass_expr_deep(object, locals, gc, gs, ctor_params, tps_names, supers);
                for a in args.iter_mut() {
                    prepass_expr_deep(a, locals, gc, gs, ctor_params, tps_names, supers);
                }
                for (_, a) in named_args.iter_mut() {
                    prepass_expr_deep(a, locals, gc, gs, ctor_params, tps_names, supers);
                }
            }
            Expr::Call { args, named_args, .. } => {
                for a in args.iter_mut() {
                    prepass_expr_deep(a, locals, gc, gs, ctor_params, tps_names, supers);
                }
                for (_, a) in named_args.iter_mut() {
                    prepass_expr_deep(a, locals, gc, gs, ctor_params, tps_names, supers);
                }
            }
            Expr::ConstructorCall { args, named_args, .. } => {
                for a in args.iter_mut() {
                    prepass_expr_deep(a, locals, gc, gs, ctor_params, tps_names, supers);
                }
                for (_, a) in named_args.iter_mut() {
                    prepass_expr_deep(a, locals, gc, gs, ctor_params, tps_names, supers);
                }
            }
            Expr::Binary { left, right, .. } => {
                prepass_expr_deep(left, locals, gc, gs, ctor_params, tps_names, supers);
                prepass_expr_deep(right, locals, gc, gs, ctor_params, tps_names, supers);
            }
            Expr::Unary { expr, .. } => {
                prepass_expr_deep(expr, locals, gc, gs, ctor_params, tps_names, supers);
            }
            Expr::Invoke { callee, args, named_args, .. } => {
                prepass_expr_deep(callee, locals, gc, gs, ctor_params, tps_names, supers);
                for a in args.iter_mut() {
                    prepass_expr_deep(a, locals, gc, gs, ctor_params, tps_names, supers);
                }
                for (_, a) in named_args.iter_mut() {
                    prepass_expr_deep(a, locals, gc, gs, ctor_params, tps_names, supers);
                }
            }
            Expr::Some(inner) => {
                prepass_expr_deep(inner, locals, gc, gs, ctor_params, tps_names, supers);
            }
            Expr::Tuple(elems) => {
                for x in elems.iter_mut() {
                    prepass_expr_deep(x, locals, gc, gs, ctor_params, tps_names, supers);
                }
            }
            Expr::Array(elems) => {
                for x in elems.iter_mut() {
                    prepass_expr_deep(x, locals, gc, gs, ctor_params, tps_names, supers);
                }
            }
            Expr::Field { object, .. } => {
                prepass_expr_deep(object, locals, gc, gs, ctor_params, tps_names, supers);
            }
            _ => {}
        }
        rewrite_expr_implicit_ctor(e, locals, gc, gs, ctor_params, tps_names, supers);
    }

    fn prepass_expr_deep_stmt(
        stmt: &mut Stmt,
        locals: &mut HashMap<String, Type>,
        gc: &HashMap<String, usize>,
        gs: &HashMap<String, usize>,
        ctor_params: &HashMap<String, Vec<Vec<crate::ast::Param>>>,
        tps_names: &HashMap<String, Vec<String>>,
        supers: &HashMap<String, (Vec<String>, Vec<(String, Vec<Type>)>)>,
    ) {
        use crate::ast::Stmt::*;
        match stmt {
            Expr(e) | Return(Some(e)) => {
                prepass_expr_deep(e, locals, gc, gs, ctor_params, tps_names, supers)
            }
            Assign { value, .. } => {
                prepass_expr_deep(value, locals, gc, gs, ctor_params, tps_names, supers)
            }
            While { cond, body, .. } => {
                prepass_expr_deep(cond, locals, gc, gs, ctor_params, tps_names, supers);
                prepass_stmts(body, locals, gc, gs, ctor_params, tps_names, supers);
            }
            WhileLet { expr, body, .. } => {
                prepass_expr_deep(expr, locals, gc, gs, ctor_params, tps_names, supers);
                prepass_stmts(body, locals, gc, gs, ctor_params, tps_names, supers);
            }
            For { iterable, body, .. } => {
                prepass_expr_deep(iterable, locals, gc, gs, ctor_params, tps_names, supers);
                prepass_stmts(body, locals, gc, gs, ctor_params, tps_names, supers);
            }
            Loop { body } => {
                prepass_stmts(body, locals, gc, gs, ctor_params, tps_names, supers);
            }
            DoWhile { body, cond, .. } => {
                prepass_stmts(body, locals, gc, gs, ctor_params, tps_names, supers);
                prepass_expr_deep(cond, locals, gc, gs, ctor_params, tps_names, supers);
            }
            UnsafeBlock { body } => {
                prepass_stmts(body, locals, gc, gs, ctor_params, tps_names, supers);
            }
            Assert { left, right, .. } => {
                prepass_expr_deep(left, locals, gc, gs, ctor_params, tps_names, supers);
                prepass_expr_deep(right, locals, gc, gs, ctor_params, tps_names, supers);
            }
            Expect { left, right, .. } => {
                prepass_expr_deep(left, locals, gc, gs, ctor_params, tps_names, supers);
                prepass_expr_deep(right, locals, gc, gs, ctor_params, tps_names, supers);
            }
            LocalFunc(f) => {
                let mut inner = locals.clone();
                for p in &f.params {
                    if !contains_type_param(&p.ty) {
                        inner.insert(p.name.clone(), p.ty.clone());
                    }
                }
                prepass_stmts(&mut f.body, &mut inner, gc, gs, ctor_params, tps_names, supers);
            }
            _ => {}
        }
    }

    {
        let tps_of = |name: &str| -> Option<&Vec<String>> {
            program
                .classes
                .iter()
                .find(|c| c.name == name)
                .map(|c| &c.type_params)
                .or_else(|| {
                    program
                        .structs
                        .iter()
                        .find(|st| st.name == name)
                        .map(|st| &st.type_params)
                })
        };
        for f in program.functions.iter_mut() {
            let mut locals: HashMap<String, Type> = HashMap::new();
            for p in &f.params {
                if !contains_type_param(&p.ty) {
                    locals.insert(p.name.clone(), p.ty.clone());
                }
            }
            prepass_stmts(
                &mut f.body,
                &mut locals,
                &generic_gc,
                &generic_gs,
                &ctor_params,
                &tps_names,
                &supers,
            );
        }
        for c in program.classes.iter_mut() {
            let mut cls_locals: HashMap<String, Type> = HashMap::new();
            for field in &c.fields {
                if let Some(d) = &field.default {

                }
                if !contains_type_param(&field.ty) {
                    cls_locals.insert(field.name.clone(), field.ty.clone());
                }
            }
            let run_init = |i: &mut crate::ast::InitDef,
                            locals: &mut HashMap<String, Type>| {
                let mut inner = locals.clone();
                for p in &i.params {
                    if !contains_type_param(&p.ty) {
                        inner.insert(p.name.clone(), p.ty.clone());
                    }
                }
                prepass_stmts(
                    &mut i.body,
                    &mut inner,
                    &generic_gc,
                    &generic_gs,
                    &ctor_params,
                    &tps_names,
                    &supers,
                );
            };
            if let Some(i) = &mut c.init {
                run_init(i, &mut cls_locals);
            }
            for i in &mut c.inits {
                run_init(i, &mut cls_locals);
            }
            if let Some(s) = &mut c.static_init {
                let mut inner = cls_locals.clone();
                prepass_stmts(
                    s,
                    &mut inner,
                    &generic_gc,
                    &generic_gs,
                    &ctor_params,
                    &tps_names,
                    &supers,
                );
            }
        }
    }
}

/// w155b：从「collect_instantiations 结束后才由 expand_insts_from_method_insts /
/// expand_iface_owner_func_insts 补入」的泛型类实例体收集显式泛型函数调用实例。
///
/// collect_instantiations 内部的 class_insts 扫描只覆盖那一阶段已发现的实例；
/// 例如 cjgrapht 的 `WeightedIntrusiveEdgesSpecifics<V,E>` 实例是经
/// AbstractBaseGraph 特化方法体（工厂方法内的 lambda）才引入的，late 轮次
/// 只补 class_insts，不补 func_insts → 其方法体里的
/// `putIfAbsent<E, IntrusiveWeightedEdge<V>>(...)` 永不单态化，调用点落到
/// `<Map<Any,Any>,Any,Any>` 的擦除模板：helper 体内 `map.add/get` 按裸指针
/// 键路径发射，而读取侧（特化类 `edgeMap.keys()/get`，键为用户 Hashable）
/// 走用户哈希路径 → `keys().size=0`、`get` 恒 None。
/// 本函数按 late class_insts 逐个代入类型实参扫描方法/构造体，把显式类型实参
/// 已完全具体化的泛型函数调用补入 func_insts（迭代到不动点，防御伪实例）。
fn expand_func_insts_from_late_class_insts(
    program: &Program,
    class_insts: &HashSet<(String, Vec<Type>)>,
    func_insts: &mut HashSet<(String, Vec<Type>)>,
) {
    use crate::ast::{Expr, Stmt};
    let generic_functions: HashMap<String, usize> = program
        .functions
        .iter()
        .filter(|f| !f.type_params.is_empty() && f.extern_import.is_none())
        .map(|f| (f.name.clone(), f.type_params.len()))
        .collect();
    if generic_functions.is_empty() {
        return;
    }
    let (tps, real) = tp_name_tables(program);
    for _round in 0..8 {
        let before = func_insts.len();
        for (cname, cargs) in class_insts.iter() {
            let Some(def) = program
                .classes
                .iter()
                .find(|c| &c.name == cname && c.type_params.len() == cargs.len())
            else {
                continue;
            };
            let subst: HashMap<String, Type> = def
                .type_params
                .iter()
                .cloned()
                .zip(cargs.iter().cloned())
                .collect();
            let mut scan = |body: &[Stmt]| {
                for stmt in body {
                    stmt.walk(&mut |e: &Expr| {
                        let (name, tas): (&String, &Vec<Type>) = match e {
                            Expr::Call {
                                name,
                                type_args: Some(tas),
                                ..
                            } => (name, tas),
                            Expr::GenericFunctionRef { name, type_args } => (name, type_args),
                            _ => return,
                        };
                        let concrete: Vec<Type> = tas
                            .iter()
                            .map(|t| substitute_type(t, &subst))
                            .collect();
                        if concrete
                            .iter()
                            .any(|t| contains_type_param_loose(t, &tps, &real))
                        {
                            return;
                        }
                        if let Some(&n) = generic_functions.get(name.as_str()) {
                            if n == concrete.len() {
                                func_insts.insert((name.clone(), concrete));
                            }
                        }
                    });
                }
            };
            for m in &def.methods {
                scan(&m.func.body);
            }
            if let Some(i) = &def.init {
                scan(&i.body);
            }
            for i in &def.inits {
                scan(&i.body);
            }
        }
        if func_insts.len() == before {
            break;
        }
    }
}

pub fn monomorphize_program(program: &mut Program) {
    // w154c：隐式泛型类/结构构造调用预改写。实参为局部变量时（`Algo(g)`、
    // `DijkstraShortestPath(graph, radius)`），此前的隐式实例推断只在
    // substitute 期用字面量实参（infer_static_arg_ast_type），Var 实参推断
    // 失败 → 调用点保持模板名：collect 收集不到实例（w76a/字面量限制），
    // substitute 改写不了名字，且模板 ctor 被 w91c 三态构造过滤跳过 → 实例
    // 落零（p1() 常量返回都打空）。此 pass 按函数体序维护 locals 表（let 注解
    // /显式构造 init 推断），对 `Name<无实参>(...)` 且 Name 是泛型类/结构的
    // 调用推断类型实参并**插入显式 type_args**，下游显式路径（collect 显式
    // 分支、struct_rewrites 改名、__Cls$Args_init 解析）全部随之工作。
    prepass_implicit_ctor_calls(program);
    let (mut func_insts, mut struct_insts, mut enum_insts, mut class_insts) =
        collect_instantiations(program);

    // w60c：补全泛型继承链的父类实例化（B<Int64> 触发 A<Int64>），使父类方法得
    // 以按具体类型实参特化，避免子类特化方法体内解析到泛型父方法导致的类型错配。
    expand_class_super_insts(program, &mut class_insts);

    // w72c：方法级泛型（`func map<U>`）的实例化。先收集 `obj.map<T>(...)` 的显式
    // 类型实参，再补全「代入方法类型实参后新出现的」泛型类/结构体/枚举实例（如
    // `GenBox<U>` 在 U=String 时引出 `GenBox<String>`），保证特化方法体内构造的
    // 泛型类有对应单态化版本。
    let mut method_insts = collect_method_insts(program);
    // w121a：泛型接口静态方法/实现类前缀调用的 owner 实例（`I<Int64>.id(7)`、
    // `D<Int64>.id(7)`、实现类 `C.make(4)`）。先在模板体上扫描，再对已单态化
    // 的泛型函数实例体代入后重扫（`func f<T>(x: T) { I.id(x) }`，w121a 项 3）。
    let mut iface_owner_calls: Vec<IfaceStaticOwnerCall> = Vec::new();
    // w154r：泛型类静态方法 owner 实例（`Graphs.getOppositeVertex(...)` 的
    // Graphs$Args）——裸/显式 owner 均可能；登记后进 class_insts/worklist 特化。
    let mut class_owner_insts: Vec<(String, Vec<Type>)> = Vec::new();
    {
        let mut inst_set: HashSet<(String, Vec<Type>)> = method_insts.iter().cloned().collect();
        for f in &program.functions {
            scan_iface_static_owner_calls(
                &f.body, &f.params, program, &mut inst_set, &mut iface_owner_calls,
                &mut class_owner_insts,
            );
        }
        for c in &program.classes {
            for m in &c.methods {
                scan_iface_static_owner_calls(
                    &m.func.body, &m.func.params, program, &mut inst_set, &mut iface_owner_calls,
                    &mut class_owner_insts,
                );
            }
            if let Some(i) = &c.init {
                scan_iface_static_owner_calls(
                    &i.body, &i.params, program, &mut inst_set, &mut iface_owner_calls,
                    &mut class_owner_insts,
                );
            }
            for i in &c.inits {
                scan_iface_static_owner_calls(
                    &i.body, &i.params, program, &mut inst_set, &mut iface_owner_calls,
                    &mut class_owner_insts,
                );
            }
            if let Some(d) = &c.deinit {
                scan_iface_static_owner_calls(d, &[], program, &mut inst_set, &mut iface_owner_calls, &mut class_owner_insts);
            }
            if let Some(s) = &c.static_init {
                scan_iface_static_owner_calls(s, &[], program, &mut inst_set, &mut iface_owner_calls, &mut class_owner_insts);
            }
        }
        for it in &program.interfaces {
            for m in &it.methods {
                if let Some(b) = &m.default_body {
                    scan_iface_static_owner_calls(
                        b, &m.params, program, &mut inst_set, &mut iface_owner_calls,
                        &mut class_owner_insts,
                    );
                }
            }
        }
        for ext in &program.extends {
            for m in &ext.methods {
                scan_iface_static_owner_calls(
                    &m.body, &m.params, program, &mut inst_set, &mut iface_owner_calls,
                    &mut class_owner_insts,
                );
            }
        }
        expand_iface_static_owner_calls_from_func_insts(
            program,
            &func_insts,
            &mut inst_set,
            &mut iface_owner_calls,
            &mut class_owner_insts,
        );
        method_insts = inst_set.into_iter().collect();
        method_insts.sort_by_cached_key(|(n, a)| method_mangled_short(n, a));
    }
    // owner 实例去重（同一调用点多次出现/多实例代入可产生重复）。
    iface_owner_calls.sort_by_cached_key(|c| iface_owner_call_key(c));
    iface_owner_calls.dedup_by(|a, b| iface_owner_call_key(a) == iface_owner_call_key(b));
    // w120b：接口静态泛型方法体内部对其它接口静态泛型方法的调用（类型实参
    // 由外层方法类型参数代入，如 `I.id<T>`）补加入实例集合。
    expand_iface_static_body_insts(program, &mut method_insts);
    // w154j：泛型类实例体中的泛型接口静态方法调用补收集（`AbstractBaseGraph<V,E>`
    // 方法体内的 `UnmodifiableSet<V>.from(...)` 代入 V=String 后驱动
    // `UnmodifiableSet$String.from` 合成，否则调用点连同实参被整体丢弃）。
    {
        let mut mi: HashSet<(String, Vec<Type>)> = method_insts.iter().cloned().collect();
        let mut ctor_insts: Vec<(String, Vec<Type>)> = Vec::new();
        expand_iface_static_owner_calls_from_class_insts(
            program,
            &class_insts,
            &mut mi,
            &mut iface_owner_calls,
            &mut ctor_insts,
            &mut class_owner_insts,
        );
        method_insts = mi.into_iter().collect();
        method_insts.sort_by_cached_key(|(n, a)| method_mangled_short(n, a));
        // w154k：worklist 前可见实例的接口默认体 ctor 先收一轮；worklist 内
        // 对后续发现实例还会再收（见循环内 scan_iface_default_ctor_insts）。
        ctor_insts.sort_by_cached_key(|(n, a)| mangle_name(n, a));
        ctor_insts.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        for k in ctor_insts {
            class_insts.insert(k);
        }
        // w154r：泛型类静态方法 owner 实例（特化后 lowering 裸类静态臂可解析）。
        class_owner_insts.sort_by_cached_key(|(n, a)| mangle_name(n, a));
        class_owner_insts.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        for k in class_owner_insts.iter() {
            class_insts.insert(k.clone());
        }
    }
    iface_owner_calls.sort_by_cached_key(|c| iface_owner_call_key(c));
    iface_owner_calls.dedup_by(|a, b| iface_owner_call_key(a) == iface_owner_call_key(b));
    if !method_insts.is_empty() {
        expand_insts_from_method_insts(
            program,
            &method_insts,
            &mut struct_insts,
            &mut enum_insts,
            &mut class_insts,
        );
    }

    // w122a：owner 实例合成函数的形参/返回/体内出现的具体泛型结构体/枚举/类
    // 实例补入实例集合（否则泛型结构体返回值无单态布局，调用点读垃圾）。
    expand_iface_owner_func_insts(
        program,
        &iface_owner_calls,
        &mut struct_insts,
        &mut enum_insts,
        &mut class_insts,
    );

    // w155b：late 轮次补入的泛型类实例体可能含显式泛型函数调用
    //（`putIfAbsent<E, IE<V>>` 等），collect_instantiations 已结束，此处补收。
    expand_func_insts_from_late_class_insts(program, &class_insts, &mut func_insts);

    // w154c：伪单态化实例防御过滤。collect_instantiations 的 w76a 守卫只覆盖
    // AST 收集路径，且 `contains_type_param` 对解析器记为 `Struct("V",[])` 的
    // 裸形参存在盲区；expand_* / owner 实例链等路径仍会引入伪实例（实测
    // `Graphs$V$E.vertexHasSuccessors`），其方法体接收者类型未解析 → 混宽虚
    // 派发链 / 转换错位 → 非法 wasm。合成前按宽松判定统一过滤。
    {
        let (tps, real) = tp_name_tables(program);
        let bad = |args: &Vec<Type>| {
            args.iter().any(|t| contains_type_param_loose(t, &tps, &real))
        };
        func_insts.retain(|(_, args)| !bad(args));
        struct_insts.retain(|(_, args)| !bad(args));
        enum_insts.retain(|(_, args)| !bad(args));
        class_insts.retain(|(_, args)| !bad(args));
        method_insts.retain(|(_, args)| !bad(args));
        iface_owner_calls.retain(|c| {
            !bad(&c.owner_args)
                && !bad(&c.margs)
                && !c.subst.values().any(|t| contains_type_param_loose(t, &tps, &real))
        });
    }

    // w64c：实例集合的迭代顺序受随机哈希种子影响。所有会生成程序节点
    // （结构体/枚举/类/函数）或影响其发射顺序的遍历都改用按单态化名稳定排序的
    // 视图，保证同一源码两次编译产出逐字节相同的 wasm。
    let mut func_insts_sorted = sorted_insts(&func_insts);
    let struct_insts_sorted = sorted_insts(&struct_insts);
    let enum_insts_sorted = sorted_insts(&enum_insts);
    let class_insts_sorted = sorted_insts(&class_insts);

    // 收集类型实现信息用于约束检查
    let type_impls = collect_type_implementations(program);

    // 约束检查：泛型函数
    for (name, type_args) in &func_insts_sorted {
        if let Some(def) = program
            .functions
            .iter()
            .find(|f| &f.name == name && f.type_params.len() == type_args.len())
        {
            if !def.constraints.is_empty() {
                let violations =
                    check_constraints(&def.constraints, &def.type_params, type_args, &type_impls);
                for v in &violations {
                    eprintln!("⚠ 泛型约束警告 (函数 {}): {}", name, v);
                }
            }
        }
    }

    // 约束检查：泛型结构体
    for (name, type_args) in &struct_insts_sorted {
        if let Some(def) = program
            .structs
            .iter()
            .find(|s| &s.name == name && s.type_params.len() == type_args.len())
        {
            if !def.constraints.is_empty() {
                let violations =
                    check_constraints(&def.constraints, &def.type_params, type_args, &type_impls);
                for v in &violations {
                    eprintln!("⚠ 泛型约束警告 (结构体 {}): {}", name, v);
                }
            }
        }
    }

    // 约束检查：泛型枚举
    for (name, type_args) in &enum_insts_sorted {
        if let Some(def) = program
            .enums
            .iter()
            .find(|e| &e.name == name && e.type_params.len() == type_args.len())
        {
            if !def.constraints.is_empty() {
                let violations =
                    check_constraints(&def.constraints, &def.type_params, type_args, &type_impls);
                for v in &violations {
                    eprintln!("⚠ 泛型约束警告 (枚举 {}): {}", name, v);
                }
            }
        }
    }

    // 约束检查：泛型类
    for (name, type_args) in &class_insts_sorted {
        if let Some(def) = program
            .classes
            .iter()
            .find(|c| &c.name == name && c.type_params.len() == type_args.len())
        {
            if !def.constraints.is_empty() {
                let violations =
                    check_constraints(&def.constraints, &def.type_params, type_args, &type_impls);
                for v in &violations {
                    eprintln!("⚠ 泛型约束警告 (类 {}): {}", name, v);
                }
            }
        }
    }

    let mut func_rewrites: HashMap<(String, Vec<Type>), String> = HashMap::new();
    let mut struct_rewrites: HashMap<(String, Vec<Type>), String> = HashMap::new();
    let mut struct_pattern_rewrites: HashMap<String, String> = HashMap::new();

    for (name, type_args) in &struct_insts_sorted {
        let mangled = mangle_name(name, type_args);
        struct_rewrites.insert((name.clone(), type_args.clone()), mangled.clone());
        struct_pattern_rewrites.insert(mangled.clone(), mangled.clone());
    }

    // 泛型枚举也加入 struct_rewrites（枚举实例化名也需要重写）
    for (name, type_args) in &enum_insts_sorted {
        let mangled = mangle_name(name, type_args);
        struct_rewrites.insert((name.clone(), type_args.clone()), mangled.clone());
        struct_pattern_rewrites.insert(mangled.clone(), mangled.clone());
    }

    // 泛型类也加入 struct_rewrites
    for (name, type_args) in &class_insts_sorted {
        let mangled = mangle_name(name, type_args);
        struct_rewrites.insert((name.clone(), type_args.clone()), mangled.clone());
        struct_pattern_rewrites.insert(mangled.clone(), mangled.clone());
    }

    for (name, type_args) in &func_insts_sorted {
        let mangled = mangle_name(name, type_args);
        func_rewrites.insert((name.clone(), type_args.clone()), mangled);
    }

    // w72c：方法级泛型调用点改名表 (短名, 类型实参) -> 修饰短名（如 map$Int64）。
    let mut method_renames: HashMap<(String, Vec<Type>), String> = HashMap::new();
    for (mname, margs) in &method_insts {
        method_renames.insert((mname.clone(), margs.clone()), method_mangled_short(mname, margs));
    }

    // w120b：接口静态泛型方法的**裸调用**改名表（`interface I { static func
    // twice<T> { return id<T>(...) } }` 体内的 `id<T>`）。仅登记确实是接口静态
    // 泛型方法短名的条目，避免 `Expr::Call` 被普通方法实例化误改名。
    let mut bare_static_renames: HashMap<(String, Vec<Type>), String> = HashMap::new();
    for (mname, margs) in &method_insts {
        let is_iface_static = program.interfaces.iter().any(|it| {
            it.methods.iter().any(|m| {
                m.is_static
                    && !m.type_params.is_empty()
                    && m.name == *mname
                    && m.type_params.len() == margs.len()
            })
        });
        if is_iface_static {
            bare_static_renames.insert(
                (mname.clone(), margs.clone()),
                method_mangled_short(mname, margs),
            );
        }
    }

    // w121a：泛型接口名集合——`I<Int64>.id(...)` 的调用点重写需保留 owner 的
    // 类型实参（见 `substitute_expr` 的 Call 分支），否则 lowering 无法解析
    // 泛型接口静态方法实例。
    let iface_prefix_names: HashSet<String> = program
        .interfaces
        .iter()
        .filter(|i| !i.type_params.is_empty())
        .map(|i| i.name.clone())
        .collect();

    // w138c：泛型函数定义表——改写期对无显式类型实参的泛型调用按字面量实参
    // 推断类型实参并改名为单态化名（`apply("ab", λ)` → `apply$String`）。
    let mut generic_fn_defs: HashMap<String, Vec<GenericFnDef>> = HashMap::new();
    for f in &program.functions {
        if f.type_params.is_empty() || f.extern_import.is_some() {
            continue;
        }
        generic_fn_defs.entry(f.name.clone()).or_default().push(GenericFnDef {
            name: f.name.clone(),
            type_params: f.type_params.clone(),
            params: f.params.clone(),
            ret: f.return_type.clone(),
        });
    }
    // w138c：泛型类构造函数定义（`@ctor:Name` 键），供隐式构造调用的类型实参
    // 推断（`Box("hi")` → `Box$String`）。
    for c in &program.classes {
        if c.type_params.is_empty() {
            continue;
        }
        let mut defs: Vec<GenericFnDef> = Vec::new();
        if let Some(i) = &c.init {
            defs.push(GenericFnDef {
                name: c.name.clone(),
                type_params: c.type_params.clone(),
                params: i.params.clone(),
                ret: None,
            });
        }
        for i in &c.inits {
            defs.push(GenericFnDef {
                name: c.name.clone(),
                type_params: c.type_params.clone(),
                params: i.params.clone(),
                ret: None,
            });
        }
        if !defs.is_empty() {
            generic_fn_defs.insert(format!("@ctor:{}", c.name), defs);
        }
    }
    // w153c：泛型**结构体**构造函数定义同样登记 `@ctor:Name`。此前只遍历
    // `program.classes`，泛型结构体（`struct Box<T> { Box(let v: T) {} }`）的
    // 隐式构造 `Box("s")` 无法推断类型实参：调用落到泛型模板，绑定变量静态类型
    // 退化为 `Struct("Box", [])`，`b.get()` 的 T 无法代入 → String/Float 载荷
    // 按 Int64 打印（128/截断浮点）。结构体主构造函数在 `inits` 首项已展开，
    // 简单构造函数也可能单独列在 `primary_ctor_params`，两者都登记（同 arity
    // 去重由 `find(|d| d.params.len() == args.len())` 天然处理）。
    for sd in &program.structs {
        if sd.type_params.is_empty() {
            continue;
        }
        let mut defs: Vec<GenericFnDef> = Vec::new();
        if sd.has_primary_ctor && !sd.primary_ctor_params.is_empty() {
            defs.push(GenericFnDef {
                name: sd.name.clone(),
                type_params: sd.type_params.clone(),
                params: sd.primary_ctor_params.clone(),
                ret: None,
            });
        }
        for i in &sd.inits {
            defs.push(GenericFnDef {
                name: sd.name.clone(),
                type_params: sd.type_params.clone(),
                params: i.params.clone(),
                ret: None,
            });
        }
        if !defs.is_empty() {
            generic_fn_defs.insert(format!("@ctor:{}", sd.name), defs);
        }
    }

    // w154m-v2：可变——worklist 循环内新发现的接口静态泛型方法实例需要即时
    // 补进 method_renames，否则循环内特化的类体（DEC$S$E 的
    // `UnmodifiableSet<E>.from(...)`）调用点不会被改名 → lowering 整体丢弃
    // → getUnmodifiableOutgoingEdges 返回 None → getOrThrow 抛 NoneValue。
    let mut rewrites = RewriteMap {
        func_rewrites,
        struct_rewrites: struct_rewrites.clone(),
        struct_pattern_rewrites,
        method_renames,
        bare_static_renames,
        iface_prefix_names,
        generic_fn_defs,
    };
    // w154m-v2：worklist 循环内发现的 owner 调用记录，循环结束后统一合成
    // owner 函数（6672 块在循环前已跑过）。delta_renames 记录循环内新增的
    // method_renames 条目，循环后仅以该增量重写已特化类体（全量 rewrites
    // 二次应用会把其它已特化内容改坏——实测字符串字面量指针被改写陷阱）。
    let mut deferred_owner_calls: Vec<IfaceStaticOwnerCall> = Vec::new();
    let mut delta_renames: Vec<((String, Vec<Type>), String)> = Vec::new();

    // w121a：泛型接口静态方法/实现类前缀的实例合成。按调用点 owner 命名
    // （`I$Int64.id`、`D$Int64.id$String`、实现类 `C.make`），形参/返回/体按
    // owner 链替换表 + 方法级实参代入。调用点由 CHIR lowering 按
    // `Owner$Args.method` / 单态实例唯一匹配解析。
    {
        let mut owner_funcs: Vec<Function> = Vec::new();
        for call in &iface_owner_calls {
            let Some(it) = program.interfaces.iter().find(|i| i.name == call.iface) else {
                continue;
            };
            let Some(m) = it.methods.iter().find(|m| {
                m.is_static
                    && m.name == call.method
                    && m.type_params.len() == call.margs.len()
                    && m.default_body.is_some()
            }) else {
                continue;
            };
            let base = if call.owner_args.is_empty() {
                call.owner.clone()
            } else {
                mangle_name(&call.owner, &call.owner_args)
            };
            let suffix = if m.type_params.is_empty() {
                m.name.clone()
            } else {
                method_mangled_short(&m.name, &call.margs)
            };
            let fname = format!("{}.{}", base, suffix);
            if program.functions.iter().any(|f| f.name == fname)
                || owner_funcs.iter().any(|f| f.name == fname)
            {
                continue;
            }
            let mut subst = call.subst.clone();
            for (tp, ta) in m.type_params.iter().zip(call.margs.iter()) {
                subst.insert(tp.clone(), ta.clone());
            }
            let params: Vec<Param> = m
                .params
                .iter()
                .map(|p| Param {
                    name: p.name.clone(),
                    ty: substitute_type(&p.ty, &subst),
                    default: p
                        .default
                        .as_ref()
                        .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                    variadic: p.variadic,
                    is_named: p.is_named,
                    is_inout: p.is_inout,
                })
                .collect();
            let return_type = m.return_type.as_ref().map(|t| substitute_type(t, &subst));
            let body: Vec<Stmt> = m
                .default_body
                .as_ref()
                .unwrap()
                .iter()
                .cloned()
                .map(|s| substitute_stmt(s, &subst, &rewrites))
                .collect();
            owner_funcs.push(Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: m.is_const,
                visibility: crate::ast::Visibility::Public,
                name: fname,
                type_params: vec![],
                constraints: vec![],
                params,
                return_type,
                throws: None,
                body,
                extern_import: None,
            });
        }
        program.functions.extend(owner_funcs);
    }

    let mut new_structs = Vec::new();
    for (name, type_args) in &struct_insts_sorted {
        let def = program
            .structs
            .iter()
            .find(|s| &s.name == name && s.type_params.len() == type_args.len())
            .expect("泛型结构体定义未找到");
        let subst: HashMap<_, _> = def
            .type_params
            .iter()
            .cloned()
            .zip(type_args.iter().cloned())
            .collect();
        let mangled_name = mangle_name(name, type_args);
        let fields: Vec<FieldDef> = def
            .fields
            .iter()
            .map(|f| FieldDef { is_const: f.is_const,
                is_static: f.is_static,
                visibility: f.visibility.clone(),
                name: f.name.clone(),
                ty: substitute_type(&f.ty, &subst),
                default: f
                    .default
                    .as_ref()
                    .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                is_mut: f.is_mut,
                decl_kw: true,
            })
            .collect();
        new_structs.push(StructDef {
            decl_order: 0,
            visibility: def.visibility.clone(),
            name: mangled_name.clone(),
            type_params: vec![],
            // w74d：保留结构体级 `<: I<...>>` 约束并按实例化替换泛型实参，
            // 供接口虚派发按静态类型实参过滤候选（此前特化实例 constraints 为空，
            // 无法判定其实现的接口实参）。
            constraints: def
                .constraints
                .iter()
                .map(|c| {
                    if &c.param == name {
                        crate::ast::TypeConstraint {
                            param: mangled_name.clone(),
                            bounds: c.bounds.clone(),
                            bound_args: c
                                .bound_args
                                .iter()
                                .map(|args| {
                                    args.iter()
                                        .map(|t| substitute_type(t, &subst))
                                        .collect()
                                })
                                .collect(),
                        }
                    } else {
                        c.clone()
                    }
                })
                .collect(),
            fields,
            // w76b（D2）：init 形参/默认值/体同样代入类型实参。此前原样克隆，
            // 使 `Holder$Bool` 的 init 形参仍为 `T`，构造点无法取得 λ 字段的
            // 具体函数类型（`(Bool)->Bool`），λ 合成签名退回 Int64 → trap。
            inits: def
                .inits
                .iter()
                .map(|i| InitDef {
                    is_const: i.is_const,
                    visibility: i.visibility.clone(),
                    params: i
                        .params
                        .iter()
                        .map(|p| Param {
                            name: p.name.clone(),
                            ty: substitute_type(&p.ty, &subst),
                            default: p.default.as_ref().map(|d| {
                                substitute_expr(d.clone(), &subst, &rewrites)
                            }),
                            variadic: p.variadic,
                            is_named: p.is_named,
                            is_inout: p.is_inout,
                        })
                        .collect(),
                    body: i
                        .body
                        .iter()
                        .cloned()
                        .map(|s| substitute_stmt(s, &subst, &rewrites))
                        .collect(),
                    member_param_flags: i.member_param_flags.clone(),
                    member_param_vis: i.member_param_vis.clone(),
                    member_param_mut: i.member_param_mut.clone(),
                })
                .collect(),
            primary_ctor_params: def
                .primary_ctor_params
                .iter()
                .map(|p| Param {
                    name: p.name.clone(),
                    ty: substitute_type(&p.ty, &subst),
                    default: p
                        .default
                        .as_ref()
                        .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                    variadic: p.variadic,
                    is_named: p.is_named,
                    is_inout: p.is_inout,
                })
                .collect(),
            primary_ctor_member_flags: def.primary_ctor_member_flags.clone(),
            has_primary_ctor: def.has_primary_ctor,
            primary_ctor_visibility: def.primary_ctor_visibility.clone(),
            is_c: def.is_c,
        });
    }
    program.structs.append(&mut new_structs);

    // w58c：泛型结构体方法单态化。结构体成员函数被 lift 为顶级函数
    // "Pair.first"（隐式 this 形参为 Pair<T>），但此前只有 struct 定义被特化，
    // 方法仍停留在泛型形态：`Pair<Int64>.first()` 依赖字段恰好按 i64 读的巧合，
    // `Pair<String>.first()` 返回空/垃圾。这里为每个实例化复制一份方法，
    // 名字改为 "Pair$T.first"，替换 this/返回/体中的类型参数。
    {
        let method_snapshot: Vec<Function> = program.functions
            .iter()
            .filter(|f| f.extern_import.is_none())
            .cloned()
            .collect();
        let mut specialized_struct_methods: Vec<Function> = Vec::new();
        for (name, type_args) in &struct_insts_sorted {
            let def = match program.structs.iter().find(|s| &s.name == name && s.type_params.len() == type_args.len()) {
                Some(d) => d,
                None => continue,
            };
            let subst: HashMap<_, _> = def
                .type_params
                .iter()
                .cloned()
                .zip(type_args.iter().cloned())
                .collect();
            let mangled_name = mangle_name(name, type_args);
            let dot_prefix = format!("{}.", name);
            for f in &method_snapshot {
                if !f.name.starts_with(&dot_prefix) {
                    continue;
                }
                // w114a：结构体上的方法级泛型成员（如 `static func of<U>(x: U): SB<U>`）
                // 此前被 `type_params.is_empty()` 过滤，从未按方法实例化特化：调用点
                // 改名为 `of$String` 后解析不到实现，回退模板 → 字段按未代入类型读零值。
                // 这里按收集到的方法级实参逐个合成 `SB$Int64.of$String`。
                if !f.type_params.is_empty() {
                    let short = f
                        .name
                        .rsplit('.')
                        .next()
                        .unwrap_or(f.name.as_str())
                        .to_string();
                    let mut matches: Vec<&Vec<Type>> = method_insts
                        .iter()
                        .filter(|(n, ta)| n == &short && ta.len() == f.type_params.len())
                        .map(|(_, ta)| ta)
                        .collect();
                    matches.sort_by_cached_key(|ta| {
                        ta.iter().map(type_mangle_suffix).collect::<Vec<_>>().join("$")
                    });
                    matches.dedup();
                    for margs in matches {
                        let mut msubst = subst.clone();
                        for (tp, ta) in f.type_params.iter().zip(margs.iter()) {
                            msubst.insert(tp.clone(), ta.clone());
                        }
                        let suffix = method_mangled_short(&short, margs);
                        let new_name2 = format!("{}.{}", mangled_name, suffix);
                        if method_snapshot.iter().any(|g| g.name == new_name2)
                            || specialized_struct_methods.iter().any(|g| g.name == new_name2)
                        {
                            continue;
                        }
                        specialized_struct_methods.push(Function {
                            is_unsafe: f.is_unsafe,
                            is_mut: f.is_mut,
                            is_c_func: f.is_c_func,
                            is_const: f.is_const,
                            visibility: f.visibility.clone(),
                            name: new_name2,
                            type_params: vec![],
                            constraints: vec![],
                            params: f
                                .params
                                .iter()
                                .map(|p| Param {
                                    name: p.name.clone(),
                                    ty: substitute_type(&p.ty, &msubst),
                                    default: p
                                        .default
                                        .as_ref()
                                        .map(|d| substitute_expr(d.clone(), &msubst, &rewrites)),
                                    variadic: p.variadic,
                                    is_named: p.is_named,
                                    is_inout: p.is_inout,
                                })
                                .collect(),
                            return_type: f
                                .return_type
                                .as_ref()
                                .map(|t| substitute_type(t, &msubst)),
                            throws: f.throws.clone(),
                            body: f
                                .body
                                .iter()
                                .cloned()
                                .map(|s| substitute_stmt(s, &msubst, &rewrites))
                                .collect(),
                            extern_import: None,
                        });
                    }
                    continue;
                }
                let new_name = format!("{}.{}", mangled_name, &f.name[dot_prefix.len()..]);
                // 已存在同名（例如显式特化）则跳过
                if method_snapshot.iter().any(|g| g.name == new_name) {
                    continue;
                }
                specialized_struct_methods.push(Function {
                    is_unsafe: f.is_unsafe,
                    is_mut: f.is_mut,
                    is_c_func: f.is_c_func,
                    is_const: f.is_const,
                    visibility: f.visibility.clone(),
                    name: new_name,
                    type_params: vec![],
                    constraints: vec![],
                    params: f
                        .params
                        .iter()
                        .map(|p| Param {
                            name: p.name.clone(),
                            ty: substitute_type(&p.ty, &subst),
                            default: p
                                .default
                                .as_ref()
                                .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                            variadic: p.variadic,
                            is_named: p.is_named,
                            is_inout: p.is_inout,
                        })
                        .collect(),
                    return_type: f.return_type.as_ref().map(|t| substitute_type(t, &subst)),
                    throws: f.throws.clone(),
                    body: f
                        .body
                        .iter()
                        .cloned()
                        .map(|s| substitute_stmt(s, &subst, &rewrites))
                        .collect(),
                    extern_import: None,
                });
            }
        }
        program.functions.extend(specialized_struct_methods);
    }

    // w114a：非泛型结构体上的方法级泛型成员（`struct S { static func id<T>(x: T): T }`）。
    // 上面的实例循环只覆盖泛型结构体；无类型参数的结构体不在 struct_insts 中，
    // 其方法级泛型成员从未被特化（`S.id<String>` 读零值）。这里补做。
    {
        let snapshot: Vec<Function> = program
            .functions
            .iter()
            .filter(|f| !f.type_params.is_empty() && f.extern_import.is_none())
            .cloned()
            .collect();
        let owners: Vec<String> = program
            .structs
            .iter()
            .filter(|s| s.type_params.is_empty())
            .map(|s| s.name.clone())
            .collect();
        let mut extra: Vec<Function> = Vec::new();
        for owner in &owners {
            let dot_prefix = format!("{}.", owner);
            for f in &snapshot {
                if !f.name.starts_with(&dot_prefix) {
                    continue;
                }
                let short = f
                    .name
                    .rsplit('.')
                    .next()
                    .unwrap_or(f.name.as_str())
                    .to_string();
                let mut matches: Vec<&Vec<Type>> = method_insts
                    .iter()
                    .filter(|(n, ta)| n == &short && ta.len() == f.type_params.len())
                    .map(|(_, ta)| ta)
                    .collect();
                matches.sort_by_cached_key(|ta| {
                    ta.iter().map(type_mangle_suffix).collect::<Vec<_>>().join("$")
                });
                matches.dedup();
                for margs in matches {
                    let subst: HashMap<String, Type> = f
                        .type_params
                        .iter()
                        .cloned()
                        .zip(margs.iter().cloned())
                        .collect();
                    let suffix = method_mangled_short(&short, margs);
                    let new_name = format!("{}.{}", owner, suffix);
                    if program.functions.iter().any(|g| g.name == new_name)
                        || extra.iter().any(|g| g.name == new_name)
                    {
                        continue;
                    }
                    extra.push(Function {
                        is_unsafe: f.is_unsafe,
                        is_mut: f.is_mut,
                        is_c_func: f.is_c_func,
                        is_const: f.is_const,
                        visibility: f.visibility.clone(),
                        name: new_name,
                        type_params: vec![],
                        constraints: vec![],
                        params: f
                            .params
                            .iter()
                            .map(|p| Param {
                                name: p.name.clone(),
                                ty: substitute_type(&p.ty, &subst),
                                default: p
                                    .default
                                    .as_ref()
                                    .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                                variadic: p.variadic,
                                is_named: p.is_named,
                                is_inout: p.is_inout,
                            })
                            .collect(),
                        return_type: f
                            .return_type
                            .as_ref()
                            .map(|t| substitute_type(t, &subst)),
                        throws: f.throws.clone(),
                        body: f
                            .body
                            .iter()
                            .cloned()
                            .map(|s| substitute_stmt(s, &subst, &rewrites))
                            .collect(),
                        extern_import: None,
                    });
                }
            }
        }
        program.functions.extend(extra);
    }

    // 泛型枚举单态化
    let mut new_enums = Vec::new();
    for (name, type_args) in &enum_insts_sorted {
        let def = program
            .enums
            .iter()
            .find(|e| &e.name == name && e.type_params.len() == type_args.len())
            .expect("泛型枚举定义未找到");
        let subst: HashMap<_, _> = def
            .type_params
            .iter()
            .cloned()
            .zip(type_args.iter().cloned())
            .collect();
        let mangled_name = mangle_name(name, type_args);
        let variants: Vec<EnumVariant> = def
            .variants
            .iter()
            .map(|v| EnumVariant {
                name: v.name.clone(),
                payload: v.payload.as_ref().map(|t| substitute_type(t, &subst)),
            })
            .collect();
        new_enums.push(EnumDef {
            visibility: def.visibility.clone(),
            name: mangled_name.clone(),
            type_params: vec![],
            // w91b(NF2)：保留枚举级 `<: I<...>>` 约束并按实例化替换泛型实参，
            // 使单态化枚举实例进入 enum_impls（接口虚派发按枚举实现者回退）。
            // 此前置空，泛型枚举实现接口时 describe() 解析不到实现 → 输出空串。
            constraints: def
                .constraints
                .iter()
                .map(|c| {
                    if &c.param == name {
                        crate::ast::TypeConstraint {
                            param: mangled_name.clone(),
                            bounds: c.bounds.clone(),
                            bound_args: c
                                .bound_args
                                .iter()
                                .map(|args| {
                                    args.iter()
                                        .map(|t| substitute_type(t, &subst))
                                        .collect()
                                })
                                .collect(),
                        }
                    } else {
                        c.clone()
                    }
                })
                .collect(),
            variants,
            props: def.props.clone(),
            derives_equatable: def.derives_equatable,
        });
    }
    program.enums.append(&mut new_enums);

    // w74c（D6）：泛型枚举方法单态化。枚举成员函数被 lift 为顶级函数
    // "Rslt.render"（隐式 this 形参为 Rslt<T,E>）。此前只特化了枚举变体定义，
    // 方法仍停留在泛型形态：`Rslt<Int64,String>.render()` 在调用点解析不到
    // `Rslt$Int64$String.render` 而回退到模板，`match(this)` 的载荷绑定类型仍是
    // TypeParam，其 `toString()` 输出空串/NUL（String 载荷变成定长 NUL）。这里为
    // 每个枚举实例复制一份方法，替换 this/返回/体中的类型参数（与结构体方法同法）。
    {
        let method_snapshot: Vec<Function> = program
            .functions
            .iter()
            .filter(|f| f.extern_import.is_none())
            .cloned()
            .collect();
        let mut specialized_enum_methods: Vec<Function> = Vec::new();
        for (name, type_args) in &enum_insts_sorted {
            let def = match program
                .enums
                .iter()
                .find(|e| &e.name == name && e.type_params.len() == type_args.len())
            {
                Some(d) => d,
                None => continue,
            };
            let subst: HashMap<_, _> = def
                .type_params
                .iter()
                .cloned()
                .zip(type_args.iter().cloned())
                .collect();
            let mangled_name = mangle_name(name, type_args);
            let dot_prefix = format!("{}.", name);
            for f in &method_snapshot {
                if !f.name.starts_with(&dot_prefix) {
                    continue;
                }
                // w114a：枚举上的方法级泛型成员（`static func of<U>(x: U): E<U>`）
                // 与结构体同理，按方法实例化合成 `E$Int64.of$String`。
                if !f.type_params.is_empty() {
                    let short = f
                        .name
                        .rsplit('.')
                        .next()
                        .unwrap_or(f.name.as_str())
                        .to_string();
                    let mut matches: Vec<&Vec<Type>> = method_insts
                        .iter()
                        .filter(|(n, ta)| n == &short && ta.len() == f.type_params.len())
                        .map(|(_, ta)| ta)
                        .collect();
                    matches.sort_by_cached_key(|ta| {
                        ta.iter().map(type_mangle_suffix).collect::<Vec<_>>().join("$")
                    });
                    matches.dedup();
                    for margs in matches {
                        let mut msubst = subst.clone();
                        for (tp, ta) in f.type_params.iter().zip(margs.iter()) {
                            msubst.insert(tp.clone(), ta.clone());
                        }
                        let suffix = method_mangled_short(&short, margs);
                        let new_name2 = format!("{}.{}", mangled_name, suffix);
                        if method_snapshot.iter().any(|g| g.name == new_name2)
                            || specialized_enum_methods.iter().any(|g| g.name == new_name2)
                        {
                            continue;
                        }
                        specialized_enum_methods.push(Function {
                            is_unsafe: f.is_unsafe,
                            is_mut: f.is_mut,
                            is_c_func: f.is_c_func,
                            is_const: f.is_const,
                            visibility: f.visibility.clone(),
                            name: new_name2,
                            type_params: vec![],
                            constraints: vec![],
                            params: f
                                .params
                                .iter()
                                .map(|p| Param {
                                    name: p.name.clone(),
                                    ty: substitute_type(&p.ty, &msubst),
                                    default: p
                                        .default
                                        .as_ref()
                                        .map(|d| substitute_expr(d.clone(), &msubst, &rewrites)),
                                    variadic: p.variadic,
                                    is_named: p.is_named,
                                    is_inout: p.is_inout,
                                })
                                .collect(),
                            return_type: f
                                .return_type
                                .as_ref()
                                .map(|t| substitute_type(t, &msubst)),
                            throws: f.throws.clone(),
                            body: f
                                .body
                                .iter()
                                .cloned()
                                .map(|s| substitute_stmt(s, &msubst, &rewrites))
                                .collect(),
                            extern_import: None,
                        });
                    }
                    continue;
                }
                let new_name = format!("{}.{}", mangled_name, &f.name[dot_prefix.len()..]);
                // 已存在同名（例如显式特化）或本次已生成则跳过
                if method_snapshot.iter().any(|g| g.name == new_name)
                    || specialized_enum_methods.iter().any(|g| g.name == new_name)
                {
                    continue;
                }
                specialized_enum_methods.push(Function {
                    is_unsafe: f.is_unsafe,
                    is_mut: f.is_mut,
                    is_c_func: f.is_c_func,
                    is_const: f.is_const,
                    visibility: f.visibility.clone(),
                    name: new_name,
                    type_params: vec![],
                    constraints: vec![],
                    params: f
                        .params
                        .iter()
                        .map(|p| Param {
                            name: p.name.clone(),
                            ty: substitute_type(&p.ty, &subst),
                            default: p
                                .default
                                .as_ref()
                                .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                            variadic: p.variadic,
                            is_named: p.is_named,
                            is_inout: p.is_inout,
                        })
                        .collect(),
                    return_type: f.return_type.as_ref().map(|t| substitute_type(t, &subst)),
                    throws: f.throws.clone(),
                    body: f
                        .body
                        .iter()
                        .cloned()
                        .map(|s| substitute_stmt(s, &subst, &rewrites))
                        .collect(),
                    extern_import: None,
                });
            }
        }
        program.functions.extend(specialized_enum_methods);
    }

    // w114a：非泛型枚举上的方法级泛型成员（`enum E { static func make<T> }`）。
    // 与结构体同理：实例循环只覆盖泛型枚举，无类型参数的枚举需单独特化。
    {
        let snapshot: Vec<Function> = program
            .functions
            .iter()
            .filter(|f| !f.type_params.is_empty() && f.extern_import.is_none())
            .cloned()
            .collect();
        let owners: Vec<String> = program
            .enums
            .iter()
            .filter(|e| e.type_params.is_empty())
            .map(|e| e.name.clone())
            .collect();
        let mut extra: Vec<Function> = Vec::new();
        for owner in &owners {
            let dot_prefix = format!("{}.", owner);
            for f in &snapshot {
                if !f.name.starts_with(&dot_prefix) {
                    continue;
                }
                let short = f
                    .name
                    .rsplit('.')
                    .next()
                    .unwrap_or(f.name.as_str())
                    .to_string();
                let mut matches: Vec<&Vec<Type>> = method_insts
                    .iter()
                    .filter(|(n, ta)| n == &short && ta.len() == f.type_params.len())
                    .map(|(_, ta)| ta)
                    .collect();
                matches.sort_by_cached_key(|ta| {
                    ta.iter().map(type_mangle_suffix).collect::<Vec<_>>().join("$")
                });
                matches.dedup();
                for margs in matches {
                    let subst: HashMap<String, Type> = f
                        .type_params
                        .iter()
                        .cloned()
                        .zip(margs.iter().cloned())
                        .collect();
                    let suffix = method_mangled_short(&short, margs);
                    let new_name = format!("{}.{}", owner, suffix);
                    if program.functions.iter().any(|g| g.name == new_name)
                        || extra.iter().any(|g| g.name == new_name)
                    {
                        continue;
                    }
                    extra.push(Function {
                        is_unsafe: f.is_unsafe,
                        is_mut: f.is_mut,
                        is_c_func: f.is_c_func,
                        is_const: f.is_const,
                        visibility: f.visibility.clone(),
                        name: new_name,
                        type_params: vec![],
                        constraints: vec![],
                        params: f
                            .params
                            .iter()
                            .map(|p| Param {
                                name: p.name.clone(),
                                ty: substitute_type(&p.ty, &subst),
                                default: p
                                    .default
                                    .as_ref()
                                    .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                                variadic: p.variadic,
                                is_named: p.is_named,
                                is_inout: p.is_inout,
                            })
                            .collect(),
                        return_type: f
                            .return_type
                            .as_ref()
                            .map(|t| substitute_type(t, &subst)),
                        throws: f.throws.clone(),
                        body: f
                            .body
                            .iter()
                            .cloned()
                            .map(|s| substitute_stmt(s, &subst, &rewrites))
                            .collect(),
                        extern_import: None,
                    });
                }
            }
        }
        program.functions.extend(extra);
    }


    // w154c：类实例化合成改为 worklist。特化体内新建的泛型类实例
    // （AbstractBaseGraph$String$... ctor 内 `FastLookupGraphSpecificsStrategy$String$...()`）
    // 此前无人收集：collect_instantiations 只扫模板体，模板体内的
    // `FastLookup<V,E>()` 因实参含 TypeParam 被 w76a 拒收，代入后的特化体不再
    // 被扫描 → 策略类无单态化副本，调用点（getIntrusiveEdgesSpecificsFactory
    // 虚派发）解析失败落零值。合成每个特化类后重扫其方法/init 体中的泛型类
    // 构造调用（Call/StructInit/ConstructorCall 前缀形式），具体实参者补入
    // worklist，迭代到不动点。
    let generic_classes_for_body_scan: HashMap<String, usize> = program
        .classes
        .iter()
        .filter(|c| !c.type_params.is_empty())
        .map(|c| (c.name.clone(), c.type_params.len()))
        .collect();
    let scan_class_ctor_insts = |stmts: &[Stmt],
        def: &crate::ast::ClassDef,
        done: &HashSet<(String, Vec<Type>)>,
        out: &mut Vec<(String, Vec<Type>)>| {
        let subst: HashMap<String, Type> = def
            .type_params
            .iter()
            .cloned()
            .zip(std::iter::repeat(Type::TypeParam("__scan__".to_string())))
            .collect();
        let _ = subst;
        let mut visit = |e: &Expr| {
            let (name, tas) = match e {
                Expr::Call { name, type_args: Some(tas), .. }
                | Expr::StructInit { name, type_args: Some(tas), .. }
                | Expr::ConstructorCall { name, type_args: Some(tas), .. } => (name, tas),
                _ => return,
            };
            let Some(&n) = generic_classes_for_body_scan.get(name) else { return };
            if n != tas.len() || tas.iter().any(contains_type_param) {
                return;
            }
            let key = (name.clone(), tas.clone());
            if !done.contains(&key) {
                out.push(key);
            }
        };
        for st in stmts {
            st.walk(&mut visit);
        }
    };
    let mut new_classes = Vec::new();
    let mut class_done: HashSet<(String, Vec<Type>)> = HashSet::new();
    let mut class_work: Vec<(String, Vec<Type>)> = class_insts_sorted.iter().cloned().collect();
    // w154c：worklist 期间发现的类实例（lambda 体扫描等）同样要展开泛型父类。
    // expand_class_super_insts 仅覆盖主收集期集合；此后发现的实例其父类此前
    // 永不实例化（如 FastLookupDirectedSpecifics$S$E 的父 DirectedSpecifics$S$E
    // 缺失 → 继承方法无候选实现，addVertex/getVertexSet 虚派发落空）。
    let generic_arity: HashMap<&str, usize> = program
        .classes
        .iter()
        .filter(|c| !c.type_params.is_empty())
        .map(|c| (c.name.as_str(), c.type_params.len()))
        .collect();
    // w155b：本 worklist 期间（lambda/方法体内）才发现的泛型类实例，其方法体中的
    // 显式泛型函数调用（`putIfAbsent<E, IE<V>>` 等）在 collect_instantiations
    // 阶段不可见。此处按实例代入类型实参补收；改名表与 func_insts 同步登记，
    // 保证本实例方法体特化（substitute_stmt 查 func_rewrites）能把调用点改写
    // 为具体实例，而非落回 `Map<Any,Any>` 擦除模板。
    let generic_fn_arity: HashMap<String, usize> = program
        .functions
        .iter()
        .filter(|f| !f.type_params.is_empty() && f.extern_import.is_none())
        .map(|f| (f.name.clone(), f.type_params.len()))
        .collect();
    let (loose_tps, loose_real) = tp_name_tables(program);
    let mut late_func_insts: Vec<(String, Vec<Type>)> = Vec::new();
    while let Some((name, type_args)) = class_work.pop() {
        if !class_done.insert((name.clone(), type_args.clone())) {
            continue;
        }
        let def = program
            .classes
            .iter()
            .find(|c| c.name == name && c.type_params.len() == type_args.len())
            .unwrap_or_else(|| panic!("泛型类定义未找到: {}", name));
        let subst: HashMap<_, _> = def
            .type_params
            .iter()
            .cloned()
            .zip(type_args.iter().cloned())
            .collect();
        if !generic_fn_arity.is_empty() {
            use crate::ast::Expr as AstExpr;
            let mut found: Vec<(String, Vec<Type>)> = Vec::new();
            {
                let mut visit = |e: &AstExpr| {
                    let (fname, tas): (&String, &Vec<Type>) = match e {
                        AstExpr::Call {
                            name,
                            type_args: Option::Some(tas),
                            ..
                        } => (name, tas),
                        AstExpr::GenericFunctionRef { name, type_args } => (name, type_args),
                        _ => return,
                    };
                    let concrete: Vec<Type> = tas
                        .iter()
                        .map(|t| substitute_type(t, &subst))
                        .collect();
                    if concrete
                        .iter()
                        .any(|t| contains_type_param_loose(t, &loose_tps, &loose_real))
                    {
                        return;
                    }
                    if let Some(&n) = generic_fn_arity.get(fname.as_str()) {
                        if n == concrete.len() {
                            found.push((fname.clone(), concrete));
                        }
                    }
                };
                for m in &def.methods {
                    for st in &m.func.body {
                        st.walk(&mut visit);
                    }
                }
                if let Some(i) = &def.init {
                    for st in &i.body {
                        st.walk(&mut visit);
                    }
                }
                for i in &def.inits {
                    for st in &i.body {
                        st.walk(&mut visit);
                    }
                }
            }
            for (fname, tas) in found {
                if !func_insts.contains(&(fname.clone(), tas.clone())) {
                    let mangled = mangle_name(&fname, &tas);
                    rewrites
                        .func_rewrites
                        .insert((fname.clone(), tas.clone()), mangled);
                    func_insts.insert((fname.clone(), tas.clone()));
                    late_func_insts.push((fname, tas));
                }
            }
        }
        // 展开本实例的泛型父类（实参按本实例代换，含未绑定形参则跳过）。
        for (pname, pargs) in &def.supertype_args {
            let is_generic = generic_arity
                .get(pname.as_str())
                .map(|n| *n == pargs.len())
                .unwrap_or(false);
            if !is_generic {
                continue;
            }
            let concrete: Vec<Type> =
                pargs.iter().map(|t| substitute_type(t, &subst)).collect();
            if concrete.iter().any(contains_type_param) {
                continue;
            }
            class_work.push((pname.clone(), concrete));
        }
        // w154m：worklist 内发现的类实例，其方法/init/字段默认值中的泛型接口
        // 静态方法调用（如 DEC<V,E> 方法体内的 `UnmodifiableSet<E>.from(...)`）
        // 同样要驱动 owner 实例合成。此前只有 worklist 前的一次性扫描
        // （expand_iface_static_owner_calls_from_class_insts），循环内才发现的
        // 实例（DirectedEdgeContainer$String$DWE 经 Specifics 链在 worklist 中
        // 进入）的 UnmodifiableSet<E>.from 永不入集 → SetAsUnmodifiableSet$DWE
        // 缺失 → outgoingEdgesOf/edgeSet 虚派发无候选（Dijkstra 寻路全空）。
        {
            let mut mi: HashSet<(String, Vec<Type>)> = HashSet::new();
            let mut oc: Vec<IfaceStaticOwnerCall> = Vec::new();
            let mut ctors: Vec<(String, Vec<Type>)> = Vec::new();
            let mut cls_owners: Vec<(String, Vec<Type>)> = Vec::new();
            let mut one: HashSet<(String, Vec<Type>)> = HashSet::new();
            one.insert((name.clone(), type_args.clone()));
            expand_iface_static_owner_calls_from_class_insts(
                program, &one, &mut mi, &mut oc, &mut ctors, &mut cls_owners,
            );
            let mut s_i: HashSet<(String, Vec<Type>)> = HashSet::new();
            let mut e_i: HashSet<(String, Vec<Type>)> = HashSet::new();
            let mut c_i: HashSet<(String, Vec<Type>)> = HashSet::new();
            // w157a（确定性）：`mi`/`c_i` 是 HashSet，迭代序受随机哈希种子影响。
            // 其元素经 class_work 入栈顺序决定 new_classes（特化类）的发射顺序，
            // 进而改变函数 index / type 段 / 数据段常量，使同一源码两次编译的
            // wasm 不同（实测 cjgrapht SetAsUnmodifiableSet$* 与
            // EquatableCollectionAsUnmodifiableSet$* 方法组互换）。统一走
            // sorted_insts（按单态化名排序）保证稳定。
            let mi_v: Vec<(String, Vec<Type>)> = sorted_insts(&mi);
            expand_insts_from_method_insts(program, &mi_v, &mut s_i, &mut e_i, &mut c_i);
            expand_iface_owner_func_insts(program, &oc, &mut s_i, &mut e_i, &mut c_i);
            for k in ctors {
                c_i.insert(k);
            }
            for (sn, sa) in s_i {
                struct_insts.insert((sn, sa));
            }
            for (en, ea) in e_i {
                enum_insts.insert((en, ea));
            }
            for (cn, ca) in sorted_insts(&c_i) {
                if !class_done.contains(&(cn.clone(), ca.clone())) {
                    class_work.push((cn, ca));
                }
            }
            // w154r：循环内特化体发现的泛型类静态 owner 实例同样入 worklist
            //（如 DijkstraShortestPath$String$DWE 方法体内的
            // `Graphs.getOppositeVertex(...)` → Graphs$String$DWE 特化）。
            cls_owners.sort_by_cached_key(|(n, a)| mangle_name(n, a));
            for (cn, ca) in cls_owners {
                if !class_done.contains(&(cn.clone(), ca.clone())) {
                    class_work.push((cn, ca));
                }
            }
            for (mn, ma) in mi_v {
                if !method_insts.contains(&(mn.clone(), ma.clone())) {
                    // w154m-v2：改名表同步补条目——特化体 substitute_stmt 靠它
                    // 把 `I.m<T>` 调用点改写成 `I$Args.m$T`。
                    let short = method_mangled_short(&mn, &ma);
                    rewrites.method_renames.insert(
                        (mn.clone(), ma.clone()),
                        short.clone(),
                    );
                    delta_renames.push(((mn.clone(), ma.clone()), short));
                    method_insts.push((mn, ma));
                }
            }
            deferred_owner_calls.extend(oc);
        }
        let mangled_name = mangle_name(&name, &type_args);
        // w154c：同类 static 方法短名集合（供特化体裸名一等值引用改写）。
        let static_short_names: HashSet<String> = def
            .methods
            .iter()
            .filter(|m| m.is_static)
            .map(|m| {
                m.func
                    .name
                    .rsplit('.')
                    .next()
                    .unwrap_or(m.func.name.as_str())
                    .to_string()
            })
            .collect();
        let fields: Vec<FieldDef> = def
            .fields
            .iter()
            .map(|f| FieldDef { is_const: f.is_const,
                is_static: f.is_static,
                visibility: f.visibility.clone(),
                name: f.name.clone(),
                ty: substitute_type(&f.ty, &subst),
                default: f
                    .default
                    .as_ref()
                    .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                is_mut: f.is_mut,
                decl_kw: true,
            })
            .collect();
        // w72c：类级类型参数代入后，方法级泛型（`func map<U>`）按收集到的
        // 方法级类型实参逐一生成本次特化类的具体方法（`GenBox$Int64.map$Int64`）。
        // 若某泛型方法无任何方法级实例化，退回原行为（丢弃 type_params）。
        let methods: Vec<ClassMethod> = {
            let mut out: Vec<ClassMethod> = Vec::with_capacity(def.methods.len());
            for m in &def.methods {
                let mut handled = false;
                if !m.func.type_params.is_empty() {
                    let short = m
                        .func
                        .name
                        .rsplit('.')
                        .next()
                        .unwrap_or(m.func.name.as_str())
                        .to_string();
                    let mut matches: Vec<&Vec<Type>> = method_insts
                        .iter()
                        .filter(|(n, ta)| {
                            n == &short && ta.len() == m.func.type_params.len()
                        })
                        .map(|(_, ta)| ta)
                        .collect();
                    matches.sort_by_cached_key(|ta| {
                        ta.iter().map(type_mangle_suffix).collect::<Vec<_>>().join("$")
                    });
                    for margs in matches {
                        let mut msubst = subst.clone();
                        for (tp, ta) in m.func.type_params.iter().zip(margs.iter()) {
                            msubst.insert(tp.clone(), ta.clone());
                        }
                        out.push(build_specialized_class_method_named(
                            m,
                            &msubst,
                            &name,
                            &mangled_name,
                            Some(margs),
                            &rewrites,
                            &static_short_names,
                        ));
                        handled = true;
                    }
                }
                if !handled {
                    out.push(build_specialized_class_method_named(
                        m,
                        &subst,
                        &name,
                        &mangled_name,
                        None,
                        &rewrites,
                        &static_short_names,
                    ));
                }
            }
            out
        };
        let mut init = def.init.as_ref().map(|i| InitDef {
            is_const: false,
            visibility: i.visibility.clone(),
            params: i
                .params
                .iter()
                .map(|p| Param {
                    name: p.name.clone(),
                    ty: substitute_type(&p.ty, &subst),
                    default: p
                        .default
                        .as_ref()
                        .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                    variadic: p.variadic,
                    is_named: p.is_named,
                    is_inout: p.is_inout,
                })
                .collect(),
            body: i
                .body
                .iter()
                .cloned()
                .map(|s| substitute_stmt(s, &subst, &rewrites))
                .collect(),
            member_param_flags: i.member_param_flags.clone(),
            member_param_vis: i.member_param_vis.clone(),
            member_param_mut: i.member_param_mut.clone(),
        });
        let mut deinit: Option<Vec<Stmt>> = def.deinit.as_ref().map(|d| {
            d.iter()
                .cloned()
                .map(|s| substitute_stmt(s, &subst, &rewrites))
                .collect()
        });
        // 注意：单态化后的方法通过 new_classes 的 methods 字段传递给 codegen，
        // 不需要再单独加入 program.functions（否则会导致重复导出）。

        // w60c：父类若为已实例化的泛型类，将 extends 重写为特化名（A → A$Int64），
        // 使子类特化方法体内对继承方法的解析落到特化父方法，而非泛型父方法。
        // 仅重写 extends（类父类型）；implements 的接口保持原样，避免指向不存在的
        // 特化接口定义。
        let parent_idx = def
            .extends
            .as_ref()
            .and_then(|p| def.supertype_args.iter().position(|(n, _)| n == p));
        let specialized_supers: Vec<(String, Vec<Type>)> = def
            .supertype_args
            .iter()
            .enumerate()
            .map(|(i, (n, args))| {
                let concrete: Vec<Type> = args
                    .iter()
                    .map(|t| substitute_type(t, &subst))
                    .collect();
                let parent_is_inst = Some(i) == parent_idx
                    && program
                        .classes
                        .iter()
                        .any(|c| &c.name == n && !c.type_params.is_empty())
                    && class_insts.contains(&(n.clone(), concrete.clone()));
                if parent_is_inst {
                    (mangle_name(n, &concrete), concrete)
                } else {
                    (n.clone(), concrete)
                }
            })
            .collect();
        let new_extends = match parent_idx {
            Some(i) => Some(specialized_supers[i].0.clone()),
            None => def.extends.clone(),
        };

        // w154c：同类 static 裸名一等值改写同样覆盖构造函数体（init/inits/
        // deinit——`heap = MinHeap<...>(cmpT)` 就在 init 里，漏改则 thunk 按
        // 模板签名合成 → call_indirect 类型失配）。
        let rename_static_vals = |stmts: &mut [Stmt]| {
            walk_all_exprs_mut(stmts, &mut |e: &mut Expr| {
                match e {
                    Expr::Var(n) => {
                        if static_short_names.contains(n) {
                            *n = format!("{}.{}", mangled_name, n);
                        }
                    }
                    Expr::GenericFunctionRef { name, .. } => {
                        if static_short_names.contains(name) {
                            *name = format!("{}.{}", mangled_name, name);
                        }
                    }
                    _ => {}
                }
            });
        };
        if let Some(i) = &mut init {
            rename_static_vals(&mut i.body);
        }
        if let Some(d) = &mut deinit {
            rename_static_vals(d);
        }
        // w154c：inits（次构造函数体）代入后供重扫与特化类共用。
        let mut inits_sub: Vec<InitDef> = def
            .inits
            .iter()
            .map(|i| InitDef {
                is_const: i.is_const,
                visibility: i.visibility.clone(),
                params: i
                    .params
                    .iter()
                    .map(|p| Param {
                        name: p.name.clone(),
                        ty: substitute_type(&p.ty, &subst),
                        default: p
                            .default
                            .as_ref()
                            .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                        variadic: p.variadic,
                        is_named: p.is_named,
                        is_inout: p.is_inout,
                    })
                    .collect(),
                body: i
                    .body
                    .iter()
                    .cloned()
                    .map(|s| substitute_stmt(s, &subst, &rewrites))
                    .collect(),
                member_param_flags: i.member_param_flags.clone(),
                member_param_vis: i.member_param_vis.clone(),
                member_param_mut: i.member_param_mut.clone(),
            })
            .collect();
        for i in &mut inits_sub {
            rename_static_vals(&mut i.body);
        }

        // w154c：重扫本特化体的方法/init 体，补收特化体内新建的泛型类实例。
        {
            let mut newly: Vec<(String, Vec<Type>)> = Vec::new();
            for m in &methods {
                scan_class_ctor_insts(&m.func.body, def, &class_done, &mut newly);
            }
            if let Some(i) = &init {
                scan_class_ctor_insts(&i.body, def, &class_done, &mut newly);
            }
            for i in inits_sub.iter() {
                scan_class_ctor_insts(&i.body, def, &class_done, &mut newly);
            }
            if let Some(d) = &deinit {
                scan_class_ctor_insts(d, def, &class_done, &mut newly);
            }
            for i in &inits_sub {
                scan_class_ctor_insts(&i.body, def, &class_done, &mut newly);
            }
            // w154k：本实例实现的泛型接口【默认方法体】按实例实参代换后扫描
            // 泛型类构造调用。沿 supertype 链 BFS（实现类的直接父可以是类，
            // 接口在更上游：FastLookupGraphSpecificsStrategy$S$E →
            // DefaultGraphSpecificsStrategy$S$E（类）→ GraphSpecificsStrategy$S$E）。
            // 策略接口的 getEdgeSetFactory 默认体内 `HashSetEdgeSetFactory<V,E>()`
            // 需代入 V/E 合成 `HashSetEdgeSetFactory$String$DWE`，否则工厂方法只
            // 裸分配、createEdgeSet 虚派发无候选（边容器 outgoing 恒空）。
            {
                let mut chain: Vec<(String, HashMap<String, Type>)> =
                    vec![(name.clone(), subst.clone())];
                let mut chain_seen: HashSet<String> = HashSet::new();
                while let Some((cur, cur_subst)) = chain.pop() {
                    if !chain_seen.insert(cur.clone()) {
                        continue;
                    }
                    let Some(cdef) = program
                        .classes
                        .iter()
                        .find(|cc| cc.name == cur && cc.type_params.len() == type_args.len())
                        .or_else(|| {
                            program.classes.iter().find(|cc| {
                                cc.name == cur
                                    && cur_subst.len() == cc.type_params.len()
                            })
                        })
                        .or_else(|| {
                            // 非泛型载体（cur 即实例名去实参）也允许——查找按名。
                            program.classes.iter().find(|cc| cc.name == cur)
                        })
                    else {
                        continue;
                    };
                    let _ = &cdef;
                    let cur_def = program
                        .classes
                        .iter()
                        .find(|cc| cc.name == cur)
                        .unwrap();
                    for (sname, sargs) in &cur_def.supertype_args {
                        let sargs_sub: Vec<Type> = sargs
                            .iter()
                            .map(|t| substitute_type(t, &cur_subst))
                            .collect();
                        if sargs_sub.iter().any(contains_type_param) {
                            continue;
                        }
                        if let Some(it) =
                            program.interfaces.iter().find(|i| &i.name == sname)
                        {
                            if it.type_params.is_empty()
                                || it.type_params.len() != sargs_sub.len()
                            {
                                continue;
                            }
                            let isubst: HashMap<String, Type> = it
                                .type_params
                                .iter()
                                .cloned()
                                .zip(sargs_sub.iter().cloned())
                                .collect();
                            for m in &it.methods {
                                let Some(db) = &m.default_body else { continue };
                                for st in db {
                                    st.walk(&mut |e: &Expr| {
                                        let (cname, ctas) = match e {
                                            Expr::Call { name, type_args: Some(tas), .. }
                                            | Expr::StructInit { name, type_args: Some(tas), .. }
                                            | Expr::ConstructorCall { name, type_args: Some(tas), .. } => {
                                                (name, tas)
                                            }
                                            _ => return,
                                        };
                                        // 仅收程序内真实存在的泛型类（ArrayList 等
                                        // RT 容器不在 program.classes，跳过）。
                                        let Some(gc) = program
                                            .classes
                                            .iter()
                                            .find(|cc| cc.name == *cname && !cc.type_params.is_empty())
                                        else {
                                            return;
                                        };
                                        if gc.type_params.len() != ctas.len() {
                                            return;
                                        }
                                        let concrete: Vec<Type> = ctas
                                            .iter()
                                            .map(|t| substitute_type(t, &isubst))
                                            .collect();
                                        if concrete.iter().any(contains_type_param) {
                                            return;
                                        }
                                        let key = (cname.clone(), concrete);
                                        if !class_done.contains(&key) {
                                            newly.push(key);
                                        }
                                    });
                                }
                            }
                        } else if generic_arity.contains_key(sname.as_str()) {
                            // 泛型类父：组合父类形参→已代换实参的映射，继续上溯。
                            let Some(pdef) = program
                                .classes
                                .iter()
                                .find(|cc| cc.name == *sname)
                            else {
                                continue;
                            };
                            let mut psubst: HashMap<String, Type> = cur_subst.clone();
                            let mut composed: HashMap<String, Type> = HashMap::new();
                            for (tp, sa) in pdef.type_params.iter().zip(sargs_sub.iter()) {
                                composed.insert(tp.clone(), sa.clone());
                            }
                            for (k2, v2) in composed {
                                psubst.insert(k2, v2);
                            }
                            chain.push((sname.clone(), psubst));
                        }
                    }
                }
            }
            for k in newly {
                class_work.push(k);
            }
        }
        new_classes.push(ClassDef {
            decl_order: 0,
            visibility: def.visibility.clone(),
            name: mangled_name,
            type_params: vec![],
            constraints: vec![],
            is_abstract: def.is_abstract,
            is_sealed: def.is_sealed,
            is_open: def.is_open,
            has_decl_attr: def.has_decl_attr,
            extends: new_extends,
            implements: def.implements.clone(),
            supertype_args: specialized_supers,
            fields,
            init,
            deinit,
            static_init: def.static_init.as_ref().map(|s| {
                s.iter()
                    .cloned()
                    .map(|st| substitute_stmt(st, &subst, &rewrites))
                    .collect()
            }),
            methods,
            // w88b：保留全部构造函数的特化副本。此前置空使泛型类主构造函数
            // （`N(let x: Int64)`，位于 inits 而非 init）的成员变量参数信息丢失，
            // `init() { x = 1 }` 内对 x 的写、方法内对 x 的读全部报「变量未定义」。
            // 非泛型类本就按 inits 逐一生成 `__<Cls>_init`，特化类保持一致。
            inits: inits_sub
                .iter()
                .map(|i| InitDef {
                    is_const: i.is_const,
                    visibility: i.visibility.clone(),
                    params: i
                        .params
                        .iter()
                        .map(|p| Param {
                            name: p.name.clone(),
                            ty: substitute_type(&p.ty, &subst),
                            default: p.default.as_ref().map(|d| {
                                substitute_expr(d.clone(), &subst, &rewrites)
                            }),
                            variadic: p.variadic,
                            is_named: p.is_named,
                            is_inout: p.is_inout,
                        })
                        .collect(),
                    body: i
                        .body
                        .iter()
                        .cloned()
                        .map(|s| substitute_stmt(s, &subst, &rewrites))
                        .collect(),
                    member_param_flags: i.member_param_flags.clone(),
                    member_param_vis: i.member_param_vis.clone(),
                    member_param_mut: i.member_param_mut.clone(),
                })
                .collect(),
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],
        });
    }
    // w72c：非泛型类上的方法级泛型方法（`class C { func f<U>() }`）就地特化。
    // 泛型类在上一循环中已随类级实例化处理，此处仅处理 type_params 为空的类。
    // w154m-v2：worklist 循环内发现的 owner 调用 → 此刻合成 owner 函数
    //（与 6672 块同构；循环内 record 晚于该块，故需补一轮）。
    if !deferred_owner_calls.is_empty() {
        let mut owner_funcs2: Vec<Function> = Vec::new();
        for call in &deferred_owner_calls {
            let Some(it) = program.interfaces.iter().find(|i| i.name == call.iface) else {
                continue;
            };
            let Some(m) = it.methods.iter().find(|m| {
                m.is_static
                    && m.name == call.method
                    && m.type_params.len() == call.margs.len()
                    && m.default_body.is_some()
            }) else {
                continue;
            };
            let base = if call.owner_args.is_empty() {
                call.owner.clone()
            } else {
                mangle_name(&call.owner, &call.owner_args)
            };
            let suffix = if m.type_params.is_empty() {
                m.name.clone()
            } else {
                method_mangled_short(&m.name, &call.margs)
            };
            let fname = format!("{}.{}", base, suffix);
            if program.functions.iter().any(|f| f.name == fname)
                || owner_funcs2.iter().any(|f| f.name == fname)
            {
                continue;
            }
            let mut subst = call.subst.clone();
            for (tp, ta) in m.type_params.iter().zip(call.margs.iter()) {
                subst.insert(tp.clone(), ta.clone());
            }
            let params: Vec<Param> = m
                .params
                .iter()
                .map(|p| Param {
                    name: p.name.clone(),
                    ty: substitute_type(&p.ty, &subst),
                    default: None,
                    variadic: p.variadic,
                    is_named: p.is_named,
                    is_inout: p.is_inout,
                })
                .collect();
            let return_type = m.return_type.as_ref().map(|t| substitute_type(t, &subst));
            let body: Vec<Stmt> = m
                .default_body
                .as_ref()
                .unwrap()
                .iter()
                .cloned()
                .map(|s2| substitute_stmt(s2, &subst, &rewrites))
                .collect();
            owner_funcs2.push(Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: m.is_const,
                visibility: crate::ast::Visibility::Public,
                name: fname,
                type_params: vec![],
                constraints: vec![],
                params,
                return_type,
                throws: None,
                body,
                extern_import: None,
            });
        }
        program.functions.extend(owner_funcs2);
        // w154m-v2：worklist 期间已特化的类体仅用【增量改名表】重写一遍
        //（全量 rewrites 二次应用会误改已特化内容，实测产生字符串指针陷阱）。
        if !delta_renames.is_empty() {
            let rw2 = RewriteMap {
                func_rewrites: HashMap::new(),
                struct_rewrites: HashMap::new(),
                struct_pattern_rewrites: HashMap::new(),
                method_renames: delta_renames.iter().cloned().collect(),
                bare_static_renames: HashMap::new(),
                iface_prefix_names: rewrites.iface_prefix_names.clone(),
                generic_fn_defs: HashMap::new(),
            };
            for c in new_classes.iter_mut() {
                for m in c.methods.iter_mut() {
                    let body = std::mem::take(&mut m.func.body);
                    m.func.body = body
                        .into_iter()
                        .map(|st| substitute_stmt(st, &HashMap::new(), &rw2))
                        .collect();
                }
                if let Some(i) = c.init.as_mut() {
                    let body = std::mem::take(&mut i.body);
                    i.body = body
                        .into_iter()
                        .map(|st| substitute_stmt(st, &HashMap::new(), &rw2))
                        .collect();
                }
                for i in c.inits.iter_mut() {
                    let body = std::mem::take(&mut i.body);
                    i.body = body
                        .into_iter()
                        .map(|st| substitute_stmt(st, &HashMap::new(), &rw2))
                        .collect();
                }
                for f in c.fields.iter_mut() {
                    if let Some(d) = f.default.take() {
                        f.default = Some(substitute_expr(d, &HashMap::new(), &rw2));
                    }
                }
            }
        }
    }

    if !method_insts.is_empty() {
        for c in program.classes.iter_mut() {
            if c.type_params.is_empty() {
                specialize_class_generic_methods(c, &method_insts, &rewrites);
            }
        }
    }
    program.classes.append(&mut new_classes);
    // w155b：worklist 内补收的泛型函数实例（late_func_insts）已并入
    // func_insts（改名表同步登记），重建排序视图使下方函数单态化循环覆盖它们。
    if !late_func_insts.is_empty() {
        func_insts_sorted = sorted_insts(&func_insts);
    }

    // w65b：泛型类上的 extend 方法单态化（`extend<T> Pair<T> { func swapped() }`）。
    // 此前只特化 class 定义自身的方法与 struct 方法，泛型扩展方法停留在泛型形态：
    // `Pair<Int64>.swapped()` 解析不到 `Pair$Int64.swapped`，落到泛型 `Pair.swapped`
    // 且 this/字段按未实例化类型读，返回垃圾（e02 D1）。这里为每个泛型类实例化
    // 复制其扩展方法，类型替换后命名为 `Pair$Int64.swapped`。
    {
        let mut specialized_extend_methods: Vec<Function> = Vec::new();
        let extend_method_snapshot: Vec<Function> = program.extends.iter()
            .flat_map(|ext| ext.methods.iter().cloned())
            .collect();
        for (name, type_args) in &class_insts_sorted {
            let def = match program.classes.iter().find(|c| {
                &c.name == name && c.type_params.len() == type_args.len() && !c.type_params.is_empty()
            }) {
                Some(d) => d,
                None => continue,
            };
            let subst: HashMap<_, _> = def.type_params.iter().cloned()
                .zip(type_args.iter().cloned()).collect();
            let mangled_name = mangle_name(name, type_args);
            let dot_prefix = format!("{}.", name);
            for f in &extend_method_snapshot {
                if !f.name.starts_with(&dot_prefix) {
                    continue;
                }
                let new_name = format!("{}.{}", mangled_name, &f.name[dot_prefix.len()..]);
                if program.functions.iter().any(|g| g.name == new_name)
                    || specialized_extend_methods.iter().any(|g| g.name == new_name)
                {
                    continue;
                }
                let params: Vec<Param> = f.params.iter().map(|p| {
                    // 隐式 this 接收者：Struct("Pair") → Struct("Pair$Int64")。
                    let ty = if p.name == "this" {
                        match &p.ty {
                            Type::Struct(n, _) if n == name => Type::Struct(mangled_name.clone(), vec![]),
                            other => substitute_type(other, &subst),
                        }
                    } else {
                        substitute_type(&p.ty, &subst)
                    };
                    Param {
                        name: p.name.clone(),
                        ty,
                        default: p.default.as_ref().map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                        variadic: p.variadic,
                        is_named: p.is_named,
                        is_inout: p.is_inout,
                    }
                }).collect();
                // w88c（D7）：带方法级类型参数（`func mapped<U>`）的 extend 方法**不**生成
                // 仅做类级代入的中间版本 `Wrap$Int64.mapped`——它的方法级 U 仍未代入，
                // 体内 `f(this.v)` 的实参 class 级 T 已变 Int64（i64）而 U 仍按 i32
                // 占位，生成 `call_indirect (i32,i64)->i32` + i64 存储 → 非法 wasm。
                // 具体实例由下方按 method_insts 合成的 `Wrap$Int64.mapped$Int64` 提供；
                // 泛型模板 `Wrap.mapped` 仍由 extend 原样保留（自洽可编译）。
                if f.type_params.is_empty() {
                    specialized_extend_methods.push(Function {
                        is_unsafe: f.is_unsafe,
                        is_mut: f.is_mut,
                        is_c_func: f.is_c_func,
                        is_const: f.is_const,
                        visibility: f.visibility.clone(),
                        name: new_name,
                        type_params: vec![],
                        constraints: vec![],
                        params,
                        return_type: f.return_type.as_ref().map(|t| substitute_type(t, &subst)),
                        throws: f.throws.clone(),
                        body: f.body.iter().cloned()
                            .map(|s| substitute_stmt(s, &subst, &rewrites))
                            .collect(),
                        extern_import: None,
                    });
                }
                // w74a（D3）：extend 方法自身带方法级类型参数（`func map2<U>`）时，
                // 上面的类级特化把方法级 `U` 原样留空（type_params 清空、体内仍是
                // `Box<U>`/`(T)->U`），构造出的对象类型实参未绑定 → 调用点拿到指针
                // 垃圾。这里按 collect_method_insts 收集的方法级实参（`map2<String>`
                // 已在 substitute_expr 中改名为 `map2$String`）为每个组合合成
                // `Box$Int64.map2$String`，class 级 T 与方法级 U 同时代入，命名与
                // class 自身方法级特化（w72c）一致。
                if !f.type_params.is_empty() {
                    let short = f.name.rsplit('.').next().unwrap_or(f.name.as_str()).to_string();
                    let mut matches: Vec<&Vec<Type>> = method_insts.iter()
                        .filter(|(n, ta)| n == &short && ta.len() == f.type_params.len())
                        .map(|(_, ta)| ta)
                        .collect();
                    matches.sort_by_cached_key(|ta| {
                        ta.iter().map(type_mangle_suffix).collect::<Vec<_>>().join("$")
                    });
                    matches.dedup();
                    for margs in matches {
                        let mut subst2 = subst.clone();
                        for (tp, ta) in f.type_params.iter().zip(margs.iter()) {
                            subst2.insert(tp.clone(), ta.clone());
                        }
                        let suffix = method_mangled_short(&short, margs);
                        let new_name2 = format!("{}.{}", mangled_name, suffix);
                        if program.functions.iter().any(|g| g.name == new_name2)
                            || specialized_extend_methods.iter().any(|g| g.name == new_name2)
                        {
                            continue;
                        }
                        let params2: Vec<Param> = f.params.iter().map(|p| {
                            let ty = if p.name == "this" {
                                match &p.ty {
                                    Type::Struct(n, _) if n == name => {
                                        Type::Struct(mangled_name.clone(), vec![])
                                    }
                                    other => substitute_type(other, &subst2),
                                }
                            } else {
                                substitute_type(&p.ty, &subst2)
                            };
                            Param {
                                name: p.name.clone(),
                                ty,
                                default: p.default.as_ref()
                                    .map(|d| substitute_expr(d.clone(), &subst2, &rewrites)),
                                variadic: p.variadic,
                                is_named: p.is_named,
                                is_inout: p.is_inout,
                            }
                        }).collect();
                        specialized_extend_methods.push(Function {
                            is_unsafe: f.is_unsafe,
                            is_mut: f.is_mut,
                            is_c_func: f.is_c_func,
                            is_const: f.is_const,
                            visibility: f.visibility.clone(),
                            name: new_name2,
                            type_params: vec![],
                            constraints: vec![],
                            params: params2,
                            return_type: f.return_type.as_ref()
                                .map(|t| substitute_type(t, &subst2)),
                            throws: f.throws.clone(),
                            body: f.body.iter().cloned()
                                .map(|s| substitute_stmt(s, &subst2, &rewrites))
                                .collect(),
                            extern_import: None,
                        });
                    }
                }
            }
        }
        program.functions.extend(specialized_extend_methods);
    }

    // w67c（D9）：内建泛型容器 `Array<T>` 上的 extend 方法特化。
    //
    // `extend<T> Array<T> { func sumWhere(): T { … this[i] … } }` 的 `this` 在
    // 泛型形态下没有元素类型信息，调用点（receiver 为 `Array<X>`）解析不到具体
    // 实现而落到 Nop（读 0）。这里按程序中出现的 `Array<X>` 元素类型 X 复制
    // 扩展方法为 `Array$X.method`，`this` 具体化为 `Type::Array(X)`，使体内
    // 下标/运算符按 X 派发。
    {
        let mut elems: Vec<Type> = collect_array_elem_types(program)
            .into_iter()
            .collect();
        elems.sort_by_cached_key(|t| mangle_name("Array", std::slice::from_ref(t)));
        let ext_snapshot: Vec<(String, Vec<Type>, Function)> = program
            .extends
            .iter()
            .filter(|e| e.target_type == "Array" && !e.type_args.is_empty())
            .flat_map(|e| {
                e.methods
                    .iter()
                    .cloned()
                    .map(|f| (e.target_type.clone(), e.type_args.clone(), f))
            })
            .collect();
        let mut specialized_builtin: Vec<Function> = Vec::new();
        for elem in &elems {
            for (target, targs, f) in &ext_snapshot {
                // 扩展形参名（parser 记录为 Struct("T") 或 TypeParam("T")）。
                let pname = match targs.first() {
                    Some(Type::Struct(n, a)) if a.is_empty() => n.clone(),
                    Some(Type::TypeParam(n)) => n.clone(),
                    _ => continue,
                };
                let dot_prefix = format!("{}.", target);
                if !f.name.starts_with(&dot_prefix) {
                    continue;
                }
                let mangled_name = mangle_name(target, std::slice::from_ref(elem));
                let new_name = format!("{}.{}", mangled_name, &f.name[dot_prefix.len()..]);
                if program.functions.iter().any(|g| g.name == new_name)
                    || specialized_builtin.iter().any(|g| g.name == new_name)
                {
                    continue;
                }
                let mut subst: HashMap<String, Type> = HashMap::new();
                subst.insert(pname, elem.clone());
                let params: Vec<Param> = f
                    .params
                    .iter()
                    .map(|p| {
                        let ty = if p.name == "this" {
                            Type::Array(Box::new(elem.clone()))
                        } else {
                            substitute_type(&p.ty, &subst)
                        };
                        Param {
                            name: p.name.clone(),
                            ty,
                            default: p
                                .default
                                .as_ref()
                                .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                            variadic: p.variadic,
                            is_named: p.is_named,
                            is_inout: p.is_inout,
                        }
                    })
                    .collect();
                specialized_builtin.push(Function {
                    is_unsafe: f.is_unsafe,
                    is_mut: f.is_mut,
                    is_c_func: f.is_c_func,
                    is_const: f.is_const,
                    visibility: f.visibility.clone(),
                    name: new_name,
                    type_params: vec![],
                    constraints: vec![],
                    params,
                    return_type: f.return_type.as_ref().map(|t| substitute_type(t, &subst)),
                    throws: f.throws.clone(),
                    body: f
                        .body
                        .iter()
                        .cloned()
                        .map(|s| substitute_stmt(s, &subst, &rewrites))
                        .collect(),
                    extern_import: None,
                });
            }
        }
        program.functions.extend(specialized_builtin);
    }

    // w190a：内建泛型枚举 `Option<T>` / `Result<T,E>` 上的 extend 方法特化。
    // 与 w67c 的 Array<T> 同理：泛型模板的 `this` 无载荷类型，体内 `this?.size`
    // 等可选链成员无法按载荷派发（落裸 Field 读 0）。按出现过的具体载荷类型
    // 复制为 `Option$<T>.method` / `Result$<T>$<E>.method`，`this` 具体化为
    // `Type::Option(..)` / `Type::Result(..)`，供调用点优先解析。
    {
        let (opt_payloads, res_payloads) = collect_option_result_insts(program);
        let mut opts: Vec<Type> = opt_payloads.into_iter().collect();
        opts.sort_by_cached_key(type_mangle_suffix);
        let mut ress: Vec<(Type, Type)> = res_payloads.into_iter().collect();
        ress.sort_by_cached_key(|(a, b)| {
            format!("{}_{}", type_mangle_suffix(a), type_mangle_suffix(b))
        });
        let ext_snapshot: Vec<(String, Vec<Type>, Function)> = program
            .extends
            .iter()
            .filter(|e| {
                (e.target_type == "Option" || e.target_type == "Result")
                    && !e.type_args.is_empty()
            })
            .flat_map(|e| {
                e.methods
                    .iter()
                    .cloned()
                    .map(|f| (e.target_type.clone(), e.type_args.clone(), f))
            })
            .collect();
        let mut specialized_builtin: Vec<Function> = Vec::new();
        for (target, targs, f) in &ext_snapshot {
            // 方法级泛型（`func m<U>`）不在本臂特化范围内（保持泛型模板）。
            if !f.type_params.is_empty() {
                continue;
            }
            let tps: Vec<String> = targs
                .iter()
                .filter_map(|t| match t {
                    Type::Struct(n, a) if a.is_empty() => Some(n.clone()),
                    Type::TypeParam(n) => Some(n.clone()),
                    _ => None,
                })
                .collect();
            let dot_prefix = format!("{}.", target);
            if !f.name.starts_with(&dot_prefix) || tps.len() != targs.len() {
                continue;
            }
            let short = &f.name[dot_prefix.len()..];
            let insts: Vec<Vec<Type>> = if target == "Option" {
                if tps.len() != 1 {
                    continue;
                }
                opts.iter().map(|t| vec![t.clone()]).collect()
            } else {
                if tps.len() != 2 {
                    continue;
                }
                ress.iter().map(|(a, b)| vec![a.clone(), b.clone()]).collect()
            };
            for inst in insts {
                let mangled_name = mangle_name(target, &inst);
                let new_name = format!("{}.{}", mangled_name, short);
                if program.functions.iter().any(|g| g.name == new_name)
                    || specialized_builtin.iter().any(|g| g.name == new_name)
                {
                    continue;
                }
                let subst: HashMap<String, Type> =
                    tps.iter().cloned().zip(inst.iter().cloned()).collect();
                let this_ty = if target == "Option" {
                    Type::Option(Box::new(inst[0].clone()))
                } else {
                    Type::Result(
                        Box::new(inst[0].clone()),
                        Box::new(inst[1].clone()),
                    )
                };
                let params: Vec<Param> = f
                    .params
                    .iter()
                    .map(|p| {
                        let ty = if p.name == "this" {
                            this_ty.clone()
                        } else {
                            substitute_type(&p.ty, &subst)
                        };
                        Param {
                            name: p.name.clone(),
                            ty,
                            default: p
                                .default
                                .as_ref()
                                .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                            variadic: p.variadic,
                            is_named: p.is_named,
                            is_inout: p.is_inout,
                        }
                    })
                    .collect();
                specialized_builtin.push(Function {
                    is_unsafe: f.is_unsafe,
                    is_mut: f.is_mut,
                    is_c_func: f.is_c_func,
                    is_const: f.is_const,
                    visibility: f.visibility.clone(),
                    name: new_name,
                    type_params: vec![],
                    constraints: vec![],
                    params,
                    return_type: f.return_type.as_ref().map(|t| substitute_type(t, &subst)),
                    throws: f.throws.clone(),
                    body: f
                        .body
                        .iter()
                        .cloned()
                        .map(|s| substitute_stmt(s, &subst, &rewrites))
                        .collect(),
                    extern_import: None,
                });
            }
        }
        program.functions.extend(specialized_builtin);
    }

    // 泛型函数单态化（支持特化：若已存在同名非泛型函数，则优先使用）
    let mut new_functions = Vec::new();
    for (name, type_args) in &func_insts_sorted {
        let mangled_name = mangle_name(name, type_args);

        // 泛型特化检查：若程序中已存在名为 mangled_name 的非泛型函数，跳过生成
        let has_specialization = program
            .functions
            .iter()
            .any(|f| f.name == mangled_name && f.type_params.is_empty());
        if has_specialization {
            // 已有特化实现，直接使用
            continue;
        }

        let def = program
            .functions
            .iter()
            .find(|f| {
                &f.name == name
                    && f.type_params.len() == type_args.len()
                    && f.extern_import.is_none()
            })
            .expect("泛型函数定义未找到");
        let subst: HashMap<_, _> = def
            .type_params
            .iter()
            .cloned()
            .zip(type_args.iter().cloned())
            .collect();

        let params: Vec<Param> = def
            .params
            .iter()
            .map(|p| Param {
                name: p.name.clone(),
                ty: substitute_type(&p.ty, &subst),
                default: p
                    .default
                    .as_ref()
                    .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                variadic: p.variadic,
                is_named: p.is_named,
                is_inout: p.is_inout,
            })
            .collect();
        let return_type = def.return_type.as_ref().map(|t| substitute_type(t, &subst));
        let body: Vec<Stmt> = def
            .body
            .iter()
            .cloned()
            .map(|s| substitute_stmt(s, &subst, &rewrites))
            .collect();

        new_functions.push(Function {
            is_unsafe: false,
            is_mut: false,
            is_c_func: false,
            is_const: false,
            visibility: def.visibility.clone(),
            name: mangled_name,
            type_params: vec![],
            constraints: vec![],
            params,
            return_type,
            throws: def.throws.clone(),
            body,
            extern_import: None,
        });
    }
    program.functions.append(&mut new_functions);

    // w216a：非泛型目标类型上的 extend 方法级泛型成员单态化。
    // `extend Int64 { func printIntAndArg<T>(a: T) { ... } }` 的方法级实例
    // （调用点已由 method_renames 改名为 `printIntAndArg$String`）此前从未合成
    // 实体函数，调用点解析不到 → lowering 落 Nop（generic_function.md #5：输出
    // 为空）。为每个被调用的 (短名, 类型实参) 组合合成
    // `Owner.name$Args`（Owner 为 extend 的目标类型）。泛型目标的 extend 已由
    // 上方类级特化处理，这里只覆盖 `ext.type_params.is_empty()` 的目标。
    {
        let mut emitted: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut ext_insts: Vec<Function> = Vec::new();
        for ext in &program.extends {
            if !ext.type_params.is_empty() {
                continue;
            }
            for f in &ext.methods {
                if f.type_params.is_empty() {
                    continue;
                }
                let short = f.name.rsplit('.').next().unwrap_or(f.name.as_str()).to_string();
                let Some((owner, _)) = f.name.rsplit_once('.') else { continue; };
                for (mname, margs) in &method_insts {
                    if mname != &short
                        || margs.len() != f.type_params.len()
                        || margs.iter().any(contains_type_param)
                    {
                        continue;
                    }
                    let new_name =
                        format!("{}.{}", owner, method_mangled_short(&short, margs));
                    if !emitted.insert(new_name.clone())
                        || program.functions.iter().any(|g| g.name == new_name)
                    {
                        continue;
                    }
                    let subst: HashMap<String, Type> = f
                        .type_params
                        .iter()
                        .cloned()
                        .zip(margs.iter().cloned())
                        .collect();
                    let params: Vec<Param> = f
                        .params
                        .iter()
                        .map(|p| Param {
                            name: p.name.clone(),
                            ty: substitute_type(&p.ty, &subst),
                            default: p
                                .default
                                .as_ref()
                                .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                            variadic: p.variadic,
                            is_named: p.is_named,
                            is_inout: p.is_inout,
                        })
                        .collect();
                    ext_insts.push(Function {
                        is_unsafe: f.is_unsafe,
                        is_mut: f.is_mut,
                        is_c_func: f.is_c_func,
                        is_const: f.is_const,
                        visibility: f.visibility.clone(),
                        name: new_name,
                        type_params: vec![],
                        constraints: vec![],
                        params,
                        return_type: f.return_type.as_ref().map(|t| substitute_type(t, &subst)),
                        throws: f.throws.clone(),
                        body: f
                            .body
                            .iter()
                            .cloned()
                            .map(|s| substitute_stmt(s, &subst, &rewrites))
                            .collect(),
                        extern_import: None,
                    });
                }
            }
        }
        program.functions.extend(ext_insts);
    }

    // w120b：接口静态泛型方法按调用点类型实参单态化。非泛型接口上的
    // `static func id<T>(x: T): T` 此前被 lower 的 interface_default_funcs 以
    // `type_params.is_empty()` 过滤，从不生成任何实体；调用点 `I.id<Int64>(7)`
    // 解析不到 `I.id$Int64` 而输出零值。这里复用 `Name$Args` 单态命名，为每个
    // 收集到的方法实例合成顶级函数 `I.id$Int64`（无 this，形参/返回/体按方法级
    // 类型实参代入）。显式/隐式调用点由 method_renames 或 lowering 的实例推断
    // 解析到它。
    {
        let mut iface_static_insts: Vec<Function> = Vec::new();
        for (mname, margs) in &method_insts {
            for it in &program.interfaces {
                if !it.type_params.is_empty() {
                    continue;
                }
                for m in &it.methods {
                    if !m.is_static
                        || m.type_params.is_empty()
                        || m.name != *mname
                        || m.type_params.len() != margs.len()
                    {
                        continue;
                    }
                    let Some(body) = &m.default_body else {
                        continue;
                    };
                    let fname = format!("{}.{}", it.name, method_mangled_short(&m.name, margs));
                    if program.functions.iter().any(|f| f.name == fname)
                        || iface_static_insts.iter().any(|f| f.name == fname)
                    {
                        continue;
                    }
                    let subst: HashMap<String, Type> = m
                        .type_params
                        .iter()
                        .cloned()
                        .zip(margs.iter().cloned())
                        .collect();
                    // 以当前重写表特化（而非空 RewriteMap）：体内对其它接口静态
                    // 泛型方法的调用（`I.id<T>` / 裸 `id<T>`）在此一并改名为
                    // `id$Int64`，让 lowering 按接口静态上下文解析。
                    let params: Vec<Param> = m
                        .params
                        .iter()
                        .map(|p| Param {
                            name: p.name.clone(),
                            ty: substitute_type(&p.ty, &subst),
                            default: p
                                .default
                                .as_ref()
                                .map(|d| substitute_expr(d.clone(), &subst, &rewrites)),
                            variadic: p.variadic,
                            is_named: p.is_named,
                            is_inout: p.is_inout,
                        })
                        .collect();
                    let return_type = m.return_type.as_ref().map(|t| substitute_type(t, &subst));
                    let body: Vec<Stmt> = body
                        .iter()
                        .cloned()
                        .map(|s| substitute_stmt(s, &subst, &rewrites))
                        .collect();
                    iface_static_insts.push(Function {
                        is_unsafe: false,
                        is_mut: false,
                        is_c_func: false,
                        is_const: m.is_const,
                        visibility: crate::ast::Visibility::Public,
                        name: fname,
                        type_params: vec![],
                        constraints: vec![],
                        params,
                        return_type,
                        throws: None,
                        body,
                        extern_import: None,
                    });
                }
            }
        }
        program.functions.extend(iface_static_insts);
    }

    // P3.2: 移除已特化的泛型函数原始定义，避免 codegen 编译含 TypeParam 的重复代码
    // 未特化的泛型函数保留（可能有未推断的调用点）
    let specialized_names: HashSet<String> = func_insts.iter().map(|(n, _)| n.clone()).collect();
    program.functions.retain(|f| {
        f.type_params.is_empty()
            || f.extern_import.is_some()
            || !specialized_names.contains(&f.name)
    });

    // w147a：局部泛型函数单态化（须在最终 `substitute_stmt` 改写**之前**：该
    // 改写会清空未命中 func_rewrites 的显式类型实参，使 Var 实参的局部泛型调用
    // 失去可推断信息）。
    for func in program.functions.iter_mut() {
        if func.extern_import.is_some() {
            continue;
        }
        specialize_local_generics_in_stmts(&mut func.body, &rewrites);
    }
    for func in &mut program.functions {
        if func.extern_import.is_some() {
            continue;
        }
        let subst = HashMap::new();
        let mut new_body = Vec::new();
        for stmt in std::mem::take(&mut func.body) {
            new_body.push(substitute_stmt(stmt, &subst, &rewrites));
        }
        func.body = new_body;
    }

    // w147a：类/扩展/接口方法体内的局部泛型函数单态化（在下方类方法体最终
    // `substitute_stmt` 改写之前运行，理由同 program.functions）。
    for c in program.classes.iter_mut() {
        for m in c.methods.iter_mut() {
            specialize_local_generics_in_stmts(&mut m.func.body, &rewrites);
        }
        if let Some(i) = c.init.as_mut() {
            specialize_local_generics_in_stmts(&mut i.body, &rewrites);
        }
        for i in c.inits.iter_mut() {
            specialize_local_generics_in_stmts(&mut i.body, &rewrites);
        }
        if let Some(d) = c.deinit.as_mut() {
            specialize_local_generics_in_stmts(d, &rewrites);
        }
        if let Some(s) = c.static_init.as_mut() {
            specialize_local_generics_in_stmts(s, &rewrites);
        }
    }
    for ext in program.extends.iter_mut() {
        for m in ext.methods.iter_mut() {
            specialize_local_generics_in_stmts(&mut m.body, &rewrites);
        }
    }
    for it in program.interfaces.iter_mut() {
        for m in it.methods.iter_mut() {
            if let Some(b) = m.default_body.as_mut() {
                specialize_local_generics_in_stmts(b, &rewrites);
            }
        }
    }

    // w75b（项 5）：非泛型类/扩展方法体内的泛型构造/调用按单态化重写表改名
    // （`PublicGeneric<Float32>(1.5)` → `PublicGeneric$Float32(1.5)`）。此前这些
    // 成员体只做方法调用改名（下方 method_only 段），构造仍指向泛型模板名，
    // 使载荷按未实例化类型处理（Float32 被截断为 Int64）。对已特化的泛型实例
    // 方法体重复代入是幂等的（名字已修饰、type_args 已清空）。
    {
        let empty = HashMap::new();
        let sub_body = |body: &mut Vec<Stmt>| {
            let taken = std::mem::take(body);
            *body = taken
                .into_iter()
                .map(|s| substitute_stmt(s, &empty, &rewrites))
                .collect();
        };
        for c in program.classes.iter_mut() {
            if !c.type_params.is_empty() {
                continue;
            }
            for m in c.methods.iter_mut() {
                sub_body(&mut m.func.body);
            }
            if let Some(i) = c.init.as_mut() {
                sub_body(&mut i.body);
            }
            for i in c.inits.iter_mut() {
                sub_body(&mut i.body);
            }
            if let Some(d) = c.deinit.as_mut() {
                sub_body(d);
            }
            if let Some(s) = c.static_init.as_mut() {
                sub_body(s);
            }
            for f in c.fields.iter_mut() {
                if let Some(d) = f.default.take() {
                    f.default = Some(substitute_expr(d, &empty, &rewrites));
                }
            }
        }
        for ext in program.extends.iter_mut() {
            for m in ext.methods.iter_mut() {
                sub_body(&mut m.body);
            }
        }
    }

    // w72c：类/扩展方法体内的显式泛型方法调用改名。非泛型类的普通方法不经过
    // 类级特化流程，故在此统一改名（仅改方法调用，不动构造/函数调用，避免对
    // 既有已完成 lowering 布局的二次改写；对已特化方法体重复代入是幂等的）。
    if !rewrites.method_renames.is_empty() {
        let method_only = RewriteMap {
            func_rewrites: HashMap::new(),
            struct_rewrites: HashMap::new(),
            struct_pattern_rewrites: HashMap::new(),
            method_renames: rewrites.method_renames.clone(),
            bare_static_renames: rewrites.bare_static_renames.clone(),
            iface_prefix_names: rewrites.iface_prefix_names.clone(),
            generic_fn_defs: HashMap::new(),
        };
        let empty = HashMap::new();
        let sub_body = |body: &mut Vec<Stmt>| {
            let taken = std::mem::take(body);
            *body = taken
                .into_iter()
                .map(|s| substitute_stmt(s, &empty, &method_only))
                .collect();
        };
        for c in program.classes.iter_mut() {
            for m in c.methods.iter_mut() {
                sub_body(&mut m.func.body);
            }
            if let Some(i) = c.init.as_mut() {
                sub_body(&mut i.body);
            }
            for i in c.inits.iter_mut() {
                sub_body(&mut i.body);
            }
            if let Some(d) = c.deinit.as_mut() {
                sub_body(d);
            }
            if let Some(s) = c.static_init.as_mut() {
                sub_body(s);
            }
        }
        for ext in program.extends.iter_mut() {
            for m in ext.methods.iter_mut() {
                sub_body(&mut m.body);
            }
        }
    }

    // w91c-fix：非泛型具体子类的 extends 指向已实例化泛型父类时，重写为特化名。
    // 单态化的 extends 重写（w60c）只覆盖「特化子类副本」；具体子类（如
    // `C <: B<Int64>`）未被特化循环处理，extends 仍指向模板 B——三态构造模型
    // 的委派目标与形参类型都会落到模板（v: TypeParam），运行期丢参（b68_g01
    // C(5)→A(0)）。按本类 supertype_args 中的实参求特化父名，且特化父类
    // 确实存在时才改写（父类未实例化则维持模板，保持旧行为）。
    {
        let insts: std::collections::HashSet<(String, Vec<Type>)> =
            class_insts.iter().cloned().collect();
        let _ = &insts;
        let spec_parent_names: std::collections::HashSet<String> = program
            .classes
            .iter()
            .filter(|p| p.type_params.is_empty())
            .map(|p| p.name.clone())
            .collect();
        for c in program.classes.iter_mut() {
            if !c.type_params.is_empty() {
                continue;
            }
            let mut new_extends: Option<String> = None;
            for (n, args) in &c.supertype_args {
                if c.extends.as_ref() == Some(n) && !args.is_empty() {
                    let mangled = mangle_name(n, args);
                    if spec_parent_names.contains(&mangled) {
                        new_extends = Some(mangled);
                    }
                    break;
                }
            }
            if let Some(m) = new_extends {
                c.extends = Some(m);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{AssignTarget, Expr, Param, Stmt, StructDef, Type, Visibility};

    #[test]
    fn test_type_mangle_suffix_basic() {
        assert_eq!(type_mangle_suffix(&Type::Int8), "Int8");
        assert_eq!(type_mangle_suffix(&Type::Int16), "Int16");
        assert_eq!(type_mangle_suffix(&Type::Int32), "Int32");
        assert_eq!(type_mangle_suffix(&Type::Int64), "Int64");
        assert_eq!(type_mangle_suffix(&Type::UInt8), "UInt8");
        assert_eq!(type_mangle_suffix(&Type::UInt16), "UInt16");
        assert_eq!(type_mangle_suffix(&Type::UInt32), "UInt32");
        assert_eq!(type_mangle_suffix(&Type::UInt64), "UInt64");
        assert_eq!(type_mangle_suffix(&Type::Float32), "Float32");
        assert_eq!(type_mangle_suffix(&Type::Float64), "Float64");
        assert_eq!(type_mangle_suffix(&Type::Bool), "Bool");
        assert_eq!(type_mangle_suffix(&Type::Rune), "Rune");
        assert_eq!(type_mangle_suffix(&Type::Unit), "Unit");
        assert_eq!(type_mangle_suffix(&Type::String), "String");
        assert_eq!(type_mangle_suffix(&Type::Range), "Range");
    }

    /// w93a(NF13)：泛型类特化后，隐式接收者 `this` 的类型应改写为特化类名，
    /// 使函数类型字段的静态形参类型能按具体实参（T=Int64）解析，而非停留
    /// 在未代入的 TypeParam（→ i32 占位 → call_indirect 签名失配）。
    #[test]
    fn test_w93a_specialize_this_param_ty() {
        // 泛型模板接收者：Struct("Box", []) → 特化名。
        assert_eq!(
            specialize_this_param_ty(
                "this",
                Type::Struct("Box".to_string(), vec![]),
                "Box",
                "Box$Int64"
            ),
            Type::Struct("Box$Int64".to_string(), vec![])
        );
        // 普通形参不受影响。
        assert_eq!(
            specialize_this_param_ty("a", Type::Int64, "Box", "Box$Int64"),
            Type::Int64
        );
        // 非泛型类（orig == mangled）保持不变。
        assert_eq!(
            specialize_this_param_ty(
                "this",
                Type::Struct("C".to_string(), vec![]),
                "C",
                "C"
            ),
            Type::Struct("C".to_string(), vec![])
        );
    }

    #[test]
    fn test_type_mangle_suffix_compound() {
        assert_eq!(
            type_mangle_suffix(&Type::Array(Box::new(Type::Int64))),
            "Array_Int64"
        );
        assert_eq!(
            type_mangle_suffix(&Type::Tuple(vec![Type::Int64, Type::Float64])),
            "Tuple_Int64_Float64"
        );
        assert_eq!(
            type_mangle_suffix(&Type::Struct("Foo".to_string(), vec![])),
            "Foo"
        );
        assert_eq!(
            type_mangle_suffix(&Type::Struct(
                "Pair".to_string(),
                vec![Type::Int64, Type::String]
            )),
            "Pair_Int64_String"
        );
        assert_eq!(
            type_mangle_suffix(&Type::Option(Box::new(Type::Int64))),
            "Option_Int64"
        );
        assert_eq!(
            type_mangle_suffix(&Type::Result(Box::new(Type::Int64), Box::new(Type::String))),
            "Result_Int64_String"
        );
        assert_eq!(
            type_mangle_suffix(&Type::Function {
                params: vec![Type::Int64],
                ret: Box::new(Some(Type::Bool)),
            }),
            "Fn_Int64_Bool"
        );
        assert_eq!(type_mangle_suffix(&Type::TypeParam("T".to_string())), "T");
    }

    #[test]
    fn test_mangle_name() {
        assert_eq!(mangle_name("foo", &[Type::Int64]), "foo$Int64");
        assert_eq!(
            mangle_name("bar", &[Type::Int64, Type::String]),
            "bar$Int64$String"
        );
        assert_eq!(mangle_name("baz", &[]), "baz$_");
    }

    #[test]
    fn test_substitute_constructor_type_args_w62b() {
        // w62b：泛型函数体内的 `Box<T>(x)` 在 T=String 特化后应改写成
        // 具体特化 `Box$String`（类型实参先代入再查重写表，D7）。
        let mut struct_rewrites = HashMap::new();
        struct_rewrites.insert(
            ("Box".to_string(), vec![Type::String]),
            "Box$String".to_string(),
        );
        let rewrites = RewriteMap {
            func_rewrites: HashMap::new(),
            struct_rewrites,
            struct_pattern_rewrites: HashMap::new(),
            method_renames: HashMap::new(),
        bare_static_renames: HashMap::new(),
        iface_prefix_names: HashSet::new(),
        generic_fn_defs: HashMap::new(),
        };
        let mut subst = HashMap::new();
        subst.insert("T".to_string(), Type::String);
        let expr = Expr::ConstructorCall {
            name: "Box".to_string(),
            type_args: Some(vec![Type::TypeParam("T".to_string())]),
            args: vec![Expr::Var("x".to_string())],
            named_args: vec![],
        };
        match substitute_expr(expr, &subst, &rewrites) {
            Expr::ConstructorCall { name, type_args, .. } => {
                assert_eq!(name, "Box$String");
                // w76a：特化名的同时保留代入后的具体类型实参（供静态类型解析
                // 泛型接收者的类级实参，见 D1/D5），不再清空为 None。
                assert_eq!(type_args, Some(vec![Type::String]));
            }
            _ => panic!("应保持 ConstructorCall"),
        }
    }

    /// w77b：赋值目标（下标）内嵌的泛型构造同样按单态化改写表改名。
    /// 此前 `Assign` 只替换 value，`m[K<Int64>(1)] = v` 的键构造保持模板名，
    /// 按无 RTTI 头的模板布局构造，导致 HashMap 查表恒不等（运行期错值）。
    #[test]
    fn test_w77b_assign_target_ctor_substituted() {
        let mut struct_rewrites = HashMap::new();
        struct_rewrites.insert(
            ("K".to_string(), vec![Type::Int64]),
            "K$Int64".to_string(),
        );
        let rewrites = RewriteMap {
            func_rewrites: HashMap::new(),
            struct_rewrites,
            struct_pattern_rewrites: HashMap::new(),
            method_renames: HashMap::new(),
        bare_static_renames: HashMap::new(),
        iface_prefix_names: HashSet::new(),
        generic_fn_defs: HashMap::new(),
        };
        let subst = HashMap::new();
        let stmt = Stmt::Assign {
            target: AssignTarget::Index {
                array: "m".to_string(),
                index: Box::new(Expr::ConstructorCall {
                    name: "K".to_string(),
                    type_args: Some(vec![Type::Int64]),
                    args: vec![Expr::Integer(1)],
                    named_args: vec![],
                }),
            },
            value: Expr::Integer(111),
        };
        match substitute_stmt(stmt, &subst, &rewrites) {
            Stmt::Assign { target: AssignTarget::Index { index, .. }, .. } => match *index {
                Expr::ConstructorCall { name, type_args, .. } => {
                    assert_eq!(name, "K$Int64");
                    assert_eq!(type_args, Some(vec![Type::Int64]));
                }
                other => panic!("下标应保持构造调用，实得 {:?}", other),
            },
            _ => panic!("应保持 Assign/Index"),
        }
    }

    #[test]
    fn test_monomorphize_empty_program() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        assert!(program.functions.is_empty());
    }

    /// 解析源码为 Program（测试辅助）。
    fn parse_program_w75b(src: &str) -> Program {
        let lexer = crate::lexer::Lexer::new(src);
        let tokens: Result<Vec<_>, _> = lexer.collect();
        let tokens = tokens.expect("词法分析应成功");
        crate::parser::Parser::new(tokens)
            .with_source(src)
            .parse_program()
            .expect("语法分析应成功")
    }

    #[test]
    fn test_w88d_collect_bare_generic_method_call() {
        // w88d(D2)：类内裸调用「方法级泛型方法」`show<Int64>(7)` 应收集为
        // (short=show, [Int64]) 实例，使 monomorph 生成 `C.show$Int64`；此前只
        // 收集 Expr::MethodCall，裸 Expr::Call 不收 → 调用点降级为空串。
        let program = parse_program_w75b(
            r#"
class C {
    func show<U>(x: U): String where U <: ToString { return "[" + x.toString() + "]" }
    func go(): String { return show<Int64>(7) }
}
main() { let c = C()
    println(c.go()) }
"#,
        );
        let insts = collect_method_insts(&program);
        assert!(
            insts
                .iter()
                .any(|(n, a)| n == "show" && a == &vec![Type::Int64]),
            "裸调用 show<Int64> 未被 collect_method_insts 收集: {:?}",
            insts
        );
    }

    /// w75b（项 4/5）：非泛型类方法体内的泛型构造驱动实例化并改名；泛型方法的
    /// 隐式类型实参（λ 体推断）生成 `map$Int64` 特化。
    #[test]
    fn test_w75b_class_body_ctor_and_implicit_method_args() {
        let mut program = parse_program_w75b(
            "class PublicGeneric<T> {\n\
                 let v: T\n\
                 init(v: T) { this.v = v }\n\
                 func get(): T { return v }\n\
             }\n\
             class Maker {\n\
                 static func make(): PublicGeneric<Float32> {\n\
                     return PublicGeneric<Float32>(1.5)\n\
                 }\n\
             }\n\
             interface Box<T> {\n\
                 func get(): T\n\
                 func map<U>(f: (T) -> U): Box<U>\n\
             }\n\
             class GenBox<T> <: Box<T> {\n\
                 let v: T\n\
                 init(v: T) { this.v = v }\n\
                 public func get(): T { return v }\n\
                 public func map<U>(f: (T) -> U): Box<U> {\n\
                     return GenBox<U>(f(v))\n\
                 }\n\
             }\n\
             func useIt(b: Box<String>) {\n\
                 let n = b.map { s => s.size }\n\
                 println(n)\n\
             }\n\
             main() { useIt(GenBox<String>(\"a\")) }\n",
        );
        monomorphize_program(&mut program);
        let names: Vec<String> = program.classes.iter().map(|c| c.name.clone()).collect();
        // 项 5：类静态方法体内的构造实例被收集并生成特化类
        assert!(names.contains(&"PublicGeneric$Float32".to_string()), "classes={:?}", names);
        // 项 5：该构造已在方法体内改名（否则构造落回泛型模板）
        let maker = program.classes.iter().find(|c| c.name == "Maker").expect("Maker 缺失");
        let body = format!("{:?}", maker.methods[0].func.body);
        assert!(body.contains("PublicGeneric$Float32"), "body={}", body);
        // 项 4：λ 体推断出的 map$Int64 特化方法已生成
        let gb = program.classes.iter().find(|c| c.name == "GenBox$String").expect("GenBox$String 缺失");
        assert!(
            gb.methods.iter().any(|m| {
                m.func.name.rsplit('.').next().unwrap_or("") == "map$Int64"
            }),
            "methods={:?}",
            gb.methods.iter().map(|m| m.func.name.clone()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_monomorphize_no_generics() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: crate::ast::Visibility::default(),
                name: "main".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![Stmt::Return(Some(Expr::Integer(42)))],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        assert_eq!(program.functions.len(), 1);
    }

    #[test]
    fn test_generic_extend_method_specialized() {
        // w65b D1：`extend<T> Pair<T>` 的方法应随 Pair<Int64> 实例化，生成
        // `Pair$Int64.swapped`（此前停留在泛型 `Pair.swapped`，返回垃圾）。
        let mut program = crate::pipeline::parse_source(
            "class Pair<T> {\n\
             \x20   let a: T\n    let b: T\n    init(a: T, b: T) { this.a = a; this.b = b }\n}\n\
             extend<T> Pair<T> {\n    func swapped(): Pair<T> { return Pair<T>(b, a) }\n}\n\
             main(): Int64 { let p = Pair<Int64>(1, 2); let q = p.swapped(); return 0 }\n",
        )
        .unwrap();
        monomorphize_program(&mut program);
        let names: Vec<&String> = program.functions.iter().map(|f| &f.name).collect();
        assert!(
            names.iter().any(|n| n.as_str() == "Pair$Int64.swapped"),
            "应生成 Pair$Int64.swapped，实际函数名={:?}",
            names
        );
    }

    #[test]
    fn test_w88c_generic_extend_implicit_lambda_method_level() {
        // w88c（D7）：泛型扩展中的泛型方法**隐式**（无显式 `<U>`）由 λ 返回类型
        // 推断方法级实参，应生成 `Wrap$Int64.mapped$Int64`；且不应再生成仅类级
        // 代入、方法级 U 未代入的非法中间版本 `Wrap$Int64.mapped`（其体内
        // `f(this.v)` 会产出 i32/i64 失配的非法 wasm）。
        let mut program = crate::pipeline::parse_source(
            "class Wrap<T> {\n    var v: T\n    init(v: T) { this.v = v }\n}\n\
             extend<T> Wrap<T> {\n    func get2(): T { this.v }\n    func mapped<U>(f: (T) -> U): Wrap<U> { Wrap<U>(f(this.v)) }\n}\n\
             main(): Int64 {\n    let w = Wrap<Int64>(7)\n    let w2 = w.mapped({ x: Int64 => x * 2 })\n    return w2.get2()\n}\n",
        )
        .unwrap();
        monomorphize_program(&mut program);
        let names: Vec<&String> = program.functions.iter().map(|f| &f.name).collect();
        assert!(
            names.iter().any(|n| n.as_str() == "Wrap$Int64.mapped$Int64"),
            "应生成 Wrap$Int64.mapped$Int64，实际={:?}",
            names
        );
        assert!(
            !names.iter().any(|n| n.as_str() == "Wrap$Int64.mapped"),
            "不应生成方法级 U 未代入的中间版本，实际={:?}",
            names
        );
    }

    #[test]
    fn test_w74a_generic_extend_method_level_specialized() {
        // w74a（D3）：`extend<T> Box<T> { func map2<U> }` 的方法级类型实参
        // 应随 `map2<String>` 调用点特化为 `Box$Int64.map2$String`，体内
        // `Box<U>` 代入为 `Box<String>`，并实例化 Box$String（供布局表使用）。
        let mut program = crate::pipeline::parse_source(
            "class Box<T> {\n    let v: T\n    init(v: T) { this.v = v }\n}\n\
             extend<T> Box<T> {\n    func map2<U>(f: (T) -> U): Box<U> { return Box<U>(f(v)) }\n}\n\
             main(): Int64 {\n    let b = Box<Int64>(7)\n    let c = b.map2<String>({ x => \"v\" + x.toString() })\n    return 0\n}\n",
        )
        .unwrap();
        monomorphize_program(&mut program);
        let f = program
            .functions
            .iter()
            .find(|f| f.name == "Box$Int64.map2$String")
            .unwrap_or_else(|| panic!(
                "应生成 Box$Int64.map2$String，实际={:?}",
                program.functions.iter().map(|f| f.name.clone()).collect::<Vec<_>>()
            ));
        assert_eq!(
            f.return_type,
            Some(Type::Struct("Box".to_string(), vec![Type::String])),
            "返回类型应为 Box<String>"
        );
        // Box$String 必须被实例化（否则字段布局退回模板 TypeParam(T)）。
        assert!(
            program.classes.iter().any(|c| c.name == "Box$String"),
            "应实例化 Box$String，实际类={:?}",
            program.classes.iter().map(|c| c.name.clone()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_generic_array_extend_specialized() {
        // w67c（D9）：`extend<T> Array<T>` 的方法应按元素类型生成
        // `Array$Acc.sumWhere`，`this` 具体化为 `Array(Acc)`（供下标按元素布局读取）。
        let mut program = crate::pipeline::parse_source(
            "interface Addable<T> { operator func +(o: T): T }\n\
             class Acc <: Addable<Acc> {\n    var v: Int64\n    init(v: Int64) { this.v = v }\n    public operator func +(o: Acc): Acc { return Acc(v + o.v) }\n}\n\
             extend<T> Array<T> where T <: Addable<T> {\n    func sumWhere(): T {\n        var acc = this[0]\n        for (i in 1..this.size) { acc = acc + this[i] }\n        return acc\n    }\n}\n\
             main(): Int64 { let xs: Array<Acc> = [Acc(1)]; return xs.sumWhere().v }\n",
        )
        .unwrap();
        monomorphize_program(&mut program);
        let f = program
            .functions
            .iter()
            .find(|f| f.name == "Array$Acc.sumWhere")
            .unwrap_or_else(|| panic!("应生成 Array$Acc.sumWhere，实际={:?}",
                program.functions.iter().map(|f| f.name.clone()).collect::<Vec<_>>()));
        assert_eq!(
            f.params.first().map(|p| p.ty.clone()),
            Some(Type::Array(Box::new(Type::Struct("Acc".to_string(), vec![]))))
        );
        assert_eq!(f.return_type, Some(Type::Struct("Acc".to_string(), vec![])));
    }

    #[test]
    fn test_monomorphize_generic_function_multi_type_params() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: Visibility::default(),
                    name: "pair".to_string(),
                    type_params: vec!["T".to_string(), "U".to_string()],
                    constraints: vec![],
                    params: vec![
                        Param {
                            name: "a".to_string(),
                            ty: Type::TypeParam("T".to_string()),
                            default: None,
                            variadic: false,
                            is_named: false,
                            is_inout: false,
                        },
                        Param {
                            name: "b".to_string(),
                            ty: Type::TypeParam("U".to_string()),
                            default: None,
                            variadic: false,
                            is_named: false,
                            is_inout: false,
                        },
                    ],
                    return_type: Some(Type::Tuple(vec![
                        Type::TypeParam("T".to_string()),
                        Type::TypeParam("U".to_string()),
                    ])),
                    throws: None,
                    body: vec![Stmt::Return(Some(Expr::Tuple(vec![
                        Expr::Var("a".to_string()),
                        Expr::Var("b".to_string()),
                    ])))],
                    extern_import: None,
                },
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: Visibility::default(),
                    name: "main".to_string(),
                    type_params: vec![],
                    constraints: vec![],
                    params: vec![],
                    return_type: Some(Type::Int64),
                    throws: None,
                    body: vec![
                        Stmt::Expr(Expr::Call {
                            name: "pair".to_string(),
                            type_args: Some(vec![Type::Int64, Type::String]),
                            args: vec![Expr::Integer(1), Expr::String("hi".to_string())],
                            named_args: vec![],
                        }),
                        Stmt::Return(Some(Expr::Integer(0))),
                    ],
                    extern_import: None,
                },
            ],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let mangled = mangle_name("pair", &[Type::Int64, Type::String]);
        assert!(
            program.functions.iter().any(|f| f.name == mangled),
            "expected monomorphized pair$Int64$String"
        );
    }

    #[test]
    fn test_monomorphize_struct_with_generic_params() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![StructDef {
                decl_order: 0,
                visibility: Visibility::default(),
                name: "Pair".to_string(),
                type_params: vec!["T".to_string(), "U".to_string()],
                constraints: vec![],
                fields: vec![
                    crate::ast::FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                        name: "first".to_string(),
                        ty: Type::TypeParam("T".to_string()),
                        default: None,
                        is_mut: true,
                        decl_kw: true,
                    },
                    crate::ast::FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                        name: "second".to_string(),
                        ty: Type::TypeParam("U".to_string()),
                        default: None,
                        is_mut: true,
                        decl_kw: true,
                    },
                ],
            
            inits: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],

has_primary_ctor: false,

primary_ctor_visibility: crate::ast::Visibility::Internal,
is_c: false,
}],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "main".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![Stmt::Return(Some(Expr::StructInit {
                    name: "Pair".to_string(),
                    type_args: Some(vec![Type::Int64, Type::String]),
                    fields: vec![
                        ("first".to_string(), Expr::Integer(1)),
                        ("second".to_string(), Expr::String("x".to_string())),
                    ],
                }))],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let mangled = mangle_name("Pair", &[Type::Int64, Type::String]);
        assert!(
            program.structs.iter().any(|s| s.name == mangled),
            "expected monomorphized Pair$Int64$String struct"
        );
    }

    #[test]
    fn test_w58c_specializes_generic_struct_methods() {
        // Pair<T> 的成员函数被 lift 为顶级函数 "Pair.first"（隐式 this 形参）。
        // 单态化后应生成 "Pair$String.first"，且返回类型中的 T（某些 AST 路径
        // 会解析成 Struct("T")）应被替换为 String。
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![StructDef {
                decl_order: 0,
                visibility: Visibility::default(),
                name: "Pair".to_string(),
                type_params: vec!["T".to_string()],
                constraints: vec![],
                fields: vec![crate::ast::FieldDef {
                    is_const: true,
                    is_static: false,
                    visibility: crate::ast::Visibility::Public,
                    name: "a".to_string(),
                    ty: Type::TypeParam("T".to_string()),
                    default: None,
                    is_mut: false,
                    decl_kw: true,
                }],
                inits: vec![],
                primary_ctor_params: vec![],
                primary_ctor_member_flags: vec![],
                has_primary_ctor: false,
                primary_ctor_visibility: crate::ast::Visibility::Internal,
                is_c: false,
            }],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: Visibility::default(),
                    name: "Pair.first".to_string(),
                    type_params: vec![],
                    constraints: vec![],
                    params: vec![Param {
                        name: "this".to_string(),
                        ty: Type::Struct(
                            "Pair".to_string(),
                            vec![Type::TypeParam("T".to_string())],
                        ),
                        default: None,
                        variadic: false,
                        is_named: false,
                        is_inout: false,
                    }],
                    return_type: Some(Type::Struct("T".to_string(), vec![])),
                    throws: None,
                    body: vec![Stmt::Return(Some(Expr::Var("a".to_string())))],
                    extern_import: None,
                },
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: Visibility::default(),
                    name: "main".to_string(),
                    type_params: vec![],
                    constraints: vec![],
                    params: vec![],
                    return_type: Some(Type::Int64),
                    throws: None,
                    body: vec![Stmt::Expr(Expr::StructInit {
                        name: "Pair".to_string(),
                        type_args: Some(vec![Type::String]),
                        fields: vec![("a".to_string(), Expr::String("x".to_string()))],
                    })],
                    extern_import: None,
                },
            ],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let m = program.functions.iter()
            .find(|f| f.name == "Pair$String.first")
            .expect("expected specialized struct method Pair$String.first");
        assert_eq!(m.return_type, Some(Type::String));
        assert_eq!(m.params.len(), 1);
        assert_eq!(m.params[0].ty, Type::Struct("Pair".to_string(), vec![Type::String]));
    }

    #[test]
    fn test_monomorphize_nested_generics() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![StructDef {
                decl_order: 0,
                visibility: Visibility::default(),
                name: "Pair".to_string(),
                type_params: vec!["A".to_string(), "B".to_string()],
                constraints: vec![],
                fields: vec![
                    crate::ast::FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                        name: "x".to_string(),
                        ty: Type::TypeParam("A".to_string()),
                        default: None,
                        is_mut: true,
                        decl_kw: true,
                    },
                    crate::ast::FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                        name: "y".to_string(),
                        ty: Type::TypeParam("B".to_string()),
                        default: None,
                        is_mut: true,
                        decl_kw: true,
                    },
                ],
            
            inits: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],

has_primary_ctor: false,

primary_ctor_visibility: crate::ast::Visibility::Internal,
is_c: false,
}],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "main".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![Param {
                    name: "arr".to_string(),
                    ty: Type::Array(Box::new(Type::Struct(
                        "Pair".to_string(),
                        vec![Type::Int64, Type::String],
                    ))),
                    default: None,
                    variadic: false,
                    is_named: false,
                    is_inout: false,
                }],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![Stmt::Return(Some(Expr::Integer(0)))],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let pair_mangled = mangle_name("Pair", &[Type::Int64, Type::String]);
        assert!(
            program.structs.iter().any(|s| s.name == pair_mangled),
            "expected Pair<Int64,String> from Array<Pair<Int64,String>> param"
        );
    }

    #[test]
    fn test_monomorphize_pass_through_no_instantiations() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![StructDef {
                decl_order: 0,
                visibility: Visibility::default(),
                name: "Point".to_string(),
                type_params: vec![],
                constraints: vec![],
                fields: vec![crate::ast::FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                    name: "x".to_string(),
                    ty: Type::Int64,
                    default: None,
                    is_mut: true,
                    decl_kw: true,
                }],
            
            inits: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],

has_primary_ctor: false,

primary_ctor_visibility: crate::ast::Visibility::Internal,
is_c: false,
}],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "main".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![Stmt::Return(Some(Expr::StructInit {
                    name: "Point".to_string(),
                    type_args: None,
                    fields: vec![("x".to_string(), Expr::Integer(0))],
                }))],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        let orig_struct_count = program.structs.len();
        let orig_func_count = program.functions.len();
        monomorphize_program(&mut program);
        assert_eq!(program.structs.len(), orig_struct_count);
        assert_eq!(program.functions.len(), orig_func_count);
    }

    #[test]
    fn test_monomorphize_generic_func_multi_call_sites() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: Visibility::default(),
                    name: "id".to_string(),
                    type_params: vec!["T".to_string()],
                    constraints: vec![],
                    params: vec![Param {
                        name: "x".to_string(),
                        ty: Type::TypeParam("T".to_string()),
                        default: None,
                        variadic: false,
                        is_named: false,
                        is_inout: false,
                    }],
                    return_type: Some(Type::TypeParam("T".to_string())),
                    throws: None,
                    body: vec![Stmt::Return(Some(Expr::Var("x".to_string())))],
                    extern_import: None,
                },
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: Visibility::default(),
                    name: "main".to_string(),
                    type_params: vec![],
                    constraints: vec![],
                    params: vec![],
                    return_type: Some(Type::Int64),
                    throws: None,
                    body: vec![
                        Stmt::Expr(Expr::Call {
                            name: "id".to_string(),
                            type_args: Some(vec![Type::Int64]),
                            args: vec![Expr::Integer(1)],
                            named_args: vec![],
                        }),
                        Stmt::Expr(Expr::Call {
                            name: "id".to_string(),
                            type_args: Some(vec![Type::String]),
                            args: vec![Expr::String("hi".to_string())],
                            named_args: vec![],
                        }),
                        Stmt::Return(Some(Expr::Integer(0))),
                    ],
                    extern_import: None,
                },
            ],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let i64_mangled = mangle_name("id", &[Type::Int64]);
        let str_mangled = mangle_name("id", &[Type::String]);
        assert!(program.functions.iter().any(|f| f.name == i64_mangled));
        assert!(program.functions.iter().any(|f| f.name == str_mangled));
    }

    #[test]
    fn test_monomorphize_generic_struct_as_param() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![StructDef {
                decl_order: 0,
                visibility: Visibility::default(),
                name: "Box".to_string(),
                type_params: vec!["T".to_string()],
                constraints: vec![],
                fields: vec![crate::ast::FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                    name: "value".to_string(),
                    ty: Type::TypeParam("T".to_string()),
                    default: None,
                    is_mut: true,
                    decl_kw: true,
                }],
            
            inits: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],

has_primary_ctor: false,

primary_ctor_visibility: crate::ast::Visibility::Internal,
is_c: false,
}],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "get".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![Param {
                    name: "b".to_string(),
                    ty: Type::Struct("Box".to_string(), vec![Type::Int64]),
                    default: None,
                    variadic: false,
                    is_named: false,
                    is_inout: false,
                }],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![Stmt::Return(Some(Expr::Field {
                    object: Box::new(Expr::Var("b".to_string())),
                    field: "value".to_string(),
                }))],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let box_mangled = mangle_name("Box", &[Type::Int64]);
        assert!(program.structs.iter().any(|s| s.name == box_mangled));
    }

    #[test]
    fn test_monomorphize_generic_class_with_methods() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![
                ClassDef {
                    decl_order: 0,
                    visibility: Visibility::default(),
                    name: "Wrapper".to_string(),
                    type_params: vec!["T".to_string()],
                    constraints: vec![],
                    is_abstract: false,
                    is_sealed: false,
                    is_open: false,
                    has_decl_attr: false,
                    extends: None,
                    implements: vec![],
                    supertype_args: vec![],
                    fields: vec![crate::ast::FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                        name: "data".to_string(),
                        ty: Type::TypeParam("T".to_string()),
                        default: None,
                        is_mut: true,
                        decl_kw: true,
                    }],
                    init: Some(InitDef {
                        is_const: false,
                        visibility: crate::ast::Visibility::Internal,
                        params: vec![crate::ast::Param {
                            name: "d".to_string(),
                            ty: Type::TypeParam("T".to_string()),
                            default: None,
                            variadic: false,
                            is_named: false,
                            is_inout: false,
                        }],
                        body: vec![Stmt::Assign {
                            target: crate::ast::AssignTarget::Field {
                                object: "this".to_string(),
                                field: "data".to_string(),
                            },
                            value: Expr::Var("d".to_string()),
                        }],
                        member_param_flags: vec![false],
                        member_param_vis: Vec::new(),
                        member_param_mut: Vec::new(),
                    }),
                    deinit: None,
                    static_init: None,
                    methods: vec![crate::ast::ClassMethod {
                        override_: false,
                        has_override_kw: false,
                        is_static: false,
                        is_open: false,
                        is_abstract: false,
                        has_body: true,
                        is_prop_mut: false,
                        is_const: false,
                        func: Function {
                            is_unsafe: false,
                            is_mut: false,
                            is_c_func: false,
                            is_const: false,
                            visibility: Visibility::default(),
                            name: "Wrapper.get".to_string(),
                            type_params: vec![],
                            constraints: vec![],
                            params: vec![crate::ast::Param {
                                name: "self".to_string(),
                                ty: Type::Struct("Wrapper".to_string(), vec![Type::TypeParam("T".to_string())]),
                                default: None,
                                variadic: false,
                                is_named: false,
                                is_inout: false,
                            }],
                            return_type: Some(Type::TypeParam("T".to_string())),
                            throws: None,
                            body: vec![Stmt::Return(Some(Expr::Var("data".to_string())))],
                            extern_import: None,
                        },
                    }],
                    inits: vec![],
                    primary_ctor_params: vec![],
                    primary_ctor_member_flags: vec![],
                },
            ],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "main".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![
                    Stmt::Let {
                        pattern: crate::ast::Pattern::Binding("w".to_string()),
                        ty: Some(Type::Struct("Wrapper".to_string(), vec![Type::Int64])),
                        value: Expr::ConstructorCall {
                            name: "Wrapper".to_string(),
                            type_args: Some(vec![Type::Int64]),
                            args: vec![Expr::Integer(42)],
                            named_args: vec![],
                        },
                    },
                    Stmt::Return(Some(Expr::MethodCall {
                        object: Box::new(Expr::Var("w".to_string())),
                        method: "get".to_string(),
                        args: vec![],
                        named_args: vec![],
                        type_args: None,
                        optional: false,
                    })),
                ],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let wrapper_mangled = mangle_name("Wrapper", &[Type::Int64]);
        assert!(program.classes.iter().any(|c| c.name == wrapper_mangled));
    }

    #[test]
    fn test_w60c_instantiates_generic_base_and_relinks_parent() {
        // w60c：仅实例化子类 B<Int64> 时，须补全父类 A<Int64> 的实例化，并把
        // B$Int64 的 extends 重写为 A$Int64，使继承方法解析到特化父方法。
        let make_class = |name: &str, is_open: bool, extends: Option<&str>,
                          super_args: Vec<(String, Vec<Type>)>,
                          methods: Vec<crate::ast::ClassMethod>| ClassDef {
                              decl_order: 0,
            visibility: Visibility::default(),
            name: name.to_string(),
            type_params: vec!["T".to_string()],
            constraints: vec![],
            is_abstract: false,
            is_sealed: false,
            is_open,
            has_decl_attr: false,
            extends: extends.map(|s| s.to_string()),
            implements: vec![],
            supertype_args: super_args,
            fields: vec![],
            init: None,
            deinit: None,
            static_init: None,
            methods,
            inits: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],
        };
        let get_method = crate::ast::ClassMethod {
            override_: false,
            has_override_kw: false,
            is_static: false,
            is_open: false,
            is_abstract: false,
            has_body: true,
            is_prop_mut: false,
            is_const: false,
            func: Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "A.get".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![Param {
                    name: "self".to_string(),
                    ty: Type::Struct("A".to_string(), vec![Type::TypeParam("T".to_string())]),
                    default: None,
                    variadic: false,
                    is_named: false,
                    is_inout: false,
                }],
                return_type: Some(Type::TypeParam("T".to_string())),
                throws: None,
                body: vec![Stmt::Return(Some(Expr::Integer(0)))],
                extern_import: None,
            },
        };
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![
                make_class("A", true, None, vec![], vec![get_method]),
                make_class(
                    "B",
                    false,
                    Some("A"),
                    vec![("A".to_string(), vec![Type::TypeParam("T".to_string())])],
                    vec![],
                ),
            ],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "main".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![Stmt::Let {
                    pattern: crate::ast::Pattern::Binding("b".to_string()),
                    ty: Some(Type::Struct("B".to_string(), vec![Type::Int64])),
                    value: Expr::ConstructorCall {
                        name: "B".to_string(),
                        type_args: Some(vec![Type::Int64]),
                        args: vec![Expr::Integer(5)],
                        named_args: vec![],
                    },
                }],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let a_m = mangle_name("A", &[Type::Int64]);
        let b_m = mangle_name("B", &[Type::Int64]);
        let a_cls = program
            .classes
            .iter()
            .find(|c| c.name == a_m)
            .unwrap_or_else(|| panic!("应补全父类实例化 {}", a_m));
        assert!(
            a_cls.methods.iter().any(|m| m.func.name == format!("{}.get", a_m)),
            "父类特化后应生成 {} 方法，实际: {:?}",
            format!("{}.get", a_m),
            a_cls.methods.iter().map(|m| m.func.name.clone()).collect::<Vec<_>>()
        );
        let b_cls = program
            .classes
            .iter()
            .find(|c| c.name == b_m)
            .unwrap_or_else(|| panic!("应实例化子类 {}", b_m));
        assert_eq!(
            b_cls.extends.as_deref(),
            Some(a_m.as_str()),
            "B$Int64.extends 应重写为特化父类名"
        );
    }

    #[test]
    fn test_monomorphize_array_of_pair() {        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![StructDef {
                decl_order: 0,
                visibility: Visibility::default(),
                name: "Pair".to_string(),
                type_params: vec!["A".to_string(), "B".to_string()],
                constraints: vec![],
                fields: vec![
                    crate::ast::FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                        name: "a".to_string(),
                        ty: Type::TypeParam("A".to_string()),
                        default: None,
                        is_mut: true,
                        decl_kw: true,
                    },
                    crate::ast::FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                        name: "b".to_string(),
                        ty: Type::TypeParam("B".to_string()),
                        default: None,
                        is_mut: true,
                        decl_kw: true,
                    },
                ],
            
            inits: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],

has_primary_ctor: false,

primary_ctor_visibility: crate::ast::Visibility::Internal,
is_c: false,
}],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "main".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![Param {
                    name: "arr".to_string(),
                    ty: Type::Array(Box::new(Type::Struct(
                        "Pair".to_string(),
                        vec![Type::Int64, Type::String],
                    ))),
                    default: None,
                    variadic: false,
                    is_named: false,
                    is_inout: false,
                }],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![Stmt::Return(Some(Expr::Integer(0)))],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let pair_mangled = mangle_name("Pair", &[Type::Int64, Type::String]);
        assert!(program.structs.iter().any(|s| s.name == pair_mangled));
    }

    #[test]
    fn test_monomorphize_type_param_in_return() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: Visibility::default(),
                    name: "wrap".to_string(),
                    type_params: vec!["T".to_string()],
                    constraints: vec![],
                    params: vec![Param {
                        name: "x".to_string(),
                        ty: Type::TypeParam("T".to_string()),
                        default: None,
                        variadic: false,
                        is_named: false,
                        is_inout: false,
                    }],
                    return_type: Some(Type::Option(Box::new(Type::TypeParam("T".to_string())))),
                    throws: None,
                    body: vec![Stmt::Return(Some(Expr::Some(Box::new(Expr::Var("x".to_string())))))],
                    extern_import: None,
                },
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: Visibility::default(),
                    name: "main".to_string(),
                    type_params: vec![],
                    constraints: vec![],
                    params: vec![],
                    return_type: Some(Type::Int64),
                    throws: None,
                    body: vec![
                        Stmt::Let {
                            pattern: crate::ast::Pattern::Binding("o".to_string()),
                            ty: None,
                            value: Expr::Call {
                                name: "wrap".to_string(),
                                type_args: Some(vec![Type::Int64]),
                                args: vec![Expr::Integer(7)],
                                named_args: vec![],
                            },
                        },
                        Stmt::Return(Some(Expr::Integer(0))),
                    ],
                    extern_import: None,
                },
            ],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let wrap_mangled = mangle_name("wrap", &[Type::Int64]);
        assert!(program.functions.iter().any(|f| f.name == wrap_mangled));
    }

    #[test]
    fn test_monomorphize_generic_enum() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![],
            enums: vec![
                EnumDef {
                    visibility: Visibility::default(),
                    name: "Maybe".to_string(),
                    type_params: vec!["T".to_string()],
                    constraints: vec![],
                    variants: vec![
                        EnumVariant {
                            name: "Just".to_string(),
                            payload: Some(Type::TypeParam("T".to_string())),
                        },
                        EnumVariant {
                            name: "Nothing".to_string(),
                            payload: None,
                        },
                    ],
                    props: vec![],
                    derives_equatable: false,
                },
            ],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "unwrap".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![Param {
                    name: "m".to_string(),
                    ty: Type::Struct("Maybe".to_string(), vec![Type::Int64]),
                    default: None,
                    variadic: false,
                    is_named: false,
                    is_inout: false,
                }],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![Stmt::Return(Some(Expr::Integer(0)))],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let maybe_mangled = mangle_name("Maybe", &[Type::Int64]);
        assert!(program.enums.iter().any(|e| e.name == maybe_mangled));
    }

    #[test]
    fn test_monomorphize_inferred_type_args() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: Visibility::default(),
                    name: "id".to_string(),
                    type_params: vec!["T".to_string()],
                    constraints: vec![],
                    params: vec![Param {
                        name: "x".to_string(),
                        ty: Type::TypeParam("T".to_string()),
                        default: None,
                        variadic: false,
                        is_named: false,
                        is_inout: false,
                    }],
                    return_type: Some(Type::TypeParam("T".to_string())),
                    throws: None,
                    body: vec![Stmt::Return(Some(Expr::Var("x".to_string())))],
                    extern_import: None,
                },
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: Visibility::default(),
                    name: "main".to_string(),
                    type_params: vec![],
                    constraints: vec![],
                    params: vec![],
                    return_type: Some(Type::Int64),
                    throws: None,
                    body: vec![
                        Stmt::Let {
                            pattern: crate::ast::Pattern::Binding("a".to_string()),
                            ty: None,
                            value: Expr::Call {
                                name: "id".to_string(),
                                type_args: None,
                                args: vec![Expr::Integer(42)],
                                named_args: vec![],
                            },
                        },
                        Stmt::Return(Some(Expr::Var("a".to_string()))),
                    ],
                    extern_import: None,
                },
            ],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let id_mangled = mangle_name("id", &[Type::Int64]);
        assert!(program.functions.iter().any(|f| f.name == id_mangled));
    }

    #[test]
    fn test_monomorphize_multiple_struct_instances() {
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![StructDef {
                decl_order: 0,
                visibility: Visibility::default(),
                name: "Cell".to_string(),
                type_params: vec!["T".to_string()],
                constraints: vec![],
                fields: vec![crate::ast::FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                    name: "v".to_string(),
                    ty: Type::TypeParam("T".to_string()),
                    default: None,
                    is_mut: true,
                    decl_kw: true,
                }],
            
            inits: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],

has_primary_ctor: false,

primary_ctor_visibility: crate::ast::Visibility::Internal,
is_c: false,
}],
            interfaces: vec![],
            classes: vec![],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "main".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![
                    Stmt::Expr(Expr::StructInit {
                        name: "Cell".to_string(),
                        type_args: Some(vec![Type::Int64]),
                        fields: vec![("v".to_string(), Expr::Integer(1))],
                    }),
                    Stmt::Expr(Expr::StructInit {
                        name: "Cell".to_string(),
                        type_args: Some(vec![Type::String]),
                        fields: vec![("v".to_string(), Expr::String("x".to_string()))],
                    }),
                    Stmt::Return(Some(Expr::Integer(0))),
                ],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let cell_i64 = mangle_name("Cell", &[Type::Int64]);
        let cell_str = mangle_name("Cell", &[Type::String]);
        assert!(program.structs.iter().any(|s| s.name == cell_i64));
        assert!(program.structs.iter().any(|s| s.name == cell_str));
    }

    #[test]
    fn test_w72c_generic_method_specialization() {
        // w72c：泛型方法 `map<U>` 按调用点类型实参单态化为 `GenBox$Int64.map$Int64`，
        // 签名/返回类型代入 U；原 free-U 泛型方法不保留；调用点方法名改写并清空
        // type_args。
        let map_method = crate::ast::ClassMethod {
            override_: false,
            has_override_kw: false,
            is_static: false,
            is_open: false,
            is_abstract: false,
            has_body: true,
            is_prop_mut: false,
            is_const: false,
            func: Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::Public,
                name: "GenBox.map".to_string(),
                type_params: vec!["U".to_string()],
                constraints: vec![],
                params: vec![
                    crate::ast::Param {
                        name: "this".to_string(),
                        ty: Type::Struct("GenBox".to_string(), vec![Type::TypeParam("T".into())]),
                        default: None,
                        variadic: false,
                        is_named: false,
                        is_inout: false,
                    },
                    crate::ast::Param {
                        name: "f".to_string(),
                        ty: Type::Function {
                            params: vec![Type::TypeParam("T".into())],
                            ret: Box::new(Some(Type::TypeParam("U".into()))),
                        },
                        default: None,
                        variadic: false,
                        is_named: false,
                        is_inout: false,
                    },
                ],
                return_type: Some(Type::Struct(
                    "GenBox".to_string(),
                    vec![Type::TypeParam("U".into())],
                )),
                throws: None,
                body: vec![Stmt::Return(Some(Expr::ConstructorCall {
                    name: "GenBox".to_string(),
                    type_args: Some(vec![Type::TypeParam("U".into())]),
                    args: vec![],
                    named_args: vec![],
                }))],
                extern_import: None,
            },
        };
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![ClassDef {
                decl_order: 0,
                visibility: Visibility::default(),
                name: "GenBox".to_string(),
                type_params: vec!["T".to_string()],
                constraints: vec![],
                is_abstract: false,
                is_sealed: false,
                is_open: false,
                has_decl_attr: false,
                extends: None,
                implements: vec![],
                supertype_args: vec![],
                fields: vec![],
                init: None,
                deinit: None,
                static_init: None,
                methods: vec![map_method],
                inits: vec![],
                primary_ctor_params: vec![],
                primary_ctor_member_flags: vec![],
            }],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "main".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![
                    Stmt::Let {
                        pattern: crate::ast::Pattern::Binding("b".to_string()),
                        ty: Some(Type::Struct("GenBox".to_string(), vec![Type::Int64])),
                        value: Expr::ConstructorCall {
                            name: "GenBox".to_string(),
                            type_args: Some(vec![Type::Int64]),
                            args: vec![Expr::Integer(10)],
                            named_args: vec![],
                        },
                    },
                    Stmt::Let {
                        pattern: crate::ast::Pattern::Binding("c".to_string()),
                        ty: None,
                        value: Expr::MethodCall {
                            object: Box::new(Expr::Var("b".to_string())),
                            method: "map".to_string(),
                            args: vec![Expr::Lambda {
                                params: vec![("x".to_string(), Type::Int64)],
                                param_annotated: vec![true],
                                return_type: None,
                                parenthesized: false,
                                body: Box::new(Expr::Var("x".to_string())),
                            }],
                            named_args: vec![],
                            type_args: Some(vec![Type::Int64]),
                            optional: false,
                        },
                    },
                    Stmt::Return(Some(Expr::Integer(0))),
                ],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);

        let genbox_i64 = mangle_name("GenBox", &[Type::Int64]);
        let cls = program
            .classes
            .iter()
            .find(|c| c.name == genbox_i64)
            .expect("expected specialized class GenBox$Int64");
        let spec_name = format!("{}.map$Int64", genbox_i64);
        let spec = cls
            .methods
            .iter()
            .find(|m| m.func.name == spec_name)
            .expect("expected specialized method GenBox$Int64.map$Int64");
        assert!(spec.func.type_params.is_empty(), "type params must be substituted");
        assert_eq!(
            spec.func.return_type,
            Some(Type::Struct("GenBox".to_string(), vec![Type::Int64])),
            "return type Box<U> must be substituted to Box<Int64>"
        );
        // free-U 泛型方法原形不应残留（否则 lowering 生成非法 wasm）
        assert!(
            !cls.methods.iter().any(|m| m.func.name == format!("{}.map", genbox_i64)),
            "generic free-U method must not remain"
        );

        // 调用点改写为 map$Int64 且清空 type_args
        let main = program.functions.iter().find(|f| f.name == "main").unwrap();
        let mut found = false;
        for s in &main.body {
            s.walk(&mut |e: &Expr| {
                if let Expr::MethodCall { method, type_args, .. } = e {
                    if method == "map$Int64" && type_args.is_none() {
                        found = true;
                    }
                }
            });
        }
        assert!(found, "call site must be rewritten to map$Int64");
    }

    #[test]
    fn test_w76a_nested_implicit_generic_method_instantiation() {
        // w76a（D2）：无显式 `<U>` 的嵌套隐式泛型调用
        // `b.map { x => GenBox<Int64>(x).map { y => y * 10 } }` 必须由 λ 体
        // （AST 深度推断）得出 U = GenBox<Int64>，生成
        // `GenBox$Int64.map$Box_Int64` 与嵌套类实例 `GenBox$Box_Int64` ；
        // 否则 lowering 无从解析内层特化方法（→ 泛型模板 / trap）。
        let map_method = crate::ast::ClassMethod {
            override_: false,
            has_override_kw: false,
            is_static: false,
            is_open: false,
            is_abstract: false,
            has_body: true,
            is_prop_mut: false,
            is_const: false,
            func: Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::Public,
                name: "GenBox.map".to_string(),
                type_params: vec!["U".to_string()],
                constraints: vec![],
                params: vec![
                    crate::ast::Param {
                        name: "this".to_string(),
                        ty: Type::Struct("GenBox".to_string(), vec![Type::TypeParam("T".into())]),
                        default: None,
                        variadic: false,
                        is_named: false,
                        is_inout: false,
                    },
                    crate::ast::Param {
                        name: "f".to_string(),
                        ty: Type::Function {
                            params: vec![Type::TypeParam("T".into())],
                            ret: Box::new(Some(Type::TypeParam("U".into()))),
                        },
                        default: None,
                        variadic: false,
                        is_named: false,
                        is_inout: false,
                    },
                ],
                return_type: Some(Type::Struct(
                    "GenBox".to_string(),
                    vec![Type::TypeParam("U".into())],
                )),
                throws: None,
                body: vec![Stmt::Return(Some(Expr::ConstructorCall {
                    name: "GenBox".to_string(),
                    type_args: Some(vec![Type::TypeParam("U".into())]),
                    args: vec![],
                    named_args: vec![],
                }))],
                extern_import: None,
            },
        };
        let mut program = Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            structs: vec![],
            interfaces: vec![],
            classes: vec![ClassDef {
                decl_order: 0,
                visibility: Visibility::default(),
                name: "GenBox".to_string(),
                type_params: vec!["T".to_string()],
                constraints: vec![],
                is_abstract: false,
                is_sealed: false,
                is_open: false,
                has_decl_attr: false,
                extends: None,
                implements: vec![],
                supertype_args: vec![],
                fields: vec![],
                init: None,
                deinit: None,
                static_init: None,
                methods: vec![map_method],
                inits: vec![],
                primary_ctor_params: vec![],
                primary_ctor_member_flags: vec![],
            }],
            enums: vec![],
            functions: vec![Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: Visibility::default(),
                name: "main".to_string(),
                type_params: vec![],
                constraints: vec![],
                params: vec![],
                return_type: Some(Type::Int64),
                throws: None,
                body: vec![
                    Stmt::Let {
                        pattern: crate::ast::Pattern::Binding("b".to_string()),
                        ty: Some(Type::Struct("GenBox".to_string(), vec![Type::Int64])),
                        value: Expr::ConstructorCall {
                            name: "GenBox".to_string(),
                            type_args: Some(vec![Type::Int64]),
                            args: vec![Expr::Integer(10)],
                            named_args: vec![],
                        },
                    },
                    Stmt::Let {
                        pattern: crate::ast::Pattern::Binding("c".to_string()),
                        ty: None,
                        value: Expr::MethodCall {
                            object: Box::new(Expr::Var("b".to_string())),
                            method: "map".to_string(),
                            args: vec![Expr::Lambda {
                                params: vec![("x".to_string(), Type::TypeParam("T".into()))],
                                param_annotated: vec![false],
                                return_type: None,
                                parenthesized: false,
                                body: Box::new(Expr::MethodCall {
                                    object: Box::new(Expr::ConstructorCall {
                                        name: "GenBox".to_string(),
                                        type_args: Some(vec![Type::Int64]),
                                        args: vec![Expr::Var("x".to_string())],
                                        named_args: vec![],
                                    }),
                                    method: "map".to_string(),
                                    args: vec![Expr::Lambda {
                                        params: vec![("y".to_string(), Type::TypeParam("U".into()))],
                                        param_annotated: vec![false],
                                        return_type: None,
                                        parenthesized: false,
                                        body: Box::new(Expr::Binary {
                                            op: crate::ast::BinOp::Mul,
                                            left: Box::new(Expr::Var("y".to_string())),
                                            right: Box::new(Expr::Integer(10)),
                                        }),
                                    }],
                                    named_args: vec![],
                                    type_args: None,
                                    optional: false,
                                }),
                            }],
                            named_args: vec![],
                            type_args: None,
                            optional: false,
                        },
                    },
                    Stmt::Return(Some(Expr::Integer(0))),
                ],
                extern_import: None,
            }],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        monomorphize_program(&mut program);
        let genbox_i64 = mangle_name("GenBox", &[Type::Int64]);
        let nested_cls = mangle_name(
            "GenBox",
            &[Type::Struct("GenBox".to_string(), vec![Type::Int64])],
        );
        assert!(
            program.classes.iter().any(|c| c.name == nested_cls),
            "nested class instance {} must be generated",
            nested_cls
        );
        let cls = program
            .classes
            .iter()
            .find(|c| c.name == genbox_i64)
            .expect("expected specialized class GenBox$Int64");
        let spec_name = format!(
            "{}.map${}",
            genbox_i64,
            type_mangle_suffix(&Type::Struct("GenBox".to_string(), vec![Type::Int64]))
        );
        assert!(
            cls.methods.iter().any(|m| m.func.name == spec_name),
            "implicit nested map instance {} must be generated",
            spec_name
        );
    }

    #[test]
    fn test_w84b_astwalk_visits_named_args() {
        // w84b(D1)：具名实参中的函数值引用必须被 AstWalk 访问，否则
        // `sort(xs, by: cmpP)` 不会生成 __funcval_cmpP thunk（比较器入口 trap）。
        let expr = Expr::Call {
            name: "sort".to_string(),
            type_args: None,
            args: vec![Expr::Var("xs".to_string())],
            named_args: vec![("by".to_string(), Expr::Var("cmpP".to_string()))],
        };
        let mut seen = Vec::new();
        expr.walk(&mut |e: &Expr| {
            if let Expr::Var(n) = e {
                seen.push(n.clone());
            }
        });
        assert!(seen.iter().any(|n| n == "cmpP"), "named arg 中的函数引用未被访问");
        assert!(seen.iter().any(|n| n == "xs"));
    }

    /// w116a：隐式静态泛型方法调用（`Wrap<String>.wrap(n)`）的实参为变量 /
    /// 内建标量构造（`Int64(5)`）时，方法级类型实参应能由局部类型推断并收集，
    /// 生成 `Wrap$String.wrap$Int64`（此前只认字面量，变量实参漏收集 → 调用点
    /// 落回模板按类级实参误判返回类型）。
    #[test]
    fn test_w116a_implicit_static_generic_var_arg() {
        let src = "\
struct Wrap<T> {
    Wrap(let v: T) {}
    static func wrap<U>(x: U): Wrap<U> { return Wrap<U>(x) }
}
main() {
    let n: Int64 = 4
    let a = Wrap<String>.wrap(n)
    let b = Wrap<String>.wrap(Int64(5))
    let c: (Int64, Option<String>) = (1, Some(\"v\"))
}
";
        let mut program = crate::pipeline::parse_source_ast(src).expect("语法解析应成功");
        monomorphize_program(&mut program);
        assert!(
            program.functions.iter().any(|f| f.name == "Wrap$String.wrap$Int64"),
            "变量/构造转换实参应推断出 wrap$Int64，得到函数: {:?}",
            program.functions.iter().map(|f| f.name.as_str()).filter(|n| n.contains("Wrap")).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_w120b_iface_static_generic_instantiation() {
        let src = "\
interface I {
    static func id<T>(x: T): T { return x }
    static func pick<A, B>(a: A, b: B): B { return b }
    static func twice<T>(x: T): T { return I.id<T>(I.id<T>(x)) }
}
main() {
    println(I.id<Int64>(7))
    println(I.id(\"s\"))
    println(I.pick(1, 2.5))
    println(I.twice<Int64>(3))
}
";
        let mut program = crate::pipeline::parse_source_ast(src).expect("语法解析应成功");
        monomorphize_program(&mut program);
        let names: Vec<&str> = program
            .functions
            .iter()
            .map(|f| f.name.as_str())
            .filter(|n| n.starts_with("I."))
            .collect();
        for want in [
            "I.id$Int64",
            "I.id$String",
            "I.pick$Int64$Float64",
            "I.twice$Int64",
        ] {
            assert!(
                program.functions.iter().any(|f| f.name == want),
                "接口静态泛型方法实例 {} 应被合成，得到: {:?}",
                want,
                names
            );
        }
        let twice = program
            .functions
            .iter()
            .find(|f| f.name == "I.twice$Int64")
            .expect("twice$Int64 应存在");
        let has_inner = std::cell::Cell::new(false);
        for s in &twice.body {
            s.walk(&mut |e: &Expr| {
                if let Expr::MethodCall { method, type_args: None, .. } = e {
                    if method == "id$Int64" {
                        has_inner.set(true);
                    }
                }
            });
        }
        assert!(
            has_inner.get(),
            "twice$Int64 体内的 I.id<T> 应改名为 id$Int64（类型实参由外层代入）"
        );
    }

    /// w121a：泛型接口静态方法的 owner 实例合成（`I<Int64>.id`、
    /// `I<Int64>.twice$String`、继承链 `D<Int64>.id`、实现类 `C.id`）以及
    /// 外层泛型函数代入后的隐式裸调用实例（`func f<T> { I.id(x) }`）。
    #[test]
    fn test_w121a_giface_static_owner_instances() {
        let src = "\
interface I<T> {
    static func id(x: T): T { return x }
    static func twice<U>(x: U): U { return x }
}
interface Base<T> {
    static func make(x: T): T { return x }
}
interface Derived<T> <: Base<T> {}
interface J {
    static func wrap<T>(x: T): T { return x }
}
class C <: I<Int64> {
    public init() {}
}
func f<T>(x: T): T { return I<T>.id(x) }
func g<T>(x: T): T { return J.wrap(x) }
main() {
    println(I<Int64>.id(7))
    println(I<Int64>.twice<String>(\"ab\"))
    println(Derived<Int64>.make(9))
    println(C.id(4))
    println(f(11))
    println(g(12))
}
";
        let mut program = crate::pipeline::parse_source_ast(src).expect("语法解析应成功");
        monomorphize_program(&mut program);
        for want in [
            "I$Int64.id",
            "I$Int64.twice$String",
            "Derived$Int64.make",
            "C.id",
            "J.wrap$Int64",
        ] {
            assert!(
                program.functions.iter().any(|f| f.name == want),
                "w121a 应合成实例 {}，得到: {:?}",
                want,
                program
                    .functions
                    .iter()
                    .map(|f| f.name.as_str())
                    .filter(|n| n.contains('.') || n.contains('$'))
                    .collect::<Vec<_>>()
            );
        }
        // 实例形参/返回已按 owner 类型实参代入（`I$Int64.id(x: Int64): Int64`）。
        let id = program
            .functions
            .iter()
            .find(|f| f.name == "I$Int64.id")
            .expect("I$Int64.id 应存在");
        assert_eq!(id.params.len(), 1);
        assert_eq!(id.params[0].ty, Type::Int64);
        assert_eq!(id.return_type, Some(Type::Int64));
    }

    #[test]
    fn test_w122a_iface_owner_generic_struct_instance() {
        // w122a：接口静态方法 owner 实例（`I<Int64>.make`/实现类 `C.make`）体/
        // 返回中出现的泛型结构体实例必须补入 struct_insts，否则 `Holder$String`
        // 无单态布局，调用点读到泛型模板（字段按 TypeParam 处理）→ 垃圾值。
        let src = "\
struct Holder<T> {
    public let v: T
    public init(v: T) { this.v = v }
}
interface Pair<T> {
    static func make(x: T): Holder<T> { return Holder<T>(x) }
}
class C <: Pair<String> {
    public init() {}
}
main() {
    let h = Pair<String>.make(\"ok\")
    println(h.v)
    let h2 = C.make(\"hi\")
    println(h2.v)
}
";
        let mut program = crate::pipeline::parse_source_ast(src).expect("语法解析应成功");
        monomorphize_program(&mut program);
        let holder_str = mangle_name("Holder", &[Type::String]);
        assert!(
            program.structs.iter().any(|s| s.name == holder_str),
            "w122a 应生成泛型结构体实例 {}，得到: {:?}",
            holder_str,
            program.structs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()
        );
        // owner 实例函数体内的构造已重写为具体单态名（令牌/布局与调用点一致）。
        let mk = program
            .functions
            .iter()
            .find(|f| f.name == "Pair$String.make" || f.name == "C.make")
            .expect("owner 实例函数应合成");
        let mut found = false;
        for st in &mk.body {
            st.walk(&mut |e: &Expr| {
                if let Expr::ConstructorCall { name, .. } = e {
                    if name == &holder_str {
                        found = true;
                    }
                }
            });
        }
        assert!(
            found,
            "{} 体内应构造 {}，实际体: {:?}",
            mk.name, holder_str, mk.body
        );
    }

    /// w128b：约束检查的上界比较取基名（`Comparable<T>` → `Comparable`），
    /// 且 `CType` 标记接口对所有 C 互操作类型视为满足——cjc 1.0.5 对
    /// `class CTypeChecker<T> where T <: CType` 的 Unit/Bool/整数/CPointer 等
    /// 实例化均为合法且无警告，cjwasm 不应产生虚假约束警告。
    #[test]
    fn test_w128b_constraint_bound_base_and_ctype() {
        use crate::ast::TypeConstraint;
        let tc = |param: &str, bounds: &[&str]| TypeConstraint {
            param: param.to_string(),
            bounds: bounds.iter().map(|s| s.to_string()).collect(),
            bound_args: vec![Vec::new(); bounds.len()],
        };
        let empty: HashMap<String, HashSet<String>> = HashMap::new();
        // Comparable<T> 对 Int64 满足。
        let v = check_constraints(&[tc("T", &["Comparable<T>"])], &["T".into()], &[Type::Int64], &empty);
        assert!(v.is_empty(), "Int64 应满足 Comparable<T>: {:?}", v);
        // CType 对 CPointer / Bool 满足。
        let v = check_constraints(
            &[tc("T", &["CType"])],
            &["T".into()],
            &[Type::Struct("CPointer".into(), vec![Type::Int64])],
            &empty,
        );
        assert!(v.is_empty(), "CPointer 应满足 CType: {:?}", v);
        let v = check_constraints(&[tc("T", &["CType"])], &["T".into()], &[Type::Bool], &empty);
        assert!(v.is_empty(), "Bool 应满足 CType: {:?}", v);
        // 真实违例仍应报告（未实现的自定义接口）。
        let v = check_constraints(
            &[tc("T", &["MyIface"])],
            &["T".into()],
            &[Type::Struct("Foo".into(), vec![])],
            &empty,
        );
        assert_eq!(v.len(), 1, "未实现 MyIface 应被报告: {:?}", v);
    }
}



