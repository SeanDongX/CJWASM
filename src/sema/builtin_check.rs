//! w243a：内建类型「未知成员」编译期检查。
//!
//! 背景：对类型明确的接收者调用不存在的成员时，cjc 一律编译期报错；本编译器
//! 此前只对用户自己声明的类/结构体做了这项检查，对数值/Bool/String/Array/
//! Range/Option/Result/元组/枚举等内建类型完全不检查（运行期静默输出 0 或
//! 空洞）。本模块补上这些内建接收者的成员存在性检查。
//!
//! 设计（宁可漏判，不可误判）：
//!   * 成员清单是**超集**：官方 stdlib 扩展/接口成员 + 编译器按名字派发的
//!     全部方法名 + 程序内 `extend`（含注入式前奏）声明的成员 + Any/Object
//!     通用成员 + Any/Object 扩展成员；
//!   * 程序里用户 `extend Int64 { func f() ... }` 添加的成员自动计入；
//!   * 扩展目标是内建类型但实现了本地无法解析的接口（导入包）时，整个类型
//!     暂不启用检查（清单无法认定封闭）；
//!   * 接收者静态类型无法确定（含泛型参数、宏展开、未标注且不可推断的局部
//!     绑定）时放行；
//!   * 宏实参（@On/@Called/@Assert 等）内部一律不检查（mock 方法名不在清单）；
//!   * 用户枚举：本地接口全部可解析时才检查；否则放行。

use std::collections::{HashMap, HashSet};

use super::builtin_members::{stdlib_type_members, COMPILER_MEMBER_NAMES, UNIVERSAL_MEMBERS};
use super::{
    augment_literal_binding_vars, collect_body_bound_names, for_each_fn_body, infer_expr,
    last_name_segment, local_var_types_full, member_base_name, primitive_ty_by_name, walk_expr,
    walk_stmts, SemanticError,
};
use crate::ast::{Expr, Program, Type};

/// 内建类型基名（可启用检查的类型）。返回 None 表示该静态类型不归本检查管。
fn builtin_base(t: &Type) -> Option<&'static str> {
    Some(match t {
        Type::Int8 => "Int8",
        Type::Int16 => "Int16",
        Type::Int32 => "Int32",
        Type::Int64 => "Int64",
        Type::IntNative => "IntNative",
        Type::UInt8 => "UInt8",
        Type::UInt16 => "UInt16",
        Type::UInt32 => "UInt32",
        Type::UInt64 => "UInt64",
        Type::UIntNative => "UIntNative",
        Type::Float16 => "Float16",
        Type::Float32 => "Float32",
        Type::Float64 => "Float64",
        Type::Bool => "Bool",
        Type::Rune => "Rune",
        Type::String => "String",
        Type::Array(_) => "Array",
        Type::VArray(_, _) => "VArray",
        Type::Range => "Range",
        Type::Option(_) => "Option",
        Type::Result(_, _) => "Result",
        Type::Tuple(_) => "Tuple",
        Type::Slice(_) => "Slice",
        Type::Map(_, _) => "Map",
        _ => return None,
    })
}

/// 去掉限定名/泛型实参，取类型基名（`Array<T>` → `Array`、`a.b.Int64` → `Int64`、
/// `(Int64, Int64)` → `Tuple`）。
fn base_name(name: &str) -> String {
    let n = name.trim();
    if n.starts_with('(') {
        return "Tuple".to_string();
    }
    let n = n.rsplit('.').next().unwrap_or(n).trim();
    let n = n.split('<').next().unwrap_or(n).trim();
    let n = n.split('&').next().unwrap_or(n).trim();
    let n = n.split(':').next().unwrap_or(n).trim();
    n.to_string()
}

/// `Struct("Int64", [])` → `Type::Int64` 等：把构造调用/静态访问得到的名义类型
/// 归一为具体内建类型。其它类型原样返回。
fn normalize_type(t: Type) -> Type {
    if let Type::Struct(name, args) = &t {
        if args.is_empty() {
            if let Some(p) = primitive_ty_by_name(name) {
                return p;
            }
        }
    }
    t
}

/// 沿 `type X = Y` 别名链解析到最底层类型（深度受限，防环）。
fn resolve_alias_type(mut t: Type, aliases: &HashMap<String, Type>) -> Type {
    for _ in 0..16 {
        let next = match &t {
            Type::Struct(name, args) if args.is_empty() => aliases.get(name.as_str()).cloned(),
            _ => None,
        };
        match next {
            Some(n) if n != t => t = n,
            _ => break,
        }
    }
    t
}

/// 把扩展目标名解析为内建基名（先按别名链解析，再取基名）。
fn resolve_target_base(
    name: &str,
    aliases: &HashMap<String, Type>,
) -> String {
    let base = base_name(name);
    if let Some(t) = aliases.get(&base) {
        let r = resolve_alias_type(t.clone(), aliases);
        if let Some(b) = builtin_base(&r) {
            return b.to_string();
        }
    }
    base
}

fn type_label(t: &Type) -> String {
    match t {
        Type::Array(inner) => format!("Array<{}>", type_label(inner)),
        Type::VArray(inner, _) => format!("VArray<{}>", type_label(inner)),
        Type::Slice(inner) => format!("Slice<{}>", type_label(inner)),
        Type::Option(inner) => format!("Option<{}>", type_label(inner)),
        Type::Result(a, b) => format!("Result<{}, {}>", type_label(a), type_label(b)),
        Type::Tuple(items) => {
            let parts: Vec<String> = items.iter().map(type_label).collect();
            format!("({})", parts.join(", "))
        }
        Type::Struct(name, _) => name.clone(),
        Type::Map(k, v) => format!("Map<{}, {}>", type_label(k), type_label(v)),
        Type::Range => "Range".to_string(),
        Type::String => "String".to_string(),
        other => format!("{:?}", other),
    }
}

/// 程序内 `extend` / 枚举成员模型。
struct MemberModel {
    /// 每个内建基名的完整允许成员集（None = 该类型暂不启用检查）。
    allowed: HashMap<&'static str, HashSet<String>>,
    /// 本地枚举名 → 允许成员集（None = 不检查）。
    enums: HashMap<String, HashSet<String>>,
    /// 本地枚举名集合。
    enum_names: HashSet<String>,
    /// 类型别名表（`type X = Y`）。
    aliases: HashMap<String, Type>,
}

const ALL_BASES: &[&str] = &[
    "Int8", "Int16", "Int32", "Int64", "IntNative", "UInt8", "UInt16", "UInt32", "UInt64",
    "UIntNative", "Float16", "Float32", "Float64", "Bool", "Rune", "String", "Array", "Range",
    "Option", "Tuple",
];

/// 本地接口成员（含父接口闭包）。任一父接口不可本地解析时返回 None。
fn local_iface_members(
    name: &str,
    program: &Program,
    seen: &mut HashSet<String>,
) -> Option<HashSet<String>> {
    let base = base_name(name);
    if !seen.insert(base.clone()) {
        return Some(HashSet::new());
    }
    let Some(iface) = program.interfaces.iter().find(|i| i.name == base) else {
        return None;
    };
    let mut out: HashSet<String> = HashSet::new();
    for m in &iface.methods {
        let seg = last_name_segment(&m.name);
        out.insert(member_base_name(&seg).to_string());
        out.insert(seg);
    }
    for p in &iface.parents {
        let sub = local_iface_members(p, program, seen)?;
        out.extend(sub);
    }
    Some(out)
}

fn build_model(program: &Program) -> MemberModel {
    // 类型别名表：`type MyType = Int64` 的扩展/接收者按底层类型处理。
    let aliases: HashMap<String, Type> = program
        .type_aliases
        .iter()
        .map(|(n, t)| (n.clone(), t.clone()))
        .collect();
    // 内建类型的程序级扩展成员。
    let mut ext: HashMap<String, HashSet<String>> = HashMap::new();
    // extend Any / Object 的成员对所有类型可见。
    let mut any_ext: HashSet<String> = HashSet::new();
    // 清单无法认定封闭（扩展实现了导入接口）的内建类型。
    let mut open: HashSet<String> = HashSet::new();
    let mut any_open = false;

    let enum_names: HashSet<String> = program.enums.iter().map(|e| e.name.clone()).collect();
    // 枚举的扩展成员与「实现导入接口 → 不检查」标记。
    let mut enum_ext: HashMap<String, HashSet<String>> = HashMap::new();
    let mut enum_open: HashSet<String> = HashSet::new();

    // 枚举在 `enum E <: I { ... }` 头部实现的父接口记录在 constraints 中
    // （param 为枚举名，bounds 为接口名）。
    let mut enum_header_ifaces: HashMap<String, Vec<String>> = HashMap::new();
    for en in &program.enums {
        for c in &en.constraints {
            if c.param == en.name {
                enum_header_ifaces
                    .entry(en.name.clone())
                    .or_default()
                    .extend(c.bounds.iter().cloned());
            }
        }
    }
    // 头部父接口的成员并入枚举允许集；不可本地解析时不检查该枚举。
    for (ename, ifaces) in &enum_header_ifaces {
        let mut names: HashSet<String> = HashSet::new();
        let mut closed = true;
        for i in ifaces {
            let mut seen = HashSet::new();
            match local_iface_members(i, program, &mut seen) {
                Some(m) => names.extend(m),
                None => closed = false,
            }
        }
        enum_ext.entry(ename.clone()).or_default().extend(names);
        if !closed {
            enum_open.insert(ename.clone());
        }
    }

    for e in &program.extends {
        let base = resolve_target_base(&e.target_type, &aliases);
        if base.is_empty() {
            continue;
        }
        // 收集扩展自己的方法名。
        let mut names: HashSet<String> = HashSet::new();
        for m in &e.methods {
            let seg = last_name_segment(&m.name);
            names.insert(member_base_name(&seg).to_string());
            names.insert(seg);
        }
        // 实现的接口成员并入（接口不可本地解析 → 清单不封闭）。
        let mut iface_names: Vec<&String> = Vec::new();
        if let Some(i) = &e.interface {
            iface_names.push(i);
        }
        for i in &e.interfaces {
            if e.interface.as_ref().map_or(true, |f| f != i) {
                iface_names.push(i);
            }
        }
        let mut closed = true;
        for i in iface_names {
            let mut seen = HashSet::new();
            match local_iface_members(i, program, &mut seen) {
                Some(m) => names.extend(m),
                None => closed = false,
            }
        }

        if base == "Any" || base == "Object" {
            any_ext.extend(names);
            if !closed {
                any_open = true;
            }
            continue;
        }
        if enum_names.contains(&base) {
            enum_ext.entry(base.clone()).or_default().extend(names);
            if !closed {
                enum_open.insert(base.clone());
            }
            continue;
        }
        if !ALL_BASES.contains(&base.as_str()) {
            // 类/结构体由既有检查负责。
            continue;
        }
        ext.entry(base.clone()).or_default().extend(names);
        if !closed {
            open.insert(base);
        }
    }

    // 每个内建基名的完整允许集合。
    let mut allowed: HashMap<&'static str, HashSet<String>> = HashMap::new();
    for &b in ALL_BASES {
        if open.contains(b) || any_open {
            continue; // 不启用
        }
        let Some(table) = stdlib_type_members(b) else {
            continue;
        };
        let mut set: HashSet<String> = HashSet::new();
        for &n in UNIVERSAL_MEMBERS {
            set.insert(n.to_string());
        }
        for &n in COMPILER_MEMBER_NAMES {
            set.insert(n.to_string());
        }
        for n in table {
            set.insert((*n).to_string());
        }
        for n in &any_ext {
            set.insert(n.clone());
        }
        if let Some(more) = ext.get(b) {
            set.extend(more.iter().cloned());
        }
        allowed.insert(b, set);
    }

    // 用户枚举成员：本地接口全部可解析时才建立允许集合。
    let mut enums: HashMap<String, HashSet<String>> = HashMap::new();
    for en in &program.enums {
        if enum_open.contains(&en.name) || any_open {
            continue;
        }
        let mut set: HashSet<String> = HashSet::new();
        for &n in UNIVERSAL_MEMBERS {
            set.insert(n.to_string());
        }
        for p in &en.props {
            set.insert(p.name.clone());
        }
        // 枚举变体名（构造器）视为静态成员（`E.f(1)` 中 f 为变体，大小写不敏感）。
        for v in &en.variants {
            set.insert(v.name.clone());
        }
        if let Some(more) = enum_ext.get(&en.name) {
            set.extend(more.iter().cloned());
        }
        // 枚举成员函数以 `EnumName.method` 全名存放在 program.functions。
        for f in &program.functions {
            if f.name.rsplit_once('.').map(|(o, _)| o == en.name).unwrap_or(false) {
                let seg = last_name_segment(&f.name);
                set.insert(member_base_name(&seg).to_string());
                set.insert(seg);
            }
        }
        enums.insert(en.name.clone(), set);
    }

    MemberModel {
        allowed,
        enums,
        enum_names,
        aliases,
    }
}

fn is_self_like(e: &Expr) -> bool {
    matches!(e, Expr::Var(n) if n == "this" || n == "super")
        || matches!(e, Expr::SuperFieldAccess { .. } | Expr::SuperCall { .. })
}

/// 判断 `object.field` 是否是「枚举构造/变体」形态（`Option<T>.None` 等），
/// 这些不是成员访问，应跳过。
fn is_variant_access(object: &Expr, field: &str, model: &MemberModel) -> bool {
    if matches!(field, "None" | "Some" | "Ok" | "Err") {
        if let Expr::Call { name, .. } = object {
            if matches!(name.as_str(), "Option" | "Result") {
                return true;
            }
        }
    }
    // 本地枚举名上的大写成员（`E.A`）：可能是变体，保守跳过。
    if let Expr::Var(n) = object {
        if model.enum_names.contains(n) {
            return true;
        }
    }
    false
}

/// 推断接收者的静态类型（归一化后）。无法确定时返回 None（放行）。
fn recv_static_type(
    e: &Expr,
    known: &HashMap<String, Type>,
    bound: &HashSet<String>,
    program: &Program,
    aliases: &HashMap<String, Type>,
) -> Option<Type> {
    use crate::ast::Expr as E;
    // 运算表达式（`(!c1).s`、`(a + b).foo()`）的结果类型由重载决定，静态推断
    // 不可靠（如 `!` 的默认推断是 Bool），一律放行。
    if matches!(e, E::Unary { .. } | E::Binary { .. }) {
        return None;
    }
    // 无后缀浮点字面量在 cjc 中可按上下文适配 Float32/Float16，按 Float64 单类型
    // 判定会误伤（`extend Float32 { func foo }` + `5.3.foo()`），放行。
    if matches!(e, E::Float(_)) {
        return None;
    }
    let ty = match e {
        // `E.A` / `Option<T>.None` 枚举值构造。
        E::VariantConst {
            enum_name,
            type_args,
            ..
        } => {
            let args = type_args.clone().unwrap_or_default();
            match enum_name.as_str() {
                "Option" => Type::Option(Box::new(
                    args.first().cloned().unwrap_or(Type::Int64),
                )),
                "Result" => Type::Result(
                    Box::new(args.first().cloned().unwrap_or(Type::Int64)),
                    Box::new(args.get(1).cloned().unwrap_or(Type::String)),
                ),
                _ => Type::Struct(enum_name.clone(), args),
            }
        }
        // `Option<T>.None` / `Result<T, E>.Ok` 被解析为日志的 { Option<T>() }.None 形态。
        E::Field { object, field }
            if matches!(field.as_str(), "None" | "Some" | "Ok" | "Err") =>
        {
            if let E::Call { name, type_args, .. } = &**object {
                let args = type_args.clone().unwrap_or_default();
                match name.as_str() {
                    "Option" => Type::Option(Box::new(
                        args.first().cloned().unwrap_or(Type::Int64),
                    )),
                    "Result" => Type::Result(
                        Box::new(args.first().cloned().unwrap_or(Type::Int64)),
                        Box::new(args.get(1).cloned().unwrap_or(Type::String)),
                    ),
                    _ => return None,
                }
            } else {
                return None;
            }
        }
        // 裸标识符：局部绑定优先；其次是内建类型名/本地枚举名（静态访问）。
        E::Var(n) => {
            if let Some(t) = known.get(n) {
                t.clone()
            } else if bound.contains(n) {
                return None;
            } else if let Some(p) = primitive_ty_by_name(n) {
                p
            } else if program.enums.iter().any(|en| &en.name == n) {
                Type::Struct(n.clone(), vec![])
            } else {
                return None;
            }
        }
        _ => infer_expr(e, known)?,
    };
    let ty = resolve_alias_type(normalize_type(ty), aliases);
    // `()` 字面量被推断为 `Tuple([])`（Unit）；Unit 接收者的成员集不在本检查
    // 范围内（扩展可给 Unit 加成员），放行。
    if matches!(&ty, Type::Tuple(items) if items.is_empty()) {
        return None;
    }
    Some(ty)
}

/// 对单个接收者静态类型核验成员是否存在。
fn check_member(
    ty: &Type,
    member: &str,
    model: &MemberModel,
    is_call: bool,
    report: &mut dyn FnMut(String),
) {
    if let Some(base) = builtin_base(ty) {
        let Some(set) = model.allowed.get(base) else {
            return; // 未启用
        };
        let base_member = member_base_name(member);
        if !set.contains(member) && !set.contains(base_member) {
            let kind = if is_call { "成员函数" } else { "成员" };
            report(format!(
                "类型 '{}' 不存在{} '{}'（w243a）",
                type_label(ty),
                kind,
                member
            ));
        }
        return;
    }
    // 本地用户枚举。
    if let Type::Struct(name, args) = ty {
        if args.is_empty() {
            if let Some(set) = model.enums.get(name) {
                let base_member = member_base_name(member);
                if !set.contains(member) && !set.contains(base_member) {
                    let kind = if is_call { "成员函数" } else { "成员" };
                    report(format!(
                        "类型 '{}' 不存在{} '{}'（w243a）",
                        name, kind, member
                    ));
                }
            }
        }
    }
}

pub(crate) fn check_builtin_member_existence(program: &Program, errors: &mut Vec<SemanticError>) {
    let model = build_model(program);
    if model.allowed.is_empty() && model.enums.is_empty() {
        return;
    }
    let mut reported: HashSet<String> = HashSet::new();
    let mut scan_body = |params: &[crate::ast::Param], body: &[crate::ast::Stmt]| {
        let mut vars = local_var_types_full(params, body);
        augment_literal_binding_vars(body, &mut vars);
        scrub_shadowed_bindings(body, &mut vars);
        let bound = collect_body_bound_names(params, body);
        // 宏实参、局部函数体、lambda 体内的表达式一律跳过：这些位置的接收者
        // 静态类型可能被形参遮蔽（局部函数/lambda 形参不在 vars 中），且宏实参
        // 里的 mock 方法名不在成员清单内。
        let mut skip: HashSet<usize> = HashSet::new();
        walk_stmts(body, &mut |e| {
            if let Expr::Macro { args, .. } = e {
                for a in args {
                    walk_expr(a, &mut |x| {
                        skip.insert(x as *const Expr as usize);
                    });
                }
            }
        });
        collect_skipped_stmts(body, &mut skip);
        let mut report = |msg: String| {
            if reported.insert(msg.clone()) {
                errors.push(SemanticError { message: msg });
            }
        };
        walk_stmts(body, &mut |e| {
            if skip.contains(&(e as *const Expr as usize)) {
                return;
            }
            match e {
                Expr::MethodCall {
                    object,
                    method,
                    optional,
                    ..
                } => {
                    if *optional || is_self_like(object) {
                        return;
                    }
                    let Some(ty) = recv_static_type(object, &vars, &bound, program, &model.aliases)
                    else {
                        return;
                    };
                    check_member(&ty, method, &model, true, &mut report);
                }
                Expr::Field { object, field } => {
                    if is_self_like(object) || is_variant_access(object, field, &model) {
                        return;
                    }
                    let Some(ty) = recv_static_type(object, &vars, &bound, program, &model.aliases)
                    else {
                        return;
                    };
                    check_member(&ty, field, &model, false, &mut report);
                }
                _ => {}
            }
        });
    };
    for_each_fn_body(program, &mut |params, body, _| scan_body(params, body));
}

/// 清除被局部绑定/模式绑定**遮蔽**的名字：`local_var_types_full` 只按名字登记一个
/// 类型，后出现的同名无标注绑定（或 if-let / while-let / match 模式绑定）不会更新
/// 该表，导致内层绑定的接收者按外层形参类型判定而误报。凡无法确定新绑定类型的
/// 遮蔽，一律从类型表中删除（保守放行）。
fn scrub_shadowed_bindings(stmts: &[crate::ast::Stmt], vars: &mut HashMap<String, Type>) {
    use crate::ast::{Pattern, Stmt};
    fn pattern_names(p: &Pattern, out: &mut Vec<String>) {
        match p {
            Pattern::Binding(n) => out.push(n.clone()),
            Pattern::Tuple(items) | Pattern::Or(items) => {
                for i in items {
                    pattern_names(i, out);
                }
            }
            Pattern::Struct { fields, .. } => {
                for (_, sub) in fields {
                    pattern_names(sub, out);
                }
            }
            Pattern::Variant { payload, .. } => {
                if let Some(sub) = payload {
                    pattern_names(sub, out);
                }
            }
            Pattern::Guard(e) => collect_shadow_in_expr(e, out),
            _ => {}
        }
    }
    fn collect_shadow_in_expr(e: &Expr, out: &mut Vec<String>) {
        walk_expr(e, &mut |x| match x {
            Expr::IfLet { pattern, .. } => pattern_names(pattern, out),
            Expr::Match { arms, .. } => {
                for arm in arms {
                    pattern_names(&arm.pattern, out);
                }
            }
            _ => {}
        });
    }
    fn walk(stmts: &[Stmt], vars: &mut HashMap<String, Type>) {
        let mut shadows: Vec<String> = Vec::new();
        for s in stmts {
            match s {
                Stmt::Let { pattern, ty, value }
                | Stmt::Var { pattern, ty, value } => {
                    if let Pattern::Binding(n) = pattern {
                        // 无标注且非构造调用初始化：类型不可确定，且可能遮蔽同名形参。
                        if ty.is_none()
                            && !matches!(
                                value,
                                Expr::ConstructorCall { .. } | Expr::StructInit { .. }
                            )
                        {
                            shadows.push(n.clone());
                        }
                    } else {
                        pattern_names(pattern, &mut shadows);
                    }
                    collect_shadow_in_expr(value, &mut shadows);
                }
                Stmt::Const { value, .. } => collect_shadow_in_expr(value, &mut shadows),
                Stmt::Assign { value, .. } => collect_shadow_in_expr(value, &mut shadows),
                Stmt::Expr(e) => collect_shadow_in_expr(e, &mut shadows),
                Stmt::Return(Some(e)) => collect_shadow_in_expr(e, &mut shadows),
                Stmt::Return(None) | Stmt::Break | Stmt::Continue | Stmt::LocalFunc(_) => {}
                Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
                    collect_shadow_in_expr(left, &mut shadows);
                    collect_shadow_in_expr(right, &mut shadows);
                }
                Stmt::For { var, body, iterable } => {
                    shadows.push(var.clone());
                    collect_shadow_in_expr(iterable, &mut shadows);
                    walk(body, vars);
                }
                Stmt::WhileLet { pattern, expr, body } => {
                    pattern_names(pattern, &mut shadows);
                    collect_shadow_in_expr(expr, &mut shadows);
                    walk(body, vars);
                }
                Stmt::While { cond, body } => {
                    collect_shadow_in_expr(cond, &mut shadows);
                    walk(body, vars);
                }
                Stmt::DoWhile { body, cond } => {
                    walk(body, vars);
                    collect_shadow_in_expr(cond, &mut shadows);
                }
                Stmt::Loop { body } | Stmt::UnsafeBlock { body } => walk(body, vars),
            }
        }
        for n in shadows {
            vars.remove(&n);
        }
    }
    walk(stmts, vars);
}

/// 标记局部函数体与 lambda 体内的全部表达式（这些位置不检查）。
fn collect_skipped_stmts(stmts: &[crate::ast::Stmt], skip: &mut HashSet<usize>) {    use crate::ast::Stmt;
    for s in stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Var { value, .. }
            | Stmt::Expr(value)
            | Stmt::Const { value, .. } => collect_skipped_expr(value, skip),
            Stmt::Assign { value, .. } => collect_skipped_expr(value, skip),
            Stmt::Return(Some(e)) => collect_skipped_expr(e, skip),
            Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
            Stmt::While { cond, body } => {
                collect_skipped_expr(cond, skip);
                collect_skipped_stmts(body, skip);
            }
            Stmt::WhileLet { expr, body, .. } => {
                collect_skipped_expr(expr, skip);
                collect_skipped_stmts(body, skip);
            }
            Stmt::DoWhile { body, cond } => {
                collect_skipped_stmts(body, skip);
                collect_skipped_expr(cond, skip);
            }
            Stmt::For { iterable, body, .. } => {
                collect_skipped_expr(iterable, skip);
                collect_skipped_stmts(body, skip);
            }
            Stmt::Loop { body } | Stmt::UnsafeBlock { body } => {
                collect_skipped_stmts(body, skip)
            }
            Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
                collect_skipped_expr(left, skip);
                collect_skipped_expr(right, skip);
            }
            Stmt::LocalFunc(f) => {
                // 局部函数的形参/局部绑定不在外层 vars 中，整段跳过。
                walk_stmts(&f.body, &mut |e| {
                    skip.insert(e as *const Expr as usize);
                });
                collect_skipped_stmts(&f.body, skip);
            }
        }
    }
}

/// 标记表达式内出现的 lambda 体（含嵌套）。
fn collect_skipped_expr(e: &Expr, skip: &mut HashSet<usize>) {
    walk_expr(e, &mut |x| {
        if let Expr::Lambda { body, .. } = x {
            walk_expr(body, &mut |y| {
                skip.insert(y as *const Expr as usize);
            });
        }
    });
}
