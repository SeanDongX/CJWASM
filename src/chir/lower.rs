//! AST → CHIR 完整降低（Lowering）

use crate::ast::{Function, Param, Program, Type};
use crate::chir::{CHIRFunction, CHIRProgram, CHIRParam};
use crate::chir::type_inference::{ty_has_type_param, TypeInferenceContext};
use crate::chir::lower_expr::{ClassDispatchInfo, LocalFuncInfo, LoweringContext};
use crate::chir::gc::GcTypeMap;
use wasm_encoder::ValType;
use std::collections::{HashMap, HashSet};

/// w123a：按函数名解析声明级溢出策略（`@OverflowSaturating`/`@OverflowWrapping`）。
/// 未登记的函数返回 `Normal`（运行期抛 OverflowException）。单态化修饰名
/// `name$Type` 回退到基名，使泛型函数实例继承其声明的策略。
/// w124a：按声明级属性解析运行期溢出策略（`@OverflowSaturating`/
/// `@OverflowWrapping`），并处理两类合成函数名：
///
/// 1. 单态化修饰名：`Box$Int64.getter` 先按全名查，再按 `$` 前基名与
///    `Box.getter`（类型段去 `$实参`）回退，使泛型 extend/struct 方法继承
///    其声明上的策略。
/// 2. 合成链（λ / 局部函数）：cjc 1.0.5 实测——`@OverflowSaturating` 函数体内
///    的 λ 与局部函数声明**继承**外层声明的策略（被调用的普通函数不继承）。
///    `synthetic_owner` 记录合成函数 → 声明点外层函数名，此处沿链上溯。
fn function_overflow_mode_with_owner(
    meta: &crate::ast::AttrMeta,
    name: &str,
    synthetic_owner: &HashMap<String, String>,
) -> crate::chir::lower_expr::OverflowMode {
    use crate::ast::OverflowAttr;
    use crate::chir::lower_expr::OverflowMode;
    let lookup = |n: &str| -> Option<OverflowAttr> {
        if let Some(a) = meta.overflow_funcs.get(n) {
            return Some(*a);
        }
        if let Some(base) = n.split('$').next() {
            if base != n {
                if let Some(a) = meta.overflow_funcs.get(base) {
                    return Some(*a);
                }
            }
        }
        // `Type$Args.method` → `Type.method`（泛型实例方法声明级回退）。
        if let Some(dot) = n.find('.') {
            let (tyname, rest) = n.split_at(dot);
            if let Some(base) = tyname.split('$').next() {
                if base != tyname {
                    if let Some(a) = meta.overflow_funcs.get(&format!("{}{}", base, rest)) {
                        return Some(*a);
                    }
                }
            }
        }
        None
    };
    let to_mode = |a: Option<OverflowAttr>| match a {
        Some(OverflowAttr::Saturating) => OverflowMode::Saturating,
        Some(OverflowAttr::Wrapping) => OverflowMode::Wrapping,
        _ => OverflowMode::Normal,
    };
    let mut cur = name.to_string();
    for _ in 0..64 {
        if let Some(a) = lookup(&cur) {
            return to_mode(Some(a));
        }
        match synthetic_owner.get(&cur) {
            Some(parent) if *parent != cur => cur = parent.clone(),
            _ => break,
        }
    }
    to_mode(None)
}

/// w57a：构造函数重载的完整修饰名。仅凭 arity 无法区分同 arity 不同形参类型的
/// 重载（如 `init(a: Int64, b: String)` 与 `init(x: String, y: Int64)` 都是 2 参），
/// 故在修饰名中编码每个形参的名字与类型。生成端（函数索引/参数表）与调用端
/// （构造函数调用 lowering）必须用同一函数生成，保证两边键一致。
pub(crate) fn init_mangled_name(init_name: &str, params: &[Param]) -> String {
    let mut s = format!("{}$", init_name);
    s.push_str(&params.len().to_string());
    for p in params {
        s.push('$');
        s.push_str(&p.name);
        s.push(':');
        s.push_str(&format!("{:?}", p.ty));
    }
    s
}

/// w91c：构造委派的合成函数名（不含修饰）。
/// `C.__ctor_full`：字段初始化器 + 委派展开 + init 体（同一对象，不分配）；
/// `C.__ctor_tail`：委派展开 + init 体（字段已由入口构造初始化，`this()` 目标）。
/// 两者首参恒为 `this: C`，返回 Unit；入口 `__C_init` 负责分配后调用 full。
/// `idx` 为构造函数在类内声明序（同名 full/tail 重载据此区分，使局部函数/
/// λ 合成名与函数名一一对应，避免多个构造体共用同一 key 时 last-wins 误解析）。
fn ctor_variant_name(class: &str, kind: &str, idx: usize) -> String {
    format!("{}.__ctor_{}${}", class, kind, idx)
}

/// w91c：init 体顶层的 `this(args)` / `super(args)` 委派语句判别。
/// 返回 (是否 super, 位置实参, 命名实参)。
fn ctor_delegation_of(
    stmt: &crate::ast::Stmt,
) -> Option<(bool, Vec<crate::ast::Expr>, Vec<(String, crate::ast::Expr)>)> {
    use crate::ast::Expr as E;
    let e = match stmt {
        crate::ast::Stmt::Expr(e) => e,
        _ => return None,
    };
    match e {
        E::SuperCall { method, args, named_args } if method == "init" || method.is_empty() => {
            Some((true, args.clone(), named_args.clone()))
        }
        E::Invoke { callee, args, named_args } => match callee.as_ref() {
            E::Var(n) if n == "this" || n == "self" => {
                Some((false, args.clone(), named_args.clone()))
            }
            _ => None,
        },
        E::Call { name, args, named_args, .. } if name == "this" || name == "self" => {
            Some((false, args.clone(), named_args.clone()))
        }
        _ => None,
    }
}

/// w91c：类的全部构造函数（与 init 合成处同口径：inits 非空取其，否则取 init）。
fn ctor_inits<'a>(c: &'a crate::ast::ClassDef) -> Vec<&'a crate::ast::InitDef> {
    if c.inits.is_empty() {
        c.init.iter().collect()
    } else {
        c.inits.iter().collect()
    }
}

/// w93a(NF10)：委派实参的静态类型（仅字面量、当前 init 形参变量、以及
/// `.size`/`.length` 这类已知返回 Int64 的属性/无参方法）。用于在多个
/// init 重载间挑选委派目标（`this(s.size)` 应选 `init(a: Int64, ...)` 而非
/// `init(s: String)`）。无法判定时返回 None（调用方按「未知」处理）。
fn ctor_arg_static_ty(arg: &crate::ast::Expr, env: &[Param]) -> Option<Type> {
    use crate::ast::Expr as E;
    match arg {
        E::Var(n) => env.iter().find(|p| &p.name == n).map(|p| p.ty.clone()),
        E::Integer(_) | E::IntegerOverflow(_, _) => Some(Type::Int64),
        E::IntegerSuffixed(_, s) => Some(s.ty()),
        E::Float(_) => Some(Type::Float64),
        E::Float32(_) => Some(Type::Float32),
        E::FloatSuffixed(_, s) => Some(s.ty()),
        E::Bool(_) => Some(Type::Bool),
        E::String(_) | E::Interpolate(_) => Some(Type::String),
        E::Field { object, field } if field == "size" || field == "length" => {
            match ctor_arg_static_ty(object, env)? {
                Type::String | Type::Array(_) | Type::Slice(_) | Type::Map(_, _) => {
                    Some(Type::Int64)
                }
                // ArrayList/... 等容器以 Struct 名出现（含单态化名）。
                Type::Struct(n, _)
                    if n.contains("ArrayList")
                        || n.contains("HashSet")
                        || n.contains("HashMap") =>
                {
                    Some(Type::Int64)
                }
                _ => None,
            }
        }
        E::MethodCall { object, method, args, .. }
            if args.is_empty() && (method == "size" || method == "length") =>
        {
            match ctor_arg_static_ty(object, env)? {
                Type::String | Type::Array(_) | Type::Slice(_) | Type::Map(_, _) => {
                    Some(Type::Int64)
                }
                Type::Struct(n, _)
                    if n.contains("ArrayList")
                        || n.contains("HashSet")
                        || n.contains("HashMap") =>
                {
                    Some(Type::Int64)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// w91c：委派实参（仅静态可判别的字面量）是否可能匹配形参类型。
/// 变量/调用等未知实参一律视为可能（由候选顺序 + arity 决定）。
fn ctor_arg_might_match(arg: &crate::ast::Expr, pty: &Type, env: &[Param]) -> bool {
    use crate::ast::Expr as E;
    let int_like = |t: &Type| {
        matches!(
            t,
            Type::Int8
                | Type::Int16
                | Type::Int32
                | Type::Int64
                | Type::IntNative
                | Type::UInt8
                | Type::UInt16
                | Type::UInt32
                | Type::UInt64
                | Type::UIntNative
        )
    };
    let float_like =
        |t: &Type| matches!(t, Type::Float16 | Type::Float32 | Type::Float64);
    match arg {
        E::Integer(_) | E::IntegerOverflow(_, _) => int_like(pty),
        E::IntegerSuffixed(_, s) => {
            let t = s.ty();
            t == *pty || (int_like(&t) && int_like(pty))
        }
        E::Float(_) => matches!(pty, Type::Float64),
        E::Float32(_) => matches!(pty, Type::Float32),
        E::FloatSuffixed(_, s) => {
            let t = s.ty();
            t == *pty || float_like(pty)
        }
        E::Bool(_) => matches!(pty, Type::Bool),
        E::String(_) | E::Interpolate(_) => matches!(pty, Type::String),
        // w95b(NF16)：数组/元组/闭包字面量按构造形状过滤。此前数组字面量落
        // `_ => true`，使 `this([10, 20])` 在「精确 arity」优先下误选 1 参
        // `init(s: String)`，两个委派 init 因此执行了错误目标的 init 体（默认值
        // 看似交叉污染，实为委派目标选错）。
        E::Array(_) => matches!(
            pty,
            Type::Array(_) | Type::VArray(_, _) | Type::Slice(_) | Type::TypeParam(_) | Type::This
        ),
        E::Tuple(_) => matches!(pty, Type::Tuple(_) | Type::TypeParam(_) | Type::This),
        E::Lambda { .. } => matches!(pty, Type::Function { .. } | Type::TypeParam(_) | Type::This),
        // w93a(NF10)：变量/字段/属性等可静态判型的表达式按真实类型过滤——
        // `this(s.size)` 的 `s.size` 是 Int64，不应匹配 `init(s: String)`。
        E::Var(_) | E::Field { .. } | E::MethodCall { .. } => match ctor_arg_static_ty(arg, env) {
            Some(t) => {
                t == *pty
                    || (int_like(&t) && int_like(pty))
                    || (float_like(&t) && float_like(pty))
            }
            None => true,
        },
        _ => true,
    }
}

/// w93a(NF10)：按实参个数 + 静态字面量类型选择委派目标构造函数。
///
/// 目标 init 允许带默认值形参：位置实参少于目标形参表时，其余形参须由命名
/// 实参覆盖或具备默认值（默认值由调用点 lowering 按 `func_params` 补齐，见
/// w90b `lower_default_param_expr`）。选择优先级：精确 arity 且实参类型匹配 >
/// 任意 arity 但位置实参类型匹配 > 精确 arity > 首个可用候选。
fn select_ctor_init<'a>(
    inits: &[&'a crate::ast::InitDef],
    args: &[crate::ast::Expr],
    named: &[(String, crate::ast::Expr)],
    env: &[Param],
) -> Option<&'a crate::ast::InitDef> {
    let valid: Vec<&'a crate::ast::InitDef> = inits
        .iter()
        .copied()
        .filter(|i| {
            if args.len() > i.params.len() {
                return false;
            }
            if !named.iter().all(|(n, _)| i.params.iter().any(|p| &p.name == n)) {
                return false;
            }
            // 位置实参未覆盖的形参：须有命名实参或默认值。
            i.params.iter().skip(args.len()).all(|p| {
                p.default.is_some() || named.iter().any(|(n, _)| n == &p.name)
            })
        })
        .collect();
    if valid.is_empty() {
        return None;
    }
    let positional_match = |i: &crate::ast::InitDef| {
        args.iter()
            .zip(i.params.iter())
            .all(|(a, p)| ctor_arg_might_match(a, &p.ty, env))
    };
    if named.is_empty() {
        if let Some(exact) = valid
            .iter()
            .copied()
            .find(|i| i.params.len() == args.len() && positional_match(i))
        {
            return Some(exact);
        }
    }
    if let Some(matched) = valid.iter().copied().find(|i| positional_match(i)) {
        return Some(matched);
    }
    if let Some(exact) = valid
        .iter()
        .copied()
        .find(|i| i.params.len() == args.len() + named.len())
    {
        return Some(exact);
    }
    Some(valid[0])
}

/// w91c：full/tail 合成函数的完整修饰名（与注册/调用端严格一致）。
fn ctor_variant_key(class: &str, kind: &str, idx: usize, params_with_this: &[Param]) -> String {
    init_mangled_name(&ctor_variant_name(class, kind, idx), params_with_this)
}

fn ctor_this_param(class: &str) -> Param {
    Param {
        name: "this".to_string(),
        ty: Type::Struct(class.to_string(), vec![]),
        default: None,
        variadic: false,
        is_named: false,
        is_inout: false,
    }
}

fn ctor_call_stmt(
    name: String,
    args: Vec<crate::ast::Expr>,
) -> crate::ast::Stmt {
    ctor_call_stmt_named(name, args, vec![])
}

/// w93a(NF10)：带命名实参的委派调用语句。`args` 前置 `this` 接收者；
/// `named_args` 原样携带，由调用点 lowering 按目标 init 形参表重排/补默认值。
fn ctor_call_stmt_named(
    name: String,
    mut args: Vec<crate::ast::Expr>,
    named_args: Vec<(String, crate::ast::Expr)>,
) -> crate::ast::Stmt {
    args.insert(0, crate::ast::Expr::Var("this".to_string()));
    crate::ast::Stmt::Expr(crate::ast::Expr::Call {
        name,
        type_args: None,
        args,
        named_args,
    })
}

/// w91c：把 init 体展开为「委派调用 + 其余语句」。
///
/// - 顶层 `this(args)` → 同类目标构造的 `__ctor_tail`（字段已由入口初始化，不再重跑）；
/// - 顶层 `super(args)` → 父类目标构造的 `__ctor_full`（写入父类字段并执行父类 init 体）；
/// - 无显式委派 → 隐式 `super()` 展开为父类无参 `__ctor_full`（若父类有无参 init）。
///
/// 返回 `None` 表示委派目标无法在合成期确定（保持既有降级路径）。
fn ctor_expand_body(
    class_name: &str,
    init_index: usize,
    body: &[crate::ast::Stmt],
    class_by_name: &HashMap<&str, &crate::ast::ClassDef>,
    model: &std::collections::HashSet<String>,
) -> Option<Vec<crate::ast::Stmt>> {
    let cdef = *class_by_name.get(class_name)?;
    let deleg_idx = body.iter().position(|s| ctor_delegation_of(s).is_some());
    let mut out: Vec<crate::ast::Stmt> = Vec::new();
    match deleg_idx {
        Some(idx) => {
            let (is_super, args, named) = ctor_delegation_of(&body[idx])?;
            let target_class = if is_super {
                cdef.extends.clone()?
            } else {
                class_name.to_string()
            };
            let tclass = class_by_name.get(target_class.as_str())?;
            let t_inits = ctor_inits(tclass);
            // w93a(NF10)：委派实参可引用当前 init 的形参（如 `this(s.size)`），
            // 以其形参表作为静态类型环境选择目标重载。
            let src_params = ctor_inits(cdef)
                .get(init_index)
                .map(|i| i.params.clone())
                .unwrap_or_default();
            let target = select_ctor_init(&t_inits, &args, &named, &src_params)?;
            let target_idx = t_inits
                .iter()
                .position(|i| std::ptr::eq(*i, target))
                .unwrap_or(0);
            let mut params_with_this = vec![ctor_this_param(&target_class)];
            params_with_this.extend(target.params.iter().cloned());
            let kind = if is_super { "full" } else { "tail" };
            let key = ctor_variant_key(&target_class, kind, target_idx, &params_with_this);
            out.extend(body[..idx].iter().cloned());
            // 位置实参不足目标形参表时，缺失形参由调用点 lowering 依
            // `func_params` 补默认值（w90b lower_default_param_expr）。
            out.push(ctor_call_stmt_named(key, args, named));
            out.extend(body[idx + 1..].iter().cloned());
        }
        None => {
            // 隐式 super()：父类有可展开的构造（显式 init 或字段初始化器）时前置调用。
            if let Some(pname) = &cdef.extends {
                if let Some(p) = class_by_name.get(pname.as_str()) {
                    let p_inits = ctor_inits(p);
                    let p_has_field_defaults =
                        p.fields.iter().any(|f| !f.is_static && f.default.is_some());
                    let target: Option<(usize, Vec<Param>)> = if !p_inits.is_empty() {
                        // 仅父类存在无参 init 时才能隐式 super()。
                        p_inits
                            .iter()
                            .enumerate()
                            .find(|(_, i)| i.params.is_empty())
                            .map(|(i, def)| (i, def.params.clone()))
                    } else if p_has_field_defaults || model.contains(p.name.as_str()) {
                        // w92a(NF9)：父类无显式 init 但属于三态模型时，其默认构造
                        // 已合成为 `P.__ctor_full`（空体或仅字段初始化器 + 隐式 super）。
                        // 多级默认构造链（`class C <: B {}`，`class B <: A {}`，
                        // A 有 init 体）此前在中间层 B 处 p_inits 为空且无字段默认，
                        // 隐式 super() 目标判为 None → B 的 full 不调用 A 的 full，
                        // 祖先 init 体（static var 自增等）整体丢失。此处对模型内
                        // 祖先补发对无参 full（index 0）的调用。
                        Some((0, vec![]))
                    } else {
                        None
                    };
                    if let Some((p_idx, tp)) = target {
                        let mut params_with_this = vec![ctor_this_param(pname)];
                        params_with_this.extend(tp);
                        let key = ctor_variant_key(pname, "full", p_idx, &params_with_this);
                        out.push(ctor_call_stmt(key, vec![]));
                    }
                }
            }
            out.extend(body.iter().cloned());
        }
    }
    Some(out)
}

/// b137a：struct 的 `this(...)` 构造委派展开。
///
/// 结构体（值类型）没有虚派发表，`this(args)` 在 init 体内若原样保留，会按
/// 「函数值调用」降低为 `call_indirect`（把对象指针当函数表下标），运行期
/// `indirect call type mismatch`。构造器集合在合成期静态可知，故与 class 三态
/// 模型同口径展开：入口 `__S_init` 保留字段默认值 + 展开后的 init 体（字段只
/// 初始化一次）；`this(args)` 改写为对目标重载 tail 合成函数的**直接调用**
///（参数首项为 this，不再重复字段初始化）。
///
/// 返回 `(是否含委派, 展开后的 init 体)`。目标无法静态确定时保持原体（不破坏
/// 既有降级路径），由调用方照常合成。
fn struct_ctor_expand_body(
    struct_name: &str,
    init_index: usize,
    body: &[crate::ast::Stmt],
    inits: &[crate::ast::InitDef],
) -> (bool, Vec<crate::ast::Stmt>) {
    let deleg_idx = body.iter().position(|s| ctor_delegation_of(s).is_some());
    let Some(idx) = deleg_idx else {
        return (false, body.to_vec());
    };
    let Some((is_super, args, named)) = ctor_delegation_of(&body[idx]) else {
        return (false, body.to_vec());
    };
    // struct 无父类，`super(...)` 不是合法委派；保守保持原样。
    if is_super {
        return (false, body.to_vec());
    }
    let refs: Vec<&crate::ast::InitDef> = inits.iter().collect();
    let src_params = inits
        .get(init_index)
        .map(|i| i.params.clone())
        .unwrap_or_default();
    let Some(target) = select_ctor_init(&refs, &args, &named, &src_params) else {
        return (false, body.to_vec());
    };
    let target_idx = refs
        .iter()
        .position(|i| std::ptr::eq(*i, target))
        .unwrap_or(0);
    let mut params_with_this = vec![ctor_this_param(struct_name)];
    params_with_this.extend(target.params.iter().cloned());
    let key = ctor_variant_key(struct_name, "tail", target_idx, &params_with_this);
    let mut out: Vec<crate::ast::Stmt> = Vec::new();
    out.extend(body[..idx].iter().cloned());
    out.push(ctor_call_stmt_named(key, args, named));
    out.extend(body[idx + 1..].iter().cloned());
    (true, out)
}

/// w240a：识别外来字节交换函数（`foreign func CJ_Bswap16/32/64`），返回位宽。
fn foreign_bswap_width(name: &str) -> Option<usize> {
    if name.ends_with("Bswap64") {
        Some(64)
    } else if name.ends_with("Bswap32") {
        Some(32)
    } else if name.ends_with("Bswap16") {
        Some(16)
    } else {
        None
    }
}

/// w240a：构造字节交换表达式：`bswap_w(x)` 按字节反转位模式（纯位运算，无平台
/// 依赖）。右移用无符号类型（UInt64/UInt32）以确保发射逻辑右移。
fn build_bswap_expr(
    ctx: &LoweringContext,
    x: crate::chir::CHIRExpr,
    width: usize,
    ret_ty: &Type,
    ret_wasm: wasm_encoder::ValType,
) -> crate::chir::CHIRExpr {
    use crate::ast::BinOp;
    use crate::chir::{CHIRExpr, CHIRExprKind};
    let (uty, wt) = if width == 64 {
        (Type::UInt64, wasm_encoder::ValType::I64)
    } else {
        (Type::UInt32, wasm_encoder::ValType::I32)
    };
    let x = ctx.insert_cast_if_needed(x, wt);
    let n = width / 8;
    let konst = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), uty.clone(), wt);
    let mut acc: Option<CHIRExpr> = None;
    for i in 0..n {
        let sh = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: BinOp::Shr,
                left: Box::new(x.clone()),
                right: Box::new(konst((i * 8) as i64)),
            },
            uty.clone(), wt);
        let masked = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: BinOp::BitAnd,
                left: Box::new(sh),
                right: Box::new(konst(0xFF)),
            },
            uty.clone(), wt);
        let term = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: BinOp::Shl,
                left: Box::new(masked),
                right: Box::new(konst(((n - 1 - i) * 8) as i64)),
            },
            uty.clone(), wt);
        acc = Some(match acc {
            None => term,
            Some(a) => CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: BinOp::BitOr,
                    left: Box::new(a),
                    right: Box::new(term),
                },
                uty.clone(), wt),
        });
    }
    let mut out = acc.expect("bswap width > 0");
    out.ty = ret_ty.clone();
    out.wasm_ty = ret_wasm;
    out
}

/// 降低函数
pub fn lower_function(
    func: &Function,
    base_type_ctx: &TypeInferenceContext,
    gc_types: &GcTypeMap,
    func_indices: &HashMap<String, u32>,
    func_params: &HashMap<String, Vec<Param>>,
    struct_field_offsets: &HashMap<String, HashMap<String, u32>>,
    class_field_offsets: &HashMap<String, HashMap<String, u32>>,
    class_field_info: &HashMap<String, HashMap<String, (u32, Type)>>,
    class_extends: &HashMap<String, String>,
    class_init_info: &HashMap<String, (Vec<Param>, Vec<crate::ast::Stmt>)>,
    func_return_types: &HashMap<String, Type>,
    // w154i：函数索引 → 实际发射签名的返回类型（虚派发 ladder 结果类型依据）。
    func_ret_by_idx: &HashMap<u32, Type>,
    enum_defs: &[crate::ast::EnumDef],
    current_class_name: Option<&str>,
    static_field_types: &HashMap<String, HashMap<String, Type>>,
    class_names: &std::collections::HashSet<String>,
    current_static_class: Option<&str>,
    lambda_base: u32,
    lambda_caps: &[(String, Type)],
    lambda_ref_caps: &HashSet<String>,
    boxed_vars: &HashSet<String>,
    localfn_infos: &HashMap<String, Vec<LocalFuncInfo>>,
    // w147a：合成函数名 → 捕获局部函数 (捕获槽名, 原函数名, 声明信息)。
    localfn_cap_infos: &HashMap<String, Vec<(String, String, LocalFuncInfo)>>,
    // w118b：局部函数声明节点地址 → 自身合成信息（同名声明互不覆盖）。
    localfn_by_decl: &HashMap<usize, LocalFuncInfo>,
    class_dispatch: &ClassDispatchInfo,
    static_prop_getters: &HashSet<String>,
    // w122b：`@OverflowSaturating`/`@OverflowWrapping` 上下文下的运行期溢出策略。
    overflow_mode: crate::chir::lower_expr::OverflowMode,
    // w202a：扁平合并后「函数索引 → 声明包」与「包 → 被导入包」表，以及当前
    // 函数所属包——裸调用重载候选按可见函数集（当前包 ∪ 被导入包）过滤。
    fn_pkg_by_idx: &HashMap<u32, Option<String>>,
    pkg_imports: &HashMap<String, Vec<String>>,
    current_fn_pkg: Option<String>,
) -> Result<CHIRFunction, String> {
    // 为每个函数创建局部类型推断上下文（包含参数和局部变量）
    let mut type_ctx = base_type_ctx.clone();
    for param in &func.params {
        type_ctx.add_local(param.name.clone(), param.ty.clone());
    }
    // w55c：λ 捕获名作为隐式局部入作用域（由序言从 __env 载入），
    // 使 lambda 体中的同名 Var 能被类型推断与 lowering 解析。
    for (cname, cty) in lambda_caps {
        type_ctx.add_local(cname.clone(), cty.clone());
    }
    // 类方法：将类字段作为局部变量注册到类型推断上下文
    // 使 infer_expr(Expr::Var("fieldName")) 能正确推断字段类型
    if let Some(class_name) = current_class_name {
        // 注册 this/self 的类型，使 this.field 能正确推断
        let class_ty = Type::Struct(class_name.to_string(), vec![]);
        if !type_ctx.locals.contains_key("this") {
            type_ctx.add_local("this".to_string(), class_ty.clone());
        }
        if !type_ctx.locals.contains_key("self") {
            type_ctx.add_local("self".to_string(), class_ty);
        }
        if let Some(fields) = class_field_info.get(class_name) {
            for (field_name, (_, field_ty)) in fields {
                if !type_ctx.locals.contains_key(field_name) {
                    type_ctx.add_local(field_name.clone(), field_ty.clone());
                }
            }
        }
    }
    // w91a(g08)：可见局部函数名以函数值类型入作用域（在函数体 let/var 扫描之前，
    // 使同名局部声明仍可遮蔽）。λ 体内直接调用外层局部函数 f 时据此把它作为
    // 捕获值（闭包对象指针）解析为函数类型的局部调用（call_indirect）。
    for (n, infos) in localfn_infos {
        if !type_ctx.locals.contains_key(n.as_str()) {
            if let Some(info) = infos.last() {
                type_ctx.add_local(n.clone(), local_fn_ast_type(info));
            }
        }
    }
    // 预扫描函数体中的 let/var 声明类型
    type_ctx.collect_locals_from_function(func);

    // w71b（D2）：实例方法/构造函数体内的 λ 返回类型推断必须带类上下文——
    // λ 体内的无前缀方法调用（`{ => inc() }`）按类方法返回类型推断。此前
    // 外层方法降低时 lambda_owner_class 为空，λ 表达式被推断为 `()->Int32`，
    // 而 λ 合成函数按类上下文推断为 `()->Int64`，call_indirect 签名失配 trap。
    if let Some(class_name) = current_class_name {
        if type_ctx.lambda_owner_class.is_none() {
            type_ctx.lambda_owner_class = Some(class_name.to_string());
        }
    }
    // w107c：静态作用域（静态方法/静态初始化块，或其内 λ）与实例方法体内的
    // 裸名 static 成员类型推断。lambda_static_class 供 infer_expr 解析裸
    // static 字段/属性/方法；实例方法也随之记录所属类（静态成员裸名在实例
    // 方法体内同样可见，lowering 端经 current_class 回退已按静态槽处理）。
    if type_ctx.lambda_static_class.is_none() {
        if let Some(cls) = current_static_class
            .map(|s| s.to_string())
            .or_else(|| current_class_name.map(|s| s.to_string()))
        {
            type_ctx.lambda_static_class = Some(cls);
        }
    }

    // w75b（项 1）：无返回标注的函数使用 sema 推断的返回类型（见 lower_program
    // 构建的 func_return_types 表），否则返回闭包/标量的函数会落成 Unit。
    // w89b：优先按 `name$arity` 取（同名不同 arity 的重载各自独立推断）。
    let arity_key = format!("{}${}", func.name, func.params.len());
    let return_ty = func
        .return_type
        .clone()
        .or_else(|| func_return_types.get(&arity_key).cloned())
        .or_else(|| func_return_types.get(&func.name).cloned())
        .unwrap_or(crate::ast::Type::Unit);
    let return_wasm = match &return_ty {
        crate::ast::Type::Unit | crate::ast::Type::Nothing => None,
        t => Some(gc_types.gc_wasm_ty(t)),
    };

    let mut ctx = LoweringContext::new(
        &type_ctx,
        func_indices,
        func_params,
        struct_field_offsets,
        class_field_offsets,
        class_field_info,
    );
    ctx.return_wasm_ty = return_wasm;
    ctx.return_ast_ty = Some(return_ty.clone());
    ctx.class_extends = class_extends.clone();
    ctx.class_init_info = class_init_info.clone();
    ctx.func_return_types = func_return_types.clone();
    ctx.func_ret_by_idx = func_ret_by_idx.clone();
    ctx.enum_defs = enum_defs.to_vec();
    ctx.lambda_counter = lambda_base;
    ctx.gc_types = gc_types.clone();
    ctx.static_field_types = static_field_types.clone();
    ctx.class_names = class_names.clone();
    ctx.current_static_class = current_static_class.map(|s| s.to_string());
    ctx.class_dispatch = class_dispatch.clone();
    ctx.current_func_name = Some(func.name.clone());
    ctx.overflow_mode = overflow_mode;
    ctx.fn_pkg_by_idx = fn_pkg_by_idx.clone();
    ctx.pkg_imports = pkg_imports.clone();
    ctx.current_fn_pkg = current_fn_pkg;
    // w58b：局部函数声明点构造闭包所需的合成信息，以及外层可变变量的装箱集合。
    ctx.local_funcs = localfn_infos
        .iter()
        .filter_map(|(k, v)| v.last().map(|i| (k.clone(), i.clone())))
        .collect();
    ctx.local_funcs_by_decl = localfn_by_decl.clone();
    ctx.boxed_vars = boxed_vars.clone();

    // 处理参数（分配局部变量索引，同时记录类型供赋值时强制类型转换）
    let mut params = Vec::new();
    for param in &func.params {
        let mut wasm_ty = gc_types.gc_wasm_ty(&param.ty);
        // w69b（D16）：类静态属性 getter 的 `this` 占位形参——此类 getter 由
        // parser 无条件附加 `this`（类型为类 Struct）。--gc 下其默认 wasm 类型
        // 为非空 GC ref，但类名调用 `Cls.prop` 无真实接收者。将静态 getter 的
        // this 放宽为可空 ref，使调用方传 `ref.null $Cls` 占位（getter 体内不读
        // this）。实例 getter 不受影响（保持非空；实例调用传真实对象仍可上调）。
        if param.name == "this" && static_prop_getters.contains(&func.name) {
            if let wasm_encoder::ValType::Ref(rt) = wasm_ty {
                wasm_ty = wasm_encoder::ValType::Ref(wasm_encoder::RefType {
                    nullable: true,
                    heap_type: rt.heap_type,
                });
            }
        }
        // 使用 alloc_local_typed 记录参数 WASM 类型，
        // 使 Stmt::Assign 对参数赋值时能正确插入类型强制转换（如 TCO 生成的 param = tmp）
        let local_idx = ctx.alloc_local_typed(param.name.clone(), wasm_ty);
        ctx.local_ast_types.insert(param.name.clone(), param.ty.clone());
        // w139a：接口类型的可迭代形参（`it: Iterable<T>` / `it: Iterator<T>`）
        // 登记到 user_iter_locals，供 for-in 走 iterator()/next() 协议（此前形参
        // 未登记 → for-in 退化为把对象当数组迭代，读 type-id 作长度）。
        if let Type::Struct(n, args) = &param.ty {
            if (n == "Iterator" || n == "Iterable") && !args.is_empty() {
                ctx.user_iter_locals.insert(
                    param.name.clone(),
                    (args[0].clone(), n == "Iterable", None),
                );
            }
        }
        params.push(CHIRParam {
            name: param.name.clone(),
            ty: param.ty.clone(),
            wasm_ty,
            local_idx,
        });
    }

    // 如果是类实例方法，设置隐式 this 字段访问上下文
    // 实例方法 params[0] 名为 "this"，且调用者提供了类名
    if let Some(class_name) = current_class_name {
        let is_init = func.name.starts_with("__") && func.name.ends_with("_init");
        if is_init {
            // init 函数：allocate this local after params（由 chir_codegen prologue 赋值）
            let this_wasm = gc_types.gc_wasm_ty(&crate::ast::Type::Struct(class_name.to_string(), vec![]));
            let this_idx = ctx.alloc_local_typed("this".to_string(), this_wasm);
            ctx.current_class = Some((class_name.to_string(), this_idx));
        } else if let Some(this_param) = params.first() {
            if this_param.name == "this" {
                ctx.current_class = Some((class_name.to_string(), this_param.local_idx));
            }
        }
    }

    // w58b: 被局部函数按引用捕获的参数 → 装箱为堆 cell，同名局部改指 cell 指针，
    // 使合成函数对 `var` 的修改能回写该参数槽（cjc 允许直接调用中捕获可变变量）。
    let mut prologue: Vec<crate::chir::CHIRStmt> = Vec::new();
    if !boxed_vars.is_empty() {
        let alloc_idx = *func_indices.get("__alloc").unwrap_or(&0);
        for param in &func.params {
            if !boxed_vars.contains(param.name.as_str()) {
                continue;
            }
            let pidx = match ctx.get_local(&param.name) {
                Some(i) => i,
                None => continue,
            };
            let wty = match &param.ty {
                Type::Unit | Type::Nothing => wasm_encoder::ValType::I32,
                t => t.to_wasm(),
            };
            let cell = ctx.alloc_local_typed(format!("__cell_{}", param.name), wasm_encoder::ValType::I32);
            ctx.rebind_local(&param.name, cell);
            let align = match wty {
                wasm_encoder::ValType::I64 | wasm_encoder::ValType::F64 => 3u32,
                _ => 2u32,
            };
            prologue.push(crate::chir::CHIRStmt::Let {
                local_idx: cell,
                value: crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Call {
                        func_idx: alloc_idx,
                        args: vec![crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Integer(8),
                            Type::Int32,
                            wasm_encoder::ValType::I32,
                        )],
                    },
                    Type::Int32,
                    wasm_encoder::ValType::I32,
                ),
            });
            prologue.push(crate::chir::CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::Store {
                    ptr: Box::new(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Local(cell),
                        Type::Int32,
                        wasm_encoder::ValType::I32,
                    )),
                    value: Box::new(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Local(pidx),
                        param.ty.clone(),
                        wty,
                    )),
                    offset: 0,
                    align,
                },
                Type::Unit,
                wasm_encoder::ValType::I32,
            )));
        }
    }

    // w55c: λ 捕获载入序言 —— 从首参 __env（闭包对象指针）按序读取捕获值，
    // 绑定到同名隐式局部，供 lambda 体引用。闭包对象布局：[fn_idx:i32][pad][cap0@8]...
    // 注意：捕获局部必须在降低函数体「之前」分配，否则函数体内的同名 Var 无法解析。
    if !lambda_caps.is_empty() {
        let env_idx = params.first().map(|p| p.local_idx)
            .ok_or_else(|| "lambda 缺少 __env 形参".to_string())?;
        for (i, (cname, cty)) in lambda_caps.iter().enumerate() {
            // w58b：引用捕获（可变变量）的槽存 cell 指针，标记为 boxed 后
            // 函数体内对该名的读写走 Load/Store 间接访问。
            if lambda_ref_caps.contains(cname.as_str()) {
                let lidx = ctx.alloc_local_typed(cname.clone(), wasm_encoder::ValType::I32);
                ctx.local_ast_types.insert(cname.clone(), cty.clone());
                ctx.boxed_vars.insert(cname.clone());
                prologue.push(crate::chir::CHIRStmt::Let {
                    local_idx: lidx,
                    value: crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Load {
                            ptr: Box::new(crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Local(env_idx),
                                Type::Int32, wasm_encoder::ValType::I32,
                            )),
                            offset: 8 + 8 * i as u32,
                            align: 2,
                        },
                        Type::Int32, wasm_encoder::ValType::I32,
                    ),
                });
                continue;
            }
            let wasm_ty = match cty {
                Type::Unit | Type::Nothing => wasm_encoder::ValType::I32,
                t => t.to_wasm(),
            };
            let lidx = ctx.alloc_local_typed(cname.clone(), wasm_ty);
            ctx.local_ast_types.insert(cname.clone(), cty.clone());
            let align = match wasm_ty {
                wasm_encoder::ValType::I64 | wasm_encoder::ValType::F64 => 3u32,
                _ => 2u32,
            };
            prologue.push(crate::chir::CHIRStmt::Let {
                local_idx: lidx,
                value: crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Load {
                        ptr: Box::new(crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Local(env_idx),
                            Type::Int32, wasm_encoder::ValType::I32,
                        )),
                        offset: 8 + 8 * i as u32,
                        align,
                    },
                    cty.clone(), wasm_ty,
                ),
            });
        }
    }

    // w147a：捕获链上的局部函数（含重载多槽）在合成函数体内按名注册闭包槽绑定，
    // 使 `g()` 体内 `f(1)` / `f(1,2)` 各自解析到捕获的对应重载闭包。信息来自
    // 捕获分析阶段记录的 cap_infos（不受本函数体内同名嵌套声明遮蔽）。
    if let Some(entries) = localfn_cap_infos.get(&func.name) {
        for (cap_name, orig, info) in entries {
            if let Some(idx) = ctx.get_local(cap_name) {
                ctx.local_fn_bindings
                    .entry(orig.clone())
                    .or_default()
                    .push(crate::chir::lower_expr::LocalFnBinding { slot: idx, info: info.clone() });
            }
        }
    }

    // w69a（D5）：λ 合成函数 —— 捕获的 this 作为隐式 receiver 上下文。
    // 常规实例方法/构造函数已在上方设置 current_class；λ 函数首参是 __env，
    // 其 this 来自捕获序言分配的局部，此处接为 receiver，使 λ 体内裸字段
    //（`n`→this.n）与裸方法调用（`inc()`→this.inc()）正确解析。
    if ctx.current_class.is_none() {
        if let Some(class_name) = current_class_name {
            if let Some(this_idx) = ctx.get_local("this") {
                let cls_ty = Type::Struct(class_name.to_string(), vec![]);
                ctx.current_class = Some((class_name.to_string(), this_idx));
                ctx.local_ast_types.insert("this".to_string(), cls_ty.clone());
                ctx.local_ast_types.insert("self".to_string(), cls_ty);
                ctx.rebind_local("self", this_idx);
            }
        }
    }

    // 转换函数体
    // w60a：注入顶层语句行旁路表（parser 记录），lower_stmts_to_block 会在每条
    // 顶层语句前写入运行期 `__exc_line`，供未捕获异常栈打印源码行号。
    ctx.pending_body_lines = crate::chir::srcmap::function_lines(&func.name);
    // w136b：返回类型为 Option<T> 时，顶层尾表达式按 Option 期望降低，使尾 if
    // 的各分支分别做 T→?T 提升（None 分支保持 None），避免整体再包一层。
    if LoweringContext::is_option_ast_type(&return_ty) {
        ctx.pending_tail_ret_expect = Some(return_ty.clone());
    }
    let mut body = ctx.lower_stmts_to_block(&func.body, Some(&return_ty))?;
    // w240a：外来函数（foreign func）在本编译器中无法链接真实实现（cjc 侧由
    // 链接器解析 libc/平台符号，cjwasm 无此能力）。此前它们被当作空体函数降低，
    // 调用时静默返回 0，用户程序得到错误结果且无任何提示。这里分两类处理：
    //   1) 语义简单且与平台无关的字节交换 `CJ_Bswap16/32/64`：直接给出按位
    //      重排的正确实现；
    //   2) 其余：调用时以明确的异常信息终止（不再静默返回默认值）。
    if func.extern_import.is_some() {
        body.stmts.clear();
        body.result = None;
        let ext_arity_key = format!("{}${}", func.name, func.params.len());
        let ext_ret_ty = func
            .return_type
            .clone()
            .or_else(|| func_return_types.get(&ext_arity_key).cloned())
            .or_else(|| func_return_types.get(&func.name).cloned())
            .unwrap_or(Type::Unit);
        let ext_ret_wasm = match &ext_ret_ty {
            Type::Unit | Type::Nothing => None,
            t => Some(t.to_wasm()),
        };
        // w240a：`strlen(CString)` —— 本实现把 CString 表示为字符串值
        // （LibC.mallocCString(s) 取 s 本身，布局 [len:i32 @0][utf8 bytes]），
        // 因此 strlen 即字符串字节长度（平台无关，直接给出正确实现）。
        let strlen_str_arg = func.name == "strlen"
            && params
                .first()
                .map(|p| {
                    p.wasm_ty == wasm_encoder::ValType::I32
                        && (matches!(&p.ty, Type::String)
                            || matches!(&p.ty, Type::Struct(n, _) if n == "CString"))
                })
                .unwrap_or(false);
        if let Some(width) = foreign_bswap_width(&func.name) {
            if let Some(p) = params.first() {
                let x = crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Local(p.local_idx),
                    p.ty.clone(),
                    p.wasm_ty,
                );
                let e = build_bswap_expr(
                    &ctx, x, width, &ext_ret_ty, ext_ret_wasm.unwrap_or(wasm_encoder::ValType::I64));
                body.result = Some(Box::new(e));
            }
        } else if strlen_str_arg {
            let p = &params[0];
            let len32 = crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::Load {
                    ptr: Box::new(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Local(p.local_idx),
                        p.ty.clone(),
                        p.wasm_ty,
                    )),
                    offset: 0,
                    align: 2,
                },
                Type::Int32,
                wasm_encoder::ValType::I32,
            );
            let ret_w = ext_ret_wasm.unwrap_or(wasm_encoder::ValType::I64);
            let len_ret = crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::Cast {
                    expr: Box::new(len32),
                    from_ty: wasm_encoder::ValType::I32,
                    to_ty: ret_w,
                },
                ext_ret_ty.clone(),
                ret_w,
            );
            body.result = Some(Box::new(len_ret));
        } else {
            let msg = format!("foreign function '{}' is not implemented", func.name);
            let raise = ctx.build_raise_exc_block_ex(&msg, "Exception", false, None);
            body.stmts.push(crate::chir::CHIRStmt::Expr(raise));
            if let Some(w) = ext_ret_wasm {
                let zero = match w {
                    wasm_encoder::ValType::I64 => crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Integer(0), Type::Int64, wasm_encoder::ValType::I64),
                    wasm_encoder::ValType::F64 => crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Float(0.0), Type::Float64, wasm_encoder::ValType::F64),
                    wasm_encoder::ValType::F32 => crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Float32(0.0), Type::Float32, wasm_encoder::ValType::F32),
                    _ => crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Integer(0), Type::Int32, wasm_encoder::ValType::I32),
                };
                body.result = Some(Box::new(zero));
            }
        }
    }
    // w125c：隐式返回（尾表达式）按声明返回类型做 T→?T 提升。
    ctx.coerce_tail_implicit_option(&mut body, &return_ty)?;
    if !prologue.is_empty() {
        body.stmts.splice(0..0, prologue);
    }
    // 返回类型（w75b：无标注时使用 sema 推断；w89b：优先按 name$arity）
    let arity_key = format!("{}${}", func.name, func.params.len());
    let return_ty = func
        .return_type
        .clone()
        .or_else(|| func_return_types.get(&arity_key).cloned())
        .or_else(|| func_return_types.get(&func.name).cloned())
        .unwrap_or(Type::Unit);

    // w59b：main 末尾补未捕获异常检查（跨函数传播到 main 的异常以 stderr + 退出码 1
    // 终止，而非静默返回）。
    //
    // w215a：codegen 先发射 `block.stmts`、再发射 `block.result`（尾表达式）。
    // 若 main 的尾表达式本身在被调函数中抛出异常，守卫若留在 stmts 里会先于尾
    // 表达式执行——异常标志在守卫之后才置位，最终落到 codegen 的 unreachable
    // trap（rc 134），而非优雅的 stderr + 退出码 1。故先把尾表达式前移为语句
    // （Unit 返回时丢弃）或临时局部（值返回时保留），使守卫确实最后执行。
    if func.name == "main" {
        if let Some(r) = body.result.take() {
            let is_unit_ret = matches!(return_ty, Type::Unit | Type::Nothing);
            if is_unit_ret {
                body.stmts.push(crate::chir::CHIRStmt::Expr(*r));
            } else {
                let wasm_ty = r.wasm_ty;
                let ty = r.ty.clone();
                let tmp = ctx.alloc_local_typed("__main_tail".to_string(), wasm_ty);
                body.stmts.push(crate::chir::CHIRStmt::Let {
                    local_idx: tmp,
                    value: *r,
                });
                body.result = Some(Box::new(crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Local(tmp),
                    ty,
                    wasm_ty,
                )));
            }
        }
        body.stmts.push(ctx.main_uncaught_guard());
    }

    let return_wasm_ty = match &return_ty {
        Type::Unit | Type::Nothing => wasm_encoder::ValType::I32, // 占位，Unit 函数无返回值
        t => gc_types.gc_wasm_ty(t),
    };

    Ok(CHIRFunction {
        name: func.name.clone(),
        params,
        return_ty,
        return_wasm_ty,
        locals: Vec::new(),
        body,
        local_wasm_types: ctx.local_wasm_tys.clone(),
        overflow_mode,
    })
}

/// w74d：直接实现至少一个接口的（可实例化）结构体名（确定性排序）。
///
/// w76b（D4）：接口实现的泛型实参是否仍含未代入的类型形参（泛型模板定义）。
/// 此类实例不可实例化，跳过默认方法特化合成。
fn iface_arg_contains_type_param(ty: &Type) -> bool {
    match ty {
        Type::TypeParam(_) | Type::This => true,
        Type::Array(t) | Type::VArray(t, _) | Type::Option(t) | Type::Slice(t) => {
            iface_arg_contains_type_param(t)
        }
        Type::Struct(_, args) | Type::Tuple(args) => {
            args.iter().any(iface_arg_contains_type_param)
        }
        Type::Map(k, v) => {
            iface_arg_contains_type_param(k) || iface_arg_contains_type_param(v)
        }
        Type::Function { params, ret } => {
            params.iter().any(iface_arg_contains_type_param)
                || ret.as_ref().as_ref().map_or(false, iface_arg_contains_type_param)
        }
        _ => false,
    }
}

/// 解析器把结构体的 `<: I1 & I2` 记入 constraints（param = 结构体名，bounds =
/// 接口名）；泛型结构体的单态化实例（`Wrap$Int64`）的 constraints 由单态化保留
/// 并替换泛型实参，未保留时回退到基模板 `Wrap` 的接口约束。这些结构体实例带
/// 4B RTTI 头（独立 type-id 命名空间，从 10001 起），使经接口类型调用时可与类
/// 一样按运行期 type-id 派发。lowering 与 codegen 必须使用本函数以保证 type-id
/// 与字段布局一致。
pub fn struct_rtti_names(structs: &[crate::ast::StructDef]) -> Vec<String> {
    let mut ifaces: HashMap<String, Vec<String>> = HashMap::new();
    for s in structs {
        for c in &s.constraints {
            if c.param == s.name {
                let v = ifaces.entry(s.name.clone()).or_default();
                for b in &c.bounds {
                    if !v.iter().any(|x| x == b) {
                        v.push(b.clone());
                    }
                }
            }
        }
    }
    let lookup = |name: &str| -> Vec<String> {
        if let Some(v) = ifaces.get(name) {
            return v.clone();
        }
        if let Some(base) = name.split('$').next() {
            return ifaces.get(base).cloned().unwrap_or_default();
        }
        Vec::new()
    };
    let mut names: Vec<String> = structs
        .iter()
        .filter(|s| s.type_params.is_empty())
        .filter(|s| !lookup(&s.name).is_empty())
        .map(|s| s.name.clone())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// w107c：`name` 是否为泛型类型的单态化实例名（`Base$Inst...`，且 `Base` 是
/// program 中带类型参数的 class/struct）。实例与基类型共享 static 字段槽，
/// 初始化器只按基类型生成一次。
fn is_monomorph_instance_name(name: &str, program: &Program) -> bool {
    if let Some(base) = name.split('$').next() {
        if base != name {
            return program.classes.iter().any(|c| c.name == base && !c.type_params.is_empty())
                || program.structs.iter().any(|s| s.name == base && !s.type_params.is_empty());
        }
    }
    false
}

/// w104a：为给定类型（class 或 struct）的 static 字段初始化器生成
/// `Name.__static_fields_init` 函数。函数体内按声明序对每个带默认值的 static
/// 字段生成 `Name.field = <default>` 赋值；无此初始化器时返回 None。
/// class 与 struct 共用本助手（此前仅 class 生成，struct 的 static 字段初值
/// 留在 wasm 全局零值上，导致 `S.staticLet` 读到 0 而非默认值）。
fn build_static_fields_init_func(name: &str, fields: &[crate::ast::FieldDef]) -> Option<Function> {
    let stmts: Vec<crate::ast::Stmt> = fields.iter()
        .filter(|f| f.is_static)
        .filter_map(|f| f.default.as_ref().map(|d| (f.name.clone(), d.clone())))
        .map(|(fname, def)| crate::ast::Stmt::Assign {
            target: crate::ast::AssignTarget::Field {
                object: name.to_string(),
                field: fname,
            },
            value: def,
        })
        .collect();
    if stmts.is_empty() {
        None
    } else {
        Some(Function {
            is_unsafe: false,
            is_mut: false,
            is_c_func: false,
            is_const: false,
            visibility: crate::ast::Visibility::Public,
            name: format!("{}.__static_fields_init", name),
            type_params: vec![],
            constraints: vec![],
            params: vec![],
            return_type: Some(Type::Unit),
            throws: None,
            body: stmts,
            extern_import: None,
        })
    }
}

/// 降低程序
/// w139a：用户 `iterator()` 产出物形态。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum IterProducerKind {
    /// 内建数组迭代器三元组 `[游标@0][长度@4][数据@8]`。
    Builtin,
    /// 用户迭代器对象（对象首字 type-id，`next()` 按接口虚派发）。
    User,
}

/// w139a：沿类继承链（extends）查找带函数体的方法定义。接口默认方法不参与
/// `iterator()` 产出物分类（接口静态类型下实现者未知，保守返回 None）。
fn find_class_method<'a>(
    program: &'a Program,
    class_name: &str,
    method: &str,
    depth: usize,
) -> Option<&'a crate::ast::Function> {
    if depth > 16 {
        return None;
    }
    let c = program
        .classes
        .iter()
        .find(|c| c.name == class_name)
        .or_else(|| {
            let base = class_name.split('$').next().unwrap_or(class_name);
            program.classes.iter().find(|c| c.name == base)
        })?;
    if let Some(m) = c.methods.iter().find(|m| {
        m.has_body
            && (m.func.name == method
                || m.func.name.rsplit('.').next().map_or(false, |s| s == method))
    }) {
        return Some(&m.func);
    }
    if let Some(p) = &c.extends {
        return find_class_method(program, p, method, depth + 1);
    }
    None
}

/// w139a：判定某类型作为 `iterator()` 接收者时，产出的迭代器对象形态。
fn classify_iter_receiver_ty(
    cd: &ClassDispatchInfo,
    program: &Program,
    ty: &Type,
    depth: usize,
) -> Option<IterProducerKind> {
    match ty {
        Type::Array(_) | Type::VArray(_, _) => Some(IterProducerKind::Builtin),
        Type::Struct(n, _) if n == "ArrayList" || n == "ArrayStack" || n == "LinkedList" => {
            Some(IterProducerKind::Builtin)
        }
        Type::Struct(n, _) => classify_iter_producer(cd, program, n, depth + 1),
        _ => None,
    }
}

/// w139a：分类用户类 `iterator()` 方法体的返回形态（Builtin / User）。
/// 所有返回路径一致才给出结论；任一返回路径无法静态判定（或相互矛盾）返回 None。
/// 典型：
/// - `return data.iterator()`（data: Array/VArray/ArrayList）→ Builtin；
/// - `return ArrIter<T>(data)`（ArrIter 实现 Iterator）→ User；
/// - `return inner.iterator()`（inner: Iterable 接口）→ Unknown（None）。
fn classify_iter_producer(
    cd: &ClassDispatchInfo,
    program: &Program,
    class_name: &str,
    depth: usize,
) -> Option<IterProducerKind> {
    if depth > 8 {
        return None;
    }
    let def = program
        .classes
        .iter()
        .find(|c| c.name == class_name)
        .or_else(|| {
            let base = class_name.split('$').next().unwrap_or(class_name);
            program.classes.iter().find(|c| c.name == base)
        })?;
    let m = find_class_method(program, class_name, "iterator", 0)?;
    let mut rets: Vec<&crate::ast::Expr> = Vec::new();
    let n = m.body.len();
    for (i, s) in m.body.iter().enumerate() {
        match s {
            crate::ast::Stmt::Return(Some(e)) => rets.push(e),
            crate::ast::Stmt::Expr(e) if i + 1 == n => rets.push(e),
            _ => {}
        }
    }
    if rets.is_empty() {
        return None;
    }
    let mut kind: Option<IterProducerKind> = None;
    for e in rets {
        let k = classify_iter_ret_expr(cd, program, def, e, depth)?;
        match kind {
            Some(prev) if prev != k => return None,
            _ => kind = Some(k),
        }
    }
    kind
}

/// w139a：分类单条 `iterator()` 返回表达式的产出形态。
fn classify_iter_ret_expr(
    cd: &ClassDispatchInfo,
    program: &Program,
    def: &crate::ast::ClassDef,
    e: &crate::ast::Expr,
    depth: usize,
) -> Option<IterProducerKind> {
    use crate::ast::Expr as E;
    match e {
        E::MethodCall {
            object,
            method,
            args,
            ..
        } if method == "iterator" && args.is_empty() => {
            let oty = match object.as_ref() {
                E::Var(n) if n == "this" || n == "self" => {
                    Some(Type::Struct(def.name.clone(), vec![]))
                }
                E::Var(n) => def
                    .fields
                    .iter()
                    .find(|f| &f.name == n)
                    .map(|f| f.ty.clone()),
                _ => None,
            }?;
            classify_iter_receiver_ty(cd, program, &oty, depth)
        }
        E::ConstructorCall { name, .. } | E::Call { name, .. } => {
            if cd.is_subtype(name, "Iterator") {
                Some(IterProducerKind::User)
            } else {
                None
            }
        }
        E::Var(n) => {
            if n == "this" || n == "self" {
                return if cd.is_subtype(&def.name, "Iterator") {
                    Some(IterProducerKind::User)
                } else {
                    None
                };
            }
            let ty = def.fields.iter().find(|f| &f.name == n)?.ty.clone();
            match &ty {
                Type::Struct(n2, _) if cd.is_subtype(n2, "Iterator") => {
                    Some(IterProducerKind::User)
                }
                _ => None,
            }
        }
        E::If {
            then_branch,
            else_branch,
            ..
        } => {
            let a = classify_iter_ret_expr(cd, program, def, then_branch, depth)?;
            let eb = else_branch.as_ref()?;
            let b = classify_iter_ret_expr(cd, program, def, eb, depth)?;
            if a == b {
                Some(a)
            } else {
                None
            }
        }
        E::Block(stmts, tail) => {
            let mut kind: Option<IterProducerKind> = None;
            let bn = stmts.len();
            let mut push = |x: &crate::ast::Expr| -> Option<()> {
                let k = classify_iter_ret_expr(cd, program, def, x, depth)?;
                match kind {
                    Some(prev) if prev != k => None,
                    _ => {
                        kind = Some(k);
                        Some(())
                    }
                }
            };
            for (i, s) in stmts.iter().enumerate() {
                match s {
                    crate::ast::Stmt::Return(Some(x)) => push(x)?,
                    crate::ast::Stmt::Expr(x) if i + 1 == bn => push(x)?,
                    _ => {}
                }
            }
            if let Some(t) = tail {
                push(t)?;
            }
            kind
        }
        _ => None,
    }
}

pub fn lower_program(program: &Program) -> Result<CHIRProgram, String> {
    // w58a：若程序未自定义 `Exception` 类，注入合成基类
    //（字段 `message: String` + `init(message)`）。使 `Exception.message`、
    // `class X <: Exception` 的 `super(m)`、以及裸 `Exception(...)` 构造均可用。
    // w61a：同时注册内建异常子类（Overflow/IndexOutOfBounds/Arithmetic/
    // NegativeArraySize/ConcurrentModification），各自独立 type-id 并挂到
    // Exception 继承链上，使 `catch (e: OverflowException)` 等可做运行期类型匹配。
    let synthesized;
    let needs_exc = program_uses_exception(program)
        || program.classes.iter().any(|c| c.name == "Exception");
    let program: &Program = if !needs_exc {
        program
    } else {
        let mut p = program.clone();
        if !p.classes.iter().any(|c| c.name == "Exception") {
            p.classes.push(synthetic_exception_class());
        }
        for name in BUILTIN_EXCEPTION_SUBTYPES {
            if !p.classes.iter().any(|c| c.name == *name) {
                p.classes.push(synthetic_exception_subclass(name));
            }
        }
        synthesized = p;
        &synthesized
    };
    // 构建类型推断上下文
    let type_ctx = TypeInferenceContext::from_program(program);
    // G1：WasmGC 类型映射（仅 --gc 下登记叶子类；否则为空表，行为不变）
    let mut gc_types = GcTypeMap::build(program);

    // G1 安全网：线性侧容器（Array/Option/...）仍存 i32 指针，不得承载 ref。
    // 降落后扫描 CHIR，若某已登记类出现在容器类型中（包括推断出的
    // `[C(...)]` / `Array<C>(...)`，无显式注解的场合），将其移出映射并重降。
    for _ in 0..8 {
        let chir = match lower_program_with(program, &type_ctx, &gc_types) {
            Ok(c) => c,
            Err(e) => {
                // G8b：GC String 是受限子集。若 lowering 报错（典型为使用了非核心
                // String 方法或 String 进入未预见的线性位置），整程序回退线性
                // String 后重降一次——回退后 `gc_string()` 为 false，同样的错误
                // 若仍出现则向上返回，不会死循环。
                if gc_types.gc_string() {
                    if std::env::var("CJWASM_GC_DEBUG").is_ok() {
                        eprintln!("[gc] lowering 失败 → GC String 回退线性: {}", e);
                    }
                    gc_types.disable_string();
                    continue;
                }
                return Err(e);
            }
        };
        if gc_types.structs.is_empty() && gc_types.any_box_index().is_none()
            && !gc_types.gc_string()
        {
            return Ok(chir);
        }
        let mut bad: std::collections::HashSet<String> = std::collections::HashSet::new();
        for f in &chir.functions {
            collect_chir_unsafe(&f.body, &gc_types, &mut bad);
        }
        if std::env::var("CJWASM_GC_DEBUG").is_ok() {
            eprintln!("[gc] safety scan bad={:?}", bad);
        }
        // 调试：安全网命中时转储本轮 CHIR（定位泄漏源，输出量大，按需开启）。
        if !bad.is_empty() && std::env::var("CJWASM_GC_DUMP_CHIR_BAD").is_ok() {
            eprintln!("{:#?}", chir);
        }
        if bad.is_empty() {
            if std::env::var("CJWASM_DUMP_CHIR").is_ok() {
                eprintln!("{:#?}", chir);
            }
            return Ok(chir);
        }
        // G6：整体回退该类及其子类，并紧凑重排剩余类型索引。
        // G8/--gc 补强：String ref 被写入线性槽（典型：`Any` 线性盒
        // `[tag][payload]` 装载 String）时，wasm 会因 ref→i32 存储类型不符而
        // 非法。此处与类安全网同构：整程序 String 回退线性后重降一次。
        if bad.remove(STRING_REF_LEAK) {
            if gc_types.gc_string() {
                gc_types.disable_string();
                continue;
            }
        }
        // 任务包 #4（2.2-1）：`ArrayList<T_ref>` 的 GC struct ref 泄漏进线性槽 →
        // **按载荷族回退**：只把该元素族的 ArrayList 退回线性，保留元素类/String/
        // Any 的全局 GC 表示。多个族逐一回退后重降。
        {
            let al_keys: Vec<String> = bad
                .iter()
                .filter_map(|s| s.strip_prefix(ARRAYLIST_REF_LEAK_PREFIX).map(str::to_string))
                .collect();
            if !al_keys.is_empty() {
                let mut changed = false;
                for k in &al_keys {
                    bad.remove(&format!("{}{}", ARRAYLIST_REF_LEAK_PREFIX, k));
                    if gc_types.fallback_arraylist_family(k) {
                        changed = true;
                        if std::env::var("CJWASM_GC_DEBUG").is_ok() {
                            eprintln!("[gc] ArrayList ref leak → 回退载荷族 {}", k);
                        }
                    }
                }
                if changed {
                    continue;
                }
            }
        }
        // §10（A4）：Any GC 盒 ref 泄漏进线性槽 → 回退线性 Any 盒。
        // 注：ArrayList<Any> 的 ref 泄漏已在上方按载荷族单独回退；能走到这里的
        // 是「裸 Any 值」进入线性槽（如泛型单态化 linear struct 字段），无法按
        // 容器切分，只能整程序回退 Any 盒。
        if bad.remove(ANY_REF_LEAK) {
            if gc_types.any_box_index().is_some() {
                gc_types.disable_any_box();
                continue;
            }
        }
        let excluded = bad.clone();
        gc_types.exclude(&bad);
        // 阶段 24a：若刚移出 GC 的类实现接口而接口原型仍开着，ref/线性混用 →
        // 关闭原型并整体重降（b110a_big 的 Array<Any> 回退级联）。
        if gc_types.retreat_proto_if_impl_excluded(program, &excluded) {
            continue;
        }
    }
    lower_program_with(program, &type_ctx, &gc_types)
}

/// 收集 CHIR 中「出现在线性容器类型里的已登记类」。
/// 哨兵：某 String ref 被写入线性槽（`Any` 线性盒等）。非类名，触发 String 回退。
const STRING_REF_LEAK: &str = "\u{0}__gc_string_ref_leak";
/// §10（A4）：`Any` GC 盒 ref 被写入线性槽（线性内存 Store/全局/字段/数组、ref→i32
/// 强转）→ 整程序 `Any` 回退为线性盒。
const ANY_REF_LEAK: &str = "\u{0}__gc_any_ref_leak";
/// 任务包 #4（2.2-1）：某个 `ArrayList<T_ref>` 的 GC struct ref 被写入线性槽。
/// 后缀为元素族的 mangle 名；安全网据此**只回退该载荷族**（ArrayList<T> 退回线性），
/// 而不牵连元素类/String/Any 的整体表示。前缀 + key 构成集合元素。
const ARRAYLIST_REF_LEAK_PREFIX: &str = "\u{0}__gc_arraylist_ref_leak:";

fn collect_chir_unsafe(
    block: &crate::chir::CHIRBlock,
    map: &GcTypeMap,
    out: &mut std::collections::HashSet<String>,
) {
    let mut scan_expr = |e: &crate::chir::CHIRExpr,
                         out: &mut std::collections::HashSet<String>| {
        fn inner_ty(ty: &Type, map: &GcTypeMap, out: &mut std::collections::HashSet<String>) {
            match ty {
                Type::Array(t) | Type::VArray(t, _) => {
                    // G3：Array 仍是线性容器 → 其中类必须回退；G4 起 Array<类> 迁移。
                    if !crate::chir::gc::GC4_ARRAYS {
                        mark_inner(t, map, out)
                    }
                }
                Type::Slice(t) => mark_inner(t, map, out),
                Type::Option(t) => {
                    // G3：Option<类> 是可空 ref；但 Option<线性容器> 仍要检查其内部。
                    if !matches!(t.as_ref(), Type::Struct(_, _)) {
                        inner_ty(t, map, out)
                    }
                }
                Type::Result(a, b) | Type::Map(a, b) => {
                    mark_inner(a, map, out);
                    mark_inner(b, map, out);
                }
                Type::Tuple(ts) => {
                    for t in ts {
                        mark_inner(t, map, out);
                    }
                }
                // 函数/lambda 值不是线性容器：其参数/返回类型不占据线性槽位。
                // （compat 闭包降低会为 lambda 产出 Function 类型表达式；若按
                //  线性容器处理，会把 lambda 返回的类误判为 unsafe 从而整体禁用
                //  该类 GC——例如 `Array<C>(n, {i => C(i)})`。与 G6 基线一致。）
                Type::Function { .. } => {}
                _ => {}
            }
        }
        fn mark_inner(ty: &Type, map: &GcTypeMap, out: &mut std::collections::HashSet<String>) {
            match ty {
                Type::Struct(name, _) => {
                    if map.structs.contains_key(name) {
                        out.insert(name.clone());
                    }
                }
                _ => inner_ty(ty, map, out),
            }
        }
        inner_ty(&e.ty, map, out);
        collect_chir_expr(e, map, out);
    };
    for st in &block.stmts {
        match st {
            crate::chir::CHIRStmt::Let { value, .. } => scan_expr(value, out),
            crate::chir::CHIRStmt::Assign { target, value } => {
                scan_expr(value, out);
                match target {
                    crate::chir::CHIRLValue::Global(_) => {
                        // 全局（static 字段 / __exc_val 等）是线性 i32 槽：ref 不得写入。
                        // 仅当值本身是 ref 才会写入 ref；由 GC 读出的标量（如
                        // `FieldGet` 的 I64 结果）其接收者 ref 只是被消费，非泄漏。
                        if matches!(value.wasm_ty, ValType::Ref(_)) {
                            collect_ref_class_in_expr(value, map, out);
                        }
                    }
                    crate::chir::CHIRLValue::Field { object, .. } => {
                        scan_expr(object, out);
                        if !matches!(object.wasm_ty, ValType::Ref(_))
                            && matches!(value.wasm_ty, ValType::Ref(_))
                        {
                            collect_ref_class_in_expr(value, map, out);
                        }
                    }
                    crate::chir::CHIRLValue::Index { array, index } => {
                        scan_expr(array, out);
                        scan_expr(index, out);
                        if !matches!(array.wasm_ty, ValType::Ref(_))
                            && matches!(value.wasm_ty, ValType::Ref(_))
                        {
                            collect_ref_class_in_expr(value, map, out);
                        }
                    }
                    _ => {}
                }
            }
            crate::chir::CHIRStmt::Expr(e) => scan_expr(e, out),
            crate::chir::CHIRStmt::Return(Some(e)) => scan_expr(e, out),
            crate::chir::CHIRStmt::While { cond, body } => {
                scan_expr(cond, out);
                collect_chir_unsafe(body, map, out);
            }
            crate::chir::CHIRStmt::Loop { body } => collect_chir_unsafe(body, map, out),
            _ => {}
        }
    }
    if let Some(r) = &block.result {
        scan_expr(r, out);
    }
}

fn collect_chir_expr(
    e: &crate::chir::CHIRExpr,
    map: &GcTypeMap,
    out: &mut std::collections::HashSet<String>,
) {
    use crate::chir::CHIRExprKind as K;
    let scan = |x: &crate::chir::CHIRExpr, out: &mut std::collections::HashSet<String>| {
        if let Type::Struct(name, _) = &x.ty {
            // 直接裸露的类值不构成问题（GC 路径）；仅容器型有问题
        }
        let mut tmp: std::collections::HashSet<String> = std::collections::HashSet::new();
        collect_chir_expr(x, map, &mut tmp);
        out.extend(tmp);
        // 容器类型检查
        fn check(
            ty: &Type,
            map: &GcTypeMap,
            out: &mut std::collections::HashSet<String>,
        ) {
            fn walk(
                ty: &Type,
                map: &GcTypeMap,
                out: &mut std::collections::HashSet<String>,
            ) {
                match ty {
                    Type::Struct(name, _) => {
                        if map.structs.contains_key(name) {
                            out.insert(name.clone());
                        }
                    }
                    Type::Array(t) | Type::VArray(t, _) => {
                        if !crate::chir::gc::GC4_ARRAYS {
                            walk(t, map, out)
                        }
                    }
                    Type::Slice(t) => walk(t, map, out),
                    Type::Option(t) => {
                        if !matches!(t.as_ref(), Type::Struct(_, _)) {
                            walk(t, map, out)
                        }
                    }
                    Type::Result(a, b) | Type::Map(a, b) => {
                        walk(a, map, out);
                        walk(b, map, out);
                    }
                    Type::Tuple(ts) => {
                        for t in ts {
                            walk(t, map, out);
                        }
                    }
                    // 函数/lambda 值不是线性容器（见上方 inner_ty 同名说明）。
                    Type::Function { .. } => {}
                    _ => {}
                }
            }
            match ty {
                Type::Array(_) | Type::VArray(_, _) | Type::Option(_) | Type::Slice(_)
                | Type::Result(_, _) | Type::Map(_, _) | Type::Tuple(_) => walk(ty, map, out),
                _ => {}
            }
        }
        check(&x.ty, map, out);
    };
    match &e.kind {
        K::Binary { left, right, .. } => { scan(left, out); scan(right, out); }
        K::Unary { expr, .. } => scan(expr, out),
        K::Call { args, .. } => { for a in args { scan(a, out); } }
        K::MethodCall { receiver, args, .. } => { scan(receiver, out); for a in args { scan(a, out); } }
        K::Load { ptr, .. } => scan(ptr, out),
        K::Store { ptr, value, .. } => {
            scan(ptr, out); scan(value, out);
            // Store 恒写线性内存：仅当值本身是 ref 才构成 R2 泄漏；由 GC 读
            // （FieldGet/ArrayGet 等）得出的标量，其接收者 ref 只是被消费。
            if matches!(value.wasm_ty, ValType::Ref(_)) {
                collect_ref_class_in_expr(value, map, out);
            }
            // String ref 写入线性槽（如 Any 线性盒 payload）→ String 回退。
            if matches!(value.wasm_ty, ValType::Ref(_))
                && matches!(value.ty, Type::String)
            {
                out.insert(STRING_REF_LEAK.to_string());
            }
        }
        K::If { cond, then_block, else_block } => {
            scan(cond, out);
            collect_chir_unsafe(then_block, map, out);
            if let Some(b) = else_block { collect_chir_unsafe(b, map, out); }
        }
        K::Match { subject, arms } => {
            scan(subject, out);
            for arm in arms { collect_chir_unsafe(&arm.body, map, out); }
        }
        K::Block(b) => collect_chir_unsafe(b, map, out),
        K::Cast { expr, from_ty, to_ty } => {
            scan(expr, out);
            // ref → 非 ref 的强制转换（emit_cast 对 Ref 无指令）必然把 ref 塞进
            // 线性槽；回溯内层 ref 类并回退。
            if matches!(from_ty, ValType::Ref(_)) && !matches!(to_ty, ValType::Ref(_)) {
                collect_ref_class_in_expr(expr, map, out);
                // String ref 被强转为线性 i32（Any 盒）→ String 回退。
                if matches!(expr.ty, Type::String) {
                    out.insert(STRING_REF_LEAK.to_string());
                }
            }
        }
        K::ArrayNew { len, init } => { scan(len, out); scan(init, out); }
        K::ArrayLiteral { elements } => { for el in elements { scan(el, out); } }
        K::ArrayGet { array, index } => { scan(array, out); scan(index, out); }
        K::ArraySet { array, index, value } => {
            scan(array, out); scan(index, out); scan(value, out);
            // 线性数组（非 GC array ref）的元素是线性槽：ref 值不得写入。
            if !matches!(array.wasm_ty, ValType::Ref(_))
                && matches!(value.wasm_ty, ValType::Ref(_))
            {
                collect_ref_class_in_expr(value, map, out);
            }
        }
        K::TupleNew { elements } => { for el in elements { scan(el, out); } }
        K::TupleGet { tuple, .. } => scan(tuple, out),
        K::StructNew { fields, .. } => { for (_, f) in fields { scan(f, out); } }
        K::FieldGet { object, .. } => scan(object, out),
        K::FieldSet { object, value, .. } => {
            scan(object, out); scan(value, out);
            // 非 ref 对象（线性布局类）的字段是线性槽：ref 值不得写入。
            if !matches!(object.wasm_ty, ValType::Ref(_))
                && matches!(value.wasm_ty, ValType::Ref(_))
            {
                collect_ref_class_in_expr(value, map, out);
            }
        }
        K::Print { arg, .. } => { if let Some(a) = arg { scan(a, out); } }
        K::MathUnary { arg, .. } => scan(arg, out),
        K::MathBinary { left, right, .. } => { scan(left, out); scan(right, out); }
        K::BuiltinAbs { val, .. } => scan(val, out),
        K::BuiltinCompareTo { left, right } => { scan(left, out); scan(right, out); }
        K::BuiltinStringIsEmpty { val } => scan(val, out),
        K::CallIndirect { args, callee, .. } => { for a in args { scan(a, out); } scan(callee, out); }
        // G7：is/as 的 GC 路径节点——递归扫描其主体。
        K::RefTest { expr, .. } | K::RefCast { expr, .. } => scan(expr, out),
        _ => {}
    }
}

/// 把一个「Ref 类型」的 AST 类型展开为其中可能映射为 GC ref 的类名集合。
/// 覆盖裸类 `Struct`、可空 `Option<类>`、以及 `Array<类>`（GC array ref）。
fn ref_class_names(ty: &Type, map: &GcTypeMap, out: &mut std::collections::HashSet<String>) {
    match ty {
        Type::Struct(name, args) => {
            // §10（A4）：Any GC 盒 ref 进入线性槽 → 触发线性回退。
            if name == "Any" && args.is_empty() && map.any_box_index().is_some() {
                out.insert(ANY_REF_LEAK.to_string());
            } else if map.structs.contains_key(name) {
                out.insert(name.clone());
            } else if name == "ArrayList" && args.len() == 1 {
                // 任务包 #4（2.2-1）：`ArrayList<T_ref>` GC struct ref 进入线性槽
                // → 只回退该元素族（把该 ArrayList 退回线性），不牵连元素类/
                // String/Any 的全局表示。键经 GcTypeMap 单源派生。
                let key = GcTypeMap::arraylist_elem_key(&args[0]);
                if map.arraylists.contains_key(&key) {
                    out.insert(format!("{}{}", ARRAYLIST_REF_LEAK_PREFIX, key));
                    // 元素为 Any 时同时是 Any 盒泄漏语境：交由族回退处理，
                    // 不额外置 ANY_REF_LEAK（否则会整程序禁用 Any 盒）。
                } else {
                    ref_class_names(&args[0], map, out);
                }
            } else if name == "Option" && args.len() == 1 {
                ref_class_names(&args[0], map, out);
            }
        }
        Type::Option(t) => ref_class_names(t, map, out),
        Type::Array(t) | Type::VArray(t, _) => ref_class_names(t, map, out),
        _ => {}
    }
}

/// 收集子树中「Ref 类型且映射为 GC 类」的类名。用于检测 ref 被写入线性槽
/// （线性内存 Store、i32 全局/静态字段、非 ref 对象的字段、线性数组元素）——
/// 这违反「ref 不得进线性内存」（PLAN 红线 R2），必须把该类移出 GC 候选。
/// 仅递归求值位置（block/if/match 的结果），语句位置由 `collect_chir_unsafe` 另行扫描。
fn collect_ref_class_in_expr(
    e: &crate::chir::CHIRExpr,
    map: &GcTypeMap,
    out: &mut std::collections::HashSet<String>,
) {
    use crate::chir::CHIRExprKind as K;
    if matches!(e.wasm_ty, ValType::Ref(_)) {
        ref_class_names(&e.ty, map, out);
    }
    fn block_result(
        b: &crate::chir::CHIRBlock,
        map: &GcTypeMap,
        out: &mut std::collections::HashSet<String>,
    ) {
        if let Some(r) = &b.result {
            collect_ref_class_in_expr(r, map, out);
        }
    }
    match &e.kind {
        K::Binary { left, right, .. } => {
            collect_ref_class_in_expr(left, map, out);
            collect_ref_class_in_expr(right, map, out);
        }
        K::Unary { expr, .. } => collect_ref_class_in_expr(expr, map, out),
        K::Call { args, .. } => { for a in args { collect_ref_class_in_expr(a, map, out); } }
        K::MethodCall { receiver, args, .. } => {
            collect_ref_class_in_expr(receiver, map, out);
            for a in args { collect_ref_class_in_expr(a, map, out); }
        }
        K::Load { ptr, .. } => collect_ref_class_in_expr(ptr, map, out),
        K::Store { ptr, value, .. } => {
            collect_ref_class_in_expr(ptr, map, out);
            collect_ref_class_in_expr(value, map, out);
        }
        K::If { cond, then_block, else_block } => {
            collect_ref_class_in_expr(cond, map, out);
            block_result(then_block, map, out);
            if let Some(b) = else_block { block_result(b, map, out); }
        }
        K::Match { subject, arms } => {
            collect_ref_class_in_expr(subject, map, out);
            for arm in arms { block_result(&arm.body, map, out); }
        }
        K::Block(b) => block_result(b, map, out),
        K::Cast { expr, .. } => collect_ref_class_in_expr(expr, map, out),
        K::RefIsNull(x) | K::RefAsNonNull(x) => collect_ref_class_in_expr(x, map, out),
        K::RefEq(a, b) => {
            collect_ref_class_in_expr(a, map, out);
            collect_ref_class_in_expr(b, map, out);
        }
        K::RefTest { expr, .. } | K::RefCast { expr, .. } => collect_ref_class_in_expr(expr, map, out),
        K::ArrayNewDefault(l) | K::ArrayLen(l) => collect_ref_class_in_expr(l, map, out),
        K::ArrayNew { len, init } => {
            collect_ref_class_in_expr(len, map, out);
            collect_ref_class_in_expr(init, map, out);
        }
        K::ArrayLiteral { elements } => { for el in elements { collect_ref_class_in_expr(el, map, out); } }
        K::ArrayGet { array, index } => {
            collect_ref_class_in_expr(array, map, out);
            collect_ref_class_in_expr(index, map, out);
        }
        K::ArraySet { array, index, value } => {
            collect_ref_class_in_expr(array, map, out);
            collect_ref_class_in_expr(index, map, out);
            collect_ref_class_in_expr(value, map, out);
        }
        K::TupleNew { elements } => { for el in elements { collect_ref_class_in_expr(el, map, out); } }
        K::TupleGet { tuple, .. } => collect_ref_class_in_expr(tuple, map, out),
        K::StructNew { fields, .. } => { for (_, f) in fields { collect_ref_class_in_expr(f, map, out); } }
        K::FieldGet { object, .. } => collect_ref_class_in_expr(object, map, out),
        K::FieldSet { object, value, .. } => {
            collect_ref_class_in_expr(object, map, out);
            collect_ref_class_in_expr(value, map, out);
        }
        K::Print { arg, .. } => { if let Some(a) = arg { collect_ref_class_in_expr(a, map, out); } }
        K::MathUnary { arg, .. } => collect_ref_class_in_expr(arg, map, out),
        K::MathBinary { left, right, .. } => {
            collect_ref_class_in_expr(left, map, out);
            collect_ref_class_in_expr(right, map, out);
        }
        K::BuiltinAbs { val, .. } => collect_ref_class_in_expr(val, map, out),
        K::BuiltinCompareTo { left, right } => {
            collect_ref_class_in_expr(left, map, out);
            collect_ref_class_in_expr(right, map, out);
        }
        K::BuiltinStringIsEmpty { val } => collect_ref_class_in_expr(val, map, out),
        K::CallIndirect { args, callee, .. } => {
            for a in args { collect_ref_class_in_expr(a, map, out); }
            collect_ref_class_in_expr(callee, map, out);
        }
        _ => {}
    }
}

fn lower_program_with(
    program: &Program,
    type_ctx: &TypeInferenceContext,
    gc_types: &GcTypeMap,
) -> Result<CHIRProgram, String> {
    // compat（w76b）：泛型接口默认方法特化需向推断表写入方法签名/返回类型，
    // 故在函数内持有可变的 type_ctx 副本（GC 侧 wrapper 按引用传共享上下文）。
    let mut type_ctx = type_ctx.clone();

    // w123a：`@OverflowSaturating`/`@OverflowWrapping` 按**声明粒度**生效——
    // 每个函数按其自身属性选择策略（未标注函数保持 Normal 抛异常），
    // 不再“任一标注即整文件降级”。属性表由 parser 记录在 `attr_meta`。

    // 构建函数索引表（偏移 4 跳过 WASI 导入：fd_write=0, proc_exit=1, clock_time_get=2, random_get=3）
    // 同名不同参数的函数（重载）使用 "name$arity" 修饰名，优先精确匹配
    let import_offset: u32 = 4;
    let mut func_indices = HashMap::new();
    let mut all_funcs: Vec<&Function> = program.functions.iter().collect();

    // w154c：泛型模板类（type_params 非空）的实例方法不再发射。单态化实例
    // （`UnionFind$String.find`）覆盖全部实例方法（含不引用 T 的方法，实测
    // Gen$String.noT 亦合成），调用点永远解析到实例名；模板名无调用者（虚派发
    // 候选枚举按 w72c 跳过模板）。模板体内接收者类型含未解析 T 的接口调用会
    // 生成混宽虚派发链（Int64 vertex 臂返回 i64、String vertex 臂返回 i32，
    // 同一 if-链块签名只能取一种 → 非法 wasm，wasmtime 拒绝整个模块）。静态
    // 方法仅保留**签名不引用类类型参数**的（如 SupplierUtil.createObjectSupplier）；
    // 签名引用 T 的模板 static（Cycles.simpleCycleToGraphPath、
    // GraphTests.isK33Subdivision）体含未解析接收者接口调用 → 同样的混宽链，
    // 且特化体内同类裸调用已按 w62a 解析到特化名（`Sup$String.base`），模板名
    // 无合法调用者 → 丢弃。
    fn static_sig_refs_class_params(f: &Function, tp: &std::collections::HashSet<String>) -> bool {
        fn hit(t: &Type, tp: &std::collections::HashSet<String>) -> bool {
            match t {
                Type::TypeParam(n) => tp.contains(n),
                // 解析器对裸类型形参可能记为 Struct("T", [])（w88c 口径）
                Type::Struct(n, a) => a.is_empty() && tp.contains(n),
                _ => false,
            }
        }
        fn walk(t: &Type, tp: &std::collections::HashSet<String>) -> bool {
            if hit(t, tp) {
                return true;
            }
            match t {
                Type::Struct(_, a) => a.iter().any(|x| walk(x, tp)),
                Type::Array(i) | Type::Option(i) | Type::Slice(i) => walk(i, tp),
                Type::Tuple(ts) => ts.iter().any(|x| walk(x, tp)),
                Type::Function { params, ret } => {
                    params.iter().any(|x| walk(x, tp))
                        || matches!(&**ret, Some(r) if walk(r, tp))
                }
                _ => false,
            }
        }
        f.params.iter().any(|p| walk(&p.ty, tp))
            || f.return_type.as_ref().map(|t| walk(t, tp)).unwrap_or(false)
    }
    let class_methods_owned: Vec<Function> = program.classes.iter()
        .flat_map(|c| {
            if c.type_params.is_empty() {
                c.methods.iter().map(|m| {
                    let mut f = m.func.clone();
                    if !m.is_static {
                        rewrite_bare_bound_method_refs(&mut f, &c.name, program);
                    }
                    f
                }).collect::<Vec<_>>()
            } else {
                let tp: std::collections::HashSet<String> =
                    c.type_params.iter().cloned().collect();
                c.methods.iter()
                    .filter(|m| m.is_static && !static_sig_refs_class_params(&m.func, &tp))
                    .map(|m| m.func.clone())
                    .collect::<Vec<_>>()
            }
        })
        .collect();
    all_funcs.extend(class_methods_owned.iter());

    // w57b：接口默认方法（`interface I { func f(): Int64 { ... } }`）降低为顶级
    // 函数 `I.f`，首参为 `this`（与类方法一致）。实现类未覆写时
    // resolve_class_method 会沿接口链解析到 `I.f`；覆写时类自身方法优先。
    // 仅处理非泛型接口/方法的实例默认实现（泛型单态化另行处理）。
    // w88b：static 成员（含 static prop 访问器）同样需要降低——接口默认方法体内
    // 读写自身 static 属性（`p3 = false`）依赖 `I.__set_p3` / `I.__get_p3` 存在；
    // static 访问器无形参 this，参数表原样保留。
    let interface_default_funcs: Vec<Function> = program.interfaces.iter()
        .filter(|it| it.type_params.is_empty())
        .flat_map(|it| {
            it.methods.iter()
                .filter(|m| m.default_body.is_some() && m.type_params.is_empty())
                .map(|m| {
                    let mut params = Vec::with_capacity(m.params.len() + 1);
                    if !m.is_static {
                        params.push(Param {
                            name: "this".to_string(),
                            ty: Type::Struct(it.name.clone(), vec![]),
                            default: None,
                            variadic: false,
                            is_named: false,
                            is_inout: false,
                        });
                    }
                    params.extend(m.params.iter().cloned());
                    Function {
                        is_unsafe: false,
                        is_mut: false,
                        is_c_func: false,
                        is_const: false,
                        visibility: crate::ast::Visibility::Public,
                        name: format!("{}.{}", it.name, m.name),
                        type_params: vec![],
                        constraints: vec![],
                        params,
                        return_type: m.return_type.clone(),
                        throws: None,
                        body: m.default_body.clone().unwrap_or_default(),
                        extern_import: None,
                    }
                })
        })
        .collect();
    all_funcs.extend(interface_default_funcs.iter());

    // w76b（D4）：泛型接口默认方法按实现类型特化。`interface I<T> { func twice(x:T):T
    // { return f(f(x)) } }` 的默认体依赖 T 的具体类型（返回宽度、隐式 this 调用
    // 的派发），而上面的 interface_default_funcs 只处理非泛型接口。这里对每个
    // 「直接实现某泛型接口 I<Args>」的类/struct，合成 `Owner.method`（this 为
    // Owner，T→Args 代入形参/返回/体）。resolve_class_method(Owner, method) 优先
    // 命中它；接口类型引用上的调用经虚派发按候选类解析到各自的特化默认体。
    let generic_iface_default_funcs: Vec<Function> = {
        let mut insts: Vec<(String, Vec<Type>, String)> = Vec::new();
        for c in &program.classes {
            for (n, args) in &c.supertype_args {
                if args.iter().any(iface_arg_contains_type_param) {
                    continue;
                }
                if program.interfaces.iter().any(|i| {
                    &i.name == n && !i.type_params.is_empty() && i.type_params.len() == args.len()
                }) {
                    insts.push((n.clone(), args.clone(), c.name.clone()));
                }
            }
        }
        for s in &program.structs {
            for cst in &s.constraints {
                if cst.param != s.name {
                    continue;
                }
                for (bi, b) in cst.bounds.iter().enumerate() {
                    let args = cst.bound_args.get(bi).cloned().unwrap_or_default();
                    if args.iter().any(iface_arg_contains_type_param) {
                        continue;
                    }
                    if program.interfaces.iter().any(|i| {
                        &i.name == b && !i.type_params.is_empty() && i.type_params.len() == args.len()
                    }) {
                        insts.push((b.clone(), args, s.name.clone()));
                    }
                }
            }
        }
        // w109a：泛型枚举实现泛型接口（`enum E<T> <: Getter<T>`）同样需要按实现
        // 实参合成默认方法 `E$Int64.twice`。枚举未登记到 supers 的接口默认方法解析
        // （resolve_class_method 从枚举自身出发只查 `E.twice`，缺失 → 接口静态类型
        // 上的默认方法调用降为零值）。枚举的接口实现记录在 constraints（param =
        // 枚举名，bounds = 接口名），与 struct 同形；单态化实例 `E$Int64` 的
        // constraints 已重建（param = mangled 名、bound_args 为具体实参）。
        for en in &program.enums {
            for cst in &en.constraints {
                if cst.param != en.name {
                    continue;
                }
                for (bi, b) in cst.bounds.iter().enumerate() {
                    let args = cst.bound_args.get(bi).cloned().unwrap_or_default();
                    if args.iter().any(iface_arg_contains_type_param) {
                        continue;
                    }
                    if program.interfaces.iter().any(|i| {
                        &i.name == b && !i.type_params.is_empty() && i.type_params.len() == args.len()
                    }) {
                        insts.push((b.clone(), args, en.name.clone()));
                    }
                }
            }
        }
        insts.sort_by(|a, b| {
            (a.2.as_str(), a.0.as_str())
                .cmp(&(b.2.as_str(), b.0.as_str()))
                .then_with(|| {
                    let ka: Vec<String> = a.1.iter().map(|t| crate::monomorph::mangle_name("", std::slice::from_ref(t))).collect();
                    let kb: Vec<String> = b.1.iter().map(|t| crate::monomorph::mangle_name("", std::slice::from_ref(t))).collect();
                    ka.cmp(&kb)
                })
        });
        insts.dedup();
        let mut synthesized: Vec<Function> = Vec::new();
        for (iname, args, owner) in insts {
            let it = match program
                .interfaces
                .iter()
                .find(|i| i.name == iname && i.type_params.len() == args.len())
            {
                Some(i) => i,
                None => continue,
            };
            let subst: HashMap<String, Type> = it
                .type_params
                .iter()
                .cloned()
                .zip(args.iter().cloned())
                .collect();
            for m in &it.methods {
                if m.is_static || m.default_body.is_none() || !m.type_params.is_empty() {
                    continue;
                }
                let fname = format!("{}.{}", owner, m.name);
                // 实现方显式覆写默认方法时以覆写为准。
                let overridden = program.functions.iter().any(|f| f.name == fname)
                    || program.classes.iter().any(|c| {
                        c.name == owner && c.methods.iter().any(|mm| mm.func.name == fname)
                    });
                if overridden {
                    continue;
                }
                let (params, return_type, body) = crate::monomorph::specialize_interface_method(
                    &m.params,
                    &m.return_type,
                    m.default_body.as_ref().unwrap(),
                    &subst,
                );
                let mut fparams = Vec::with_capacity(params.len() + 1);
                fparams.push(Param {
                    name: "this".to_string(),
                    ty: Type::Struct(owner.clone(), vec![]),
                    default: None,
                    variadic: false,
                    is_named: false,
                    is_inout: false,
                });
                fparams.extend(params);
                synthesized.push(Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: m.is_const,
                    visibility: crate::ast::Visibility::Public,
                    name: fname,
                    type_params: vec![],
                    constraints: vec![],
                    params: fparams,
                    return_type,
                    throws: None,
                    body,
                    extern_import: None,
                });
            }
            // w85b（D8）：接口方法级泛型默认方法（`func show<U>(x: U)`）——上面的
            // 循环跳过 `!m.type_params.is_empty()`，且 monomorph 的 collect_method_insts
            // 只收集 MethodCall/类方法，不收裸 `Expr::Call{show<Int64>}`，故泛型
            // 默认体（如 `describe` 内 `show<Int64>(...)`）从无特化实例，调用降级为
            // 空串。这里扫描该接口各默认体中「显式类型实参调用其方法级泛型默认方法」
            // 的 U 值，为该 owner 合成 `{owner}.{method}$U`（首参 this + 代入后形参）。
            {
                use crate::monomorph::AstWalk;
                let mut uses: Vec<(String, Vec<Type>)> = Vec::new();
                for bm in &it.methods {
                    if let Some(b) = &bm.default_body {
                        for st in b {
                            st.walk(&mut |e: &crate::ast::Expr| {
                            if let crate::ast::Expr::Call { name, type_args: Some(tas), .. } = e {
                                if let Some(gm) = it.methods.iter().find(|mm| {
                                    mm.name == *name
                                        && !mm.type_params.is_empty()
                                        && mm.type_params.len() == tas.len()
                                }) {
                                    let concrete: Vec<Type> = tas
                                        .iter()
                                        .map(|t| crate::monomorph::substitute_type(t, &subst))
                                        .collect();
                                    if !concrete.iter().any(iface_arg_contains_type_param) {
                                        uses.push((gm.name.clone(), concrete));
                                    }
                                }
                            }
                        });
                        }
                    }
                }
                uses.sort_by_cached_key(|(n, a)| {
                    let mut k = n.clone();
                    for t in a {
                        k.push('$');
                        k.push_str(&crate::monomorph::mangle_name("", std::slice::from_ref(t)));
                    }
                    k
                });
                uses.dedup();
                for (mname, uargs) in uses {
                    let gm = match it.methods.iter().find(|mm| {
                        mm.name == mname
                            && !mm.type_params.is_empty()
                            && mm.type_params.len() == uargs.len()
                    }) {
                        Some(m) => m,
                        None => continue,
                    };
                    if gm.is_static || gm.default_body.is_none() {
                        continue;
                    }
                    let fname = format!(
                        "{}.{}",
                        owner,
                        crate::monomorph::method_mangled_short(&gm.name, &uargs)
                    );
                    let overridden = program.functions.iter().any(|f| f.name == fname)
                        || program.classes.iter().any(|c| {
                            c.name == owner
                                && c.methods.iter().any(|mm| mm.func.name == fname)
                        });
                    if overridden {
                        continue;
                    }
                    let mut subst2 = subst.clone();
                    for (tp, ta) in gm.type_params.iter().zip(uargs.iter()) {
                        subst2.insert(tp.clone(), ta.clone());
                    }
                    let (params, return_type, body) =
                        crate::monomorph::specialize_interface_method(
                            &gm.params,
                            &gm.return_type,
                            gm.default_body.as_ref().unwrap(),
                            &subst2,
                        );
                    let mut fparams = Vec::with_capacity(params.len() + 1);
                    fparams.push(Param {
                        name: "this".to_string(),
                        ty: Type::Struct(owner.clone(), vec![]),
                        default: None,
                        variadic: false,
                        is_named: false,
                        is_inout: false,
                    });
                    fparams.extend(params);
                    synthesized.push(Function {
                        is_unsafe: false,
                        is_mut: false,
                        is_c_func: false,
                        is_const: gm.is_const,
                        visibility: crate::ast::Visibility::Public,
                        name: fname,
                        type_params: vec![],
                        constraints: vec![],
                        params: fparams,
                        return_type,
                        throws: None,
                        body,
                        extern_import: None,
                    });
                }
            }
        }
        synthesized
    };
    // 默认方法特化函数的签名/返回类型入推断表，使显式调用（`i.twice(5)`）与
    // 隐式 this 调用（`thrice` 体内 `twice(x)`）都按代入后的返回类型推断。
    for f in &generic_iface_default_funcs {
        let sig = crate::chir::type_inference::FunctionSignature {
            name: f.name.clone(),
            params: f.params.iter().map(|p| p.ty.clone()).collect(),
            return_ty: f.return_type.clone().unwrap_or(Type::Unit),
        };
        type_ctx
            .functions
            .insert(format!("{}${}", f.name, f.params.len()), sig.clone());
        type_ctx.functions.entry(f.name.clone()).or_insert(sig);
        if let Some((owner, short)) = f.name.rsplit_once('.') {
            type_ctx
                .class_method_returns
                .entry(owner.to_string())
                .or_default()
                .insert(short.to_string(), f.return_type.clone().unwrap_or(Type::Unit));
        }
    }
    all_funcs.extend(generic_iface_default_funcs.iter());

    // w91c：g11 构造委派三态模型的选择集合。
    //
    // 仅对「需要」的类启用（避免影响所有既有构造路径）：
    //  - 任一 init 顶层含 `this(args)`/`super(args)` 委派的类；
    //  - 无自有 init/字段默认、但祖先链存在显式 init 体的类（`class B <: A {}`，
    //    B() 的隐式 super() 必须执行 A 的 init 体）；
    //  - 上述类的全部祖先（委派目标需要 `__ctor_full` 实体）。
    // 其余类保持既有 `__C_init = 字段初始化器 + init 体` 行为不变。
    let class_by_name: std::collections::HashMap<&str, &crate::ast::ClassDef> =
        program.classes.iter().map(|x| (x.name.as_str(), x)).collect();
    let ctor_model: std::collections::HashSet<String> = {
        let mut set: std::collections::HashSet<String> = std::collections::HashSet::new();
        for c in &program.classes {
            let inits = ctor_inits(c);
            let has_deleg = inits
                .iter()
                .any(|i| i.body.iter().any(|s| ctor_delegation_of(s).is_some()));
            let mut ancestor_has_init_body = false;
            let mut ancestor_has_field_defaults = false;
            let mut cur = c.extends.clone();
            let mut guard = 0;
            while let Some(pn) = cur {
                if guard > 32 {
                    break;
                }
                guard += 1;
                match class_by_name.get(pn.as_str()) {
                    Some(p) => {
                        if ctor_inits(p).iter().any(|i| !i.body.is_empty()) {
                            ancestor_has_init_body = true;
                        }
                        if p.fields.iter().any(|f| !f.is_static && f.default.is_some()) {
                            ancestor_has_field_defaults = true;
                        }
                        cur = p.extends.clone();
                    }
                    None => break,
                }
            }
            // w92a(NF9)：默认构造（无显式 init）只需祖先链上存在显式 init 体，
            // 即须进入模型——即使本类有实例字段初始化器。此前 `!has_field_defaults`
            // 把「每层都有字段默认值」的多级链（b90_a4：Leaf/Mid 均有 `var x = n`）
            // 全部排除在模型外，回退到 w89b 的「内联祖先字段但丢弃祖先 init 体」
            // 路径，导致静态 var 自增不执行（counter 恒 0）。
            // w214a：显式 init 且未写 super() 的子类同样必须进入模型——官方文档
            // `class B <: A { var x = foo(0); init() { x = foo(1) } }` 的构造顺序为
            // 「子类字段 → 父类字段/init 体 → 子类 init 体」；旧简单路径只写子类
            // 字段、从不执行父类 init 体/字段默认值（缺 "I'm A"、父字段恒 0）。
            let needs_default = inits.is_empty() && ancestor_has_init_body;
            let needs_implicit_super =
                !inits.is_empty() && (ancestor_has_init_body || ancestor_has_field_defaults);
            if has_deleg || needs_default || needs_implicit_super {
                set.insert(c.name.clone());
            }
        }
        // 闭包：委派目标/隐式 super 的父类需要 full 实体。
        loop {
            let snapshot: Vec<String> = set.iter().cloned().collect();
            let mut changed = false;
            for cn in snapshot {
                if let Some(c) = class_by_name.get(cn.as_str()) {
                    let mut cur = c.extends.clone();
                    let mut guard = 0;
                    while let Some(pn) = cur {
                        if guard > 32 {
                            break;
                        }
                        guard += 1;
                        match class_by_name.get(pn.as_str()) {
                            Some(p) => {
                                if set.insert(p.name.clone()) {
                                    changed = true;
                                }
                                cur = p.extends.clone();
                            }
                            None => break,
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        set
    };

    // 为每个类的每个构造函数生成 __ClassName_init 函数（重载共存，按 arity
    // 修饰名区分）。w56a：字段初始化器（`var x: Int64 = 7`）必须在构造时先于
    // init 体执行（cjc 实测：字段按声明顺序初始化后进入 init 体），故为每个
    // init 体前置 `this.field = <default>` 语句（跳过 static 字段）。
    //
    // w91c：`ctor_model` 中的类改用三态模型——
    //  `__C_init`（入口，分配 this）→ 调用 `C.__ctor_full`；
    //  `C.__ctor_full`（字段初始化器 + 委派展开 + init 体）；
    //  `C.__ctor_tail`（委派展开 + init 体；`this(args)` 的委派目标）。
    // 委派语句在合成期被改写为对目标 full/tail 的直接调用（同对象、不重复初始化）。
    let init_funcs_owned: Vec<Function> = program.classes.iter()
        .filter(|c| c.type_params.is_empty())
        .flat_map(|c| {
            let field_inits: Vec<crate::ast::Stmt> = c.fields.iter()
                .filter(|f| !f.is_static)
                .filter_map(|f| f.default.as_ref().map(|def| (f.name.clone(), def.clone())))
                .map(|(fname, def)| crate::ast::Stmt::Assign {
                    target: crate::ast::AssignTarget::Field {
                        object: "this".to_string(),
                        field: fname,
                    },
                    value: def,
                })
                .collect();
            let model = ctor_model.contains(&c.name);
            // w89b：无自有 init 的子类（`class C2 <: C1 {}`）默认构造须沿继承链
            // 执行祖先的字段初始化器（`C1.currentYear = 2023`）。cjc 顺序：子类
            // 字段声明 → 父类字段声明 → 父类 init 体 → …（隐式 super()）。此处
            // 收集祖先链的实例字段默认值，按父→祖父顺序追加到合成构造体。
            // w91c：三态模型下祖先字段由父类 `__ctor_full` 写入，不再重复前置。
            let ancestor_field_inits: Vec<crate::ast::Stmt> = {
                let mut chain: Vec<&crate::ast::ClassDef> = Vec::new();
                let mut cur = c.extends.clone();
                let mut guard = 0;
                while let Some(p) = cur {
                    if guard > 32 {
                        break;
                    }
                    guard += 1;
                    match class_by_name.get(p.as_str()) {
                        Some(pd) => {
                            chain.push(pd);
                            cur = pd.extends.clone();
                        }
                        None => break,
                    }
                }
                let mut stmts = Vec::new();
                for pd in chain {
                    for f in pd.fields.iter().filter(|f| !f.is_static) {
                        if let Some(def) = &f.default {
                            stmts.push(crate::ast::Stmt::Assign {
                                target: crate::ast::AssignTarget::Field {
                                    object: "this".to_string(),
                                    field: f.name.clone(),
                                },
                                value: def.clone(),
                            });
                        }
                    }
                }
                stmts
            };
            let mut ancestor_has_init_body = false;
            {
                let mut cur = c.extends.clone();
                let mut guard = 0;
                while let Some(pn) = cur {
                    if guard > 32 {
                        break;
                    }
                    guard += 1;
                    match class_by_name.get(pn.as_str()) {
                        Some(p) => {
                            if ctor_inits(p).iter().any(|i| !i.body.is_empty()) {
                                ancestor_has_init_body = true;
                            }
                            cur = p.extends.clone();
                        }
                        None => break,
                    }
                }
            }
            let mut inits: Vec<crate::ast::InitDef> = if c.inits.is_empty() {
                c.init.iter().cloned().collect()
            } else {
                c.inits.clone()
            };
            // w62a：类未声明任何 init 时，若存在实例字段初始化器，则合成默认
            // 无参构造（cjc：`E()` 按声明序执行字段初始化器）。此前该类落入
            // StructNew 零初始化路径，字段初始化器整体丢失（D3/D3b）。
            // w89b：祖先存在字段默认值时同样需要合成（否则父类字段不初始化）。
            // w91c：祖先存在显式 init 体时同样合成（隐式 super() 执行父类 init 体）。
            if inits.is_empty()
                && (!field_inits.is_empty()
                    || !ancestor_field_inits.is_empty()
                    || ancestor_has_init_body)
            {
                inits.push(crate::ast::InitDef {
                    params: vec![],
                    // 三态模型下父类 full 负责祖先字段/init 体，默认体留空。
                    body: if model { vec![] } else { ancestor_field_inits.clone() },
                    member_param_flags: vec![],
                    member_param_vis: vec![],
                    member_param_mut: vec![],
                    is_const: false,
                    visibility: crate::ast::Visibility::Public,
                });
            }
            let mut out: Vec<Function> = Vec::new();
            for (init_index, init_def) in inits.into_iter().enumerate() {
                let make_fn = |name: String,
                               params: Vec<Param>,
                               body: Vec<crate::ast::Stmt>,
                               ret: Type|
                 -> Function {
                    Function {
                        is_unsafe: false,
                        is_mut: false,
                        is_c_func: false,
                        is_const: false,
                        visibility: crate::ast::Visibility::Public,
                        name,
                        type_params: vec![],
                        constraints: vec![],
                        params,
                        return_type: Some(ret),
                        throws: None,
                        body,
                        extern_import: None,
                    }
                };
                let expanded = if model {
                    ctor_expand_body(&c.name, init_index, &init_def.body, &class_by_name, &ctor_model)
                } else {
                    None
                };
                match expanded {
                    Some(expanded_body) => {
                        let mut params_with_this = vec![ctor_this_param(&c.name)];
                        params_with_this.extend(init_def.params.iter().cloned());
                        // full：字段初始化器 + 委派展开 + init 体。
                        let mut full_body = field_inits.clone();
                        full_body.extend(expanded_body.iter().cloned());
                        out.push(make_fn(
                            ctor_variant_name(&c.name, "full", init_index),
                            params_with_this.clone(),
                            full_body,
                            Type::Unit,
                        ));
                        // tail：仅委派展开 + init 体（`this()` 委派目标，字段已初始化）。
                        out.push(make_fn(
                            ctor_variant_name(&c.name, "tail", init_index),
                            params_with_this.clone(),
                            expanded_body,
                            Type::Unit,
                        ));
                        // 入口：分配 this 后调用本次构造的 full。
                        let full_key =
                            ctor_variant_key(&c.name, "full", init_index, &params_with_this);
                        let mut call_args: Vec<crate::ast::Expr> = Vec::new();
                        for p in &init_def.params {
                            call_args.push(crate::ast::Expr::Var(p.name.clone()));
                        }
                        let entry_body =
                            vec![ctor_call_stmt(full_key, call_args)];
                        out.push(make_fn(
                            format!("__{}_init", c.name),
                            init_def.params.clone(),
                            entry_body,
                            Type::Struct(c.name.clone(), vec![]),
                        ));
                    }
                    None => {
                        let mut body = field_inits.clone();
                        body.extend(init_def.body.iter().cloned());
                        out.push(make_fn(
                            format!("__{}_init", c.name),
                            init_def.params.clone(),
                            body,
                            Type::Struct(c.name.clone(), vec![]),
                        ));
                    }
                }
            }
            out
        })
        .collect();
    all_funcs.extend(init_funcs_owned.iter());

    // w102a：为结构体合成 `__<Name>_init` 构造函数。此前 struct 构造调用没有
    // init 函数可解析，一律落 `StructNew`（按位置把实参映射到字段声明序），
    // init 体被整体丢弃 —— `this.x = 42` / `this.r = a * 3` 等非形参 RHS
    // 静默归零（b101_p14）。class 有 `__<Name>_init` 路径，struct 缺失。
    // 合成函数复用 class 的入口约定：codegen 序言按结构体布局分配对象（含
    // 实现接口时的 RTTI 头），lower_function 在函数内分配 `this` 局部；函数体
    // = 字段默认值（按声明序） + init 体。仅处理「有显式构造体或字段默认值」
    // 的非泛型结构体；无任何初始化语义的 struct 仍走既有 StructNew 路径。
    let mut struct_init_ctor_names: Vec<String> = Vec::new();
    let struct_init_funcs: Vec<Function> = {
        let mut out: Vec<Function> = Vec::new();
        for s in &program.structs {
            if !s.type_params.is_empty() {
                continue;
            }
            let field_inits: Vec<crate::ast::Stmt> = s.fields.iter()
                .filter(|f| !f.is_static)
                .filter_map(|f| f.default.as_ref().map(|def| (f.name.clone(), def.clone())))
                .map(|(fname, def)| crate::ast::Stmt::Assign {
                    target: crate::ast::AssignTarget::Field {
                        object: "this".to_string(),
                        field: fname,
                    },
                    value: def,
                })
                .collect();
            let mut inits: Vec<crate::ast::InitDef> = s.inits.clone();
            // 无显式 init 但存在字段默认值时，合成默认无参构造（cjc：`S()` 按
            // 声明序执行字段初始化器）。
            if inits.is_empty() && !field_inits.is_empty() {
                inits.push(crate::ast::InitDef {
                    params: vec![],
                    body: vec![],
                    member_param_flags: vec![],
                    member_param_vis: vec![],
                    member_param_mut: vec![],
                    is_const: false,
                    visibility: crate::ast::Visibility::Public,
                });
            }
            if inits.is_empty() {
                continue;
            }
            struct_init_ctor_names.push(format!("__{}_init", s.name));
            // b137a：struct 次构造器 `this(...)` 委派。与 class 三态模型同口径：
            // 入口 `__S_init` 执行字段默认值 + 展开后的 init 体；每个重载额外合成
            // `S.__ctor_tail$idx`（首参 this、仅 init 体），供委派点直接调用。
            // 仅当存在委派语句时合成 tail，其余 struct 的构造路径不变。
            let has_deleg = inits
                .iter()
                .any(|i| i.body.iter().any(|st| ctor_delegation_of(st).is_some()));
            for (init_index, init_def) in inits.iter().enumerate() {
                let expanded_body = if has_deleg {
                    struct_ctor_expand_body(&s.name, init_index, &init_def.body, &inits).1
                } else {
                    init_def.body.clone()
                };
                let mut body = field_inits.clone();
                body.extend(expanded_body.iter().cloned());
                out.push(Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: crate::ast::Visibility::Public,
                    name: format!("__{}_init", s.name),
                    type_params: vec![],
                    constraints: vec![],
                    params: init_def.params.clone(),
                    return_type: Some(Type::Struct(s.name.clone(), vec![])),
                    throws: None,
                    body,
                    extern_import: None,
                });
                if has_deleg {
                    // tail：无字段默认值（由入口构造完成），仅展开后的 init 体；
                    // 首参 this 使 lower_function 按结构体实例上下文解析裸字段/方法。
                    let mut params_with_this = vec![ctor_this_param(&s.name)];
                    params_with_this.extend(init_def.params.iter().cloned());
                    out.push(Function {
                        is_unsafe: false,
                        is_mut: false,
                        is_c_func: false,
                        is_const: false,
                        visibility: crate::ast::Visibility::Public,
                        name: ctor_variant_name(&s.name, "tail", init_index),
                        type_params: vec![],
                        constraints: vec![],
                        params: params_with_this,
                        return_type: Some(Type::Unit),
                        throws: None,
                        body: expanded_body,
                        extern_import: None,
                    });
                }
            }
        }
        out
    };
    all_funcs.extend(struct_init_funcs.iter());

    // w56a：为含 static 字段初始化器的类生成 `Class.__static_fields_init` 函数。
    // 该函数在 main 序言中先于用户 `.__static_init` 块调用（cjc 实测：static
    // 字段按声明顺序初始化，然后执行 static init 块）。
    // w104a：struct 同样支持 static 字段初始化器（6.1.2.2），此前仅 class 生成，
    // struct 的 static 字段初值未被写入（读得 wasm 全局零值）。此处 class 在前、
    // struct 在后，各自按声明序；codegen 生成端亦按同一顺序分配全局槽。
    let static_field_init_funcs: Vec<Function> = program.classes.iter()
        // w107c：泛型类型的 static 字段由基类型持有（单态化实例 `C$T` 与基类型
        // 共享同一模块级槽），只为基类型生成一次初始化器，避免实例各写一份
        // （有副作用的初始化表达式会被重复求值）。
        .filter(|c| !is_monomorph_instance_name(&c.name, program))
        .filter_map(|c| build_static_fields_init_func(&c.name, &c.fields))
        .chain(
            program.structs.iter()
                .filter(|s| !is_monomorph_instance_name(&s.name, program))
                .filter_map(|s| build_static_fields_init_func(&s.name, &s.fields))
        )
        .collect();
    all_funcs.extend(static_field_init_funcs.iter());

    // w62a/w201a：顶层 let/const/var 初始化器按声明序求值，写入模块级全局槽。
    // w201a 起不再聚合成单个 `__init_globals`：官方编译器按源码声明顺序把
    // 顶层绑定初始化与类型静态初始化（static 字段 → static init 块）**交错**
    // 求值（3.3.2.2/6.1.2.2，w201a cjc 实测）。故每个顶层声明（同一元组绑定
    // 共享一个序号）生成独立单元 `__init_global_{序号}`，由 codegen 的 main
    // 序言按声明序号与类型的静态初始化单元归并调用。
    // w202a：合成 `__init_global_*` 函数的所属包（取该序号下常量声明文件的包），
    // 供裸调用可见性过滤还原调用点上下文。
    let mut init_global_pkg: HashMap<String, Option<String>> = HashMap::new();
    let globals_init_funcs: Vec<Function> = {
        // w166a：与 CHIR globals 同口径——跨包同名顶层绑定只初始化首个
        // （主包优先），避免后声明的同名项把槽值覆盖成另一包的值。
        let mut seen_init_names = std::collections::HashSet::new();
        let mut selected: Vec<&crate::ast::ConstDef> = program.constants.iter()
            .filter(|cd| seen_init_names.insert(cd.name.clone()))
            .collect();
        // w185a/w201a：按全局声明序号排序（`merge_programs` 已把文件内序号
        // 重映射为「文件初始化名次 * stride + 文件内声明序」），跨文件亦为
        // 文件初始化顺序；同一序号（元组绑定）内保持原声明序。
        selected.sort_by_key(|cd| cd.decl_order);
        let mut out: Vec<Function> = Vec::new();
        let mut i = 0;
        while i < selected.len() {
            let ord = selected[i].decl_order;
            let group_file_id = selected[i].file_id;
            let mut body: Vec<crate::ast::Stmt> = Vec::new();
            while i < selected.len() && selected[i].decl_order == ord {
                let cd = selected[i];
                body.push(crate::ast::Stmt::Assign {
                    target: crate::ast::AssignTarget::Var(cd.name.clone()),
                    value: cd.init.clone(),
                });
                i += 1;
            }
            let name = format!("__init_global_{}", ord);
            init_global_pkg.insert(
                name.clone(),
                program
                    .attr_meta
                    .file_packages
                    .get(group_file_id as usize)
                    .cloned()
                    .flatten(),
            );
            out.push(Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: crate::ast::Visibility::Public,
                name,
                type_params: vec![],
                constraints: vec![],
                params: vec![],
                return_type: Some(Type::Unit),
                throws: None,
                body,
                extern_import: None,
            });
        }
        out
    };
    all_funcs.extend(globals_init_funcs.iter());

    // extend 方法提取为顶级函数（parser 已完成 TypeName.method 命名 + this 首参插入）
    let extend_methods_owned: Vec<Function> = program.extends.iter()
        .flat_map(|ext| ext.methods.iter().cloned())
        .collect();
    all_funcs.extend(extend_methods_owned.iter());

    // w58b：局部函数（Stmt::LocalFunc）按闭包 ABI 提升为合成函数
    // （__env 首参 + 捕获序言）；声明点构造闭包对象并绑定到同名局部变量。
    // 取代 w31a 的「裸顶级函数」提升：后者无法传递捕获变量（D5 读错槽），
    // 且返回函数值时与 call_indirect 签名不一致（D4/D6 非法 wasm）。
    let mut localfn_funcs: Vec<Function> = Vec::new();
    // w117b：λ 体内声明的局部函数（λ 合成函数生成后才能收集），单独持有以
    // 避免在 all_funcs 已借出 &localfn_funcs 后再改动它。
    let mut lambda_localfns: Vec<Function> = Vec::new();
    let mut localfn_caps: HashMap<String, Vec<(String, Type)>> = HashMap::new();
    let mut localfn_refcaps: HashMap<String, HashSet<String>> = HashMap::new();
    let mut localfn_infos: HashMap<String, HashMap<String, Vec<LocalFuncInfo>>> = HashMap::new();
    // w147a：合成函数名 → 捕获局部函数的 (捕获槽名, 原函数名, 声明信息) 列表。
    // 捕获分析阶段记录（不受函数体内同名嵌套声明遮蔽），lower_function 据此
    // 在函数体内按名注册捕获到的（多重）重载闭包槽。
    let mut localfn_cap_infos: HashMap<String, Vec<(String, String, LocalFuncInfo)>> =
        HashMap::new();
    // w118b：局部函数声明节点地址 → 自身合成信息（同一函数内重名声明的声明点
    // 据此取得各自的闭包信息，避免 last-wins 串味）。
    let mut localfn_by_decl: HashMap<usize, LocalFuncInfo> = HashMap::new();
    let mut localfn_boxed: HashMap<String, HashSet<String>> = HashMap::new();
    // w88b：合成局部函数 → 声明点类上下文 (类名, 是否 static)。
    let mut localfn_classes: HashMap<String, (String, bool)> = HashMap::new();
    // w91a(g08)：合成名 → 声明点外层函数名（局部函数 / λ 合成链）。
    let mut synthetic_owner: HashMap<String, String> = HashMap::new();
    {
        let funcs_snapshot: Vec<&Function> = all_funcs.clone();
        for func in &funcs_snapshot {
            let mut fctx = type_ctx.clone();
            fctx.collect_locals_from_function(func);
            let (mut_names, _declared) = collect_mut_declared_names(&func.body);
            let class_ctx = owning_class_context(program, func);
            collect_local_funcs_closure(
                &func.body,
                &func.name,
                &fctx,
                &mut_names,
                &mut localfn_funcs,
                &mut localfn_caps,
                &mut localfn_refcaps,
                &mut localfn_infos,
                &mut localfn_cap_infos,
                &mut localfn_by_decl,
                &mut localfn_boxed,
                class_ctx.as_ref().map(|(c, s)| (c.as_str(), *s)),
                &mut localfn_classes,
                &mut synthetic_owner,
            );
        }
    }
    all_funcs.extend(localfn_funcs.iter());

    // Lambda 预扫描（w58b）：按「函数降低顺序」BFS 发射每个函数自身直接包含的 λ
    // （不进入 λ 体）；λ 体中的嵌套 λ 在该合成函数被扫描时发射。发射顺序与
    // all_funcs 降低顺序严格一致，故嵌套 λ 的索引与逐函数 lambda_base 对齐（D13）。
    let mut lambda_counter = 0u32;
    let mut lambda_funcs: Vec<Function> = Vec::new();
    let mut lambda_caps_list: Vec<(String, Vec<(String, Type)>)> = Vec::new();
    let mut caps_by_name: HashMap<String, Vec<(String, Type)>> = localfn_caps.clone();
    // w69a（D5）：λ 名 → 所处类名。λ 合成函数降低时据此设置 current_class
    //（裸字段/方法解析为 this.x / this.m()），并据此捕获 this。
    let mut lambda_class_map: HashMap<String, String> = HashMap::new();
    // w107c：λ 名 → 所处静态上下文类（struct/class 静态方法、静态初始化块及其
    // 嵌套 λ）。λ 合成函数降低时据此设置 current_static_class（裸引用 static
    // 字段/属性/静态方法直连类作用域，无 this 可捕获）——与 `lambda_class_map`
    // 的实例路径并列。静态方法内 λ 不再按实例捕获 this（其 ABI 无 this 接收者）。
    let mut lambda_static_map: HashMap<String, String> = HashMap::new();
    {
        // 实例方法/构造函数的类名查找（method_class_map 在本块之后才构建）。
        // 仅当函数确为「实例上下文」（首参 this 或构造函数）时返回。
        let class_of_func = |fname: &str| -> Option<String> {
            for c in &program.classes {
                if c.methods.iter().any(|m| m.func.name == fname && !m.is_static) {
                    return Some(c.name.clone());
                }
                if fname == format!("__{}_init", c.name) {
                    return Some(c.name.clone());
                }
            }
            // w102a：结构体合成构造 `__<S>_init` 的 λ/局部函数继承结构体上下文。
            for s in &program.structs {
                if fname == format!("__{}_init", s.name) {
                    return Some(s.name.clone());
                }
            }
            for it in &program.interfaces {
                if it.methods.iter().any(|m| {
                    m.default_body.is_some() && format!("{}.{}", it.name, m.name) == fname
                }) {
                    return Some(it.name.clone());
                }
            }
            if let Some(dot) = fname.find('.') {
                let prefix = &fname[..dot];
                // w79c(T1/T2)：泛型接口默认方法特化（`IntSrc.make`）与泛型 extend
                // 方法特化（`Box$Int64.getter`）的合成函数前缀是实现类/实例化类
                // （非 struct/extends 目标）。此前未识别 → λ 预扫描缺失类上下文，
                // 捕获 this 的 ABI 与调用点不一致（indirect call type mismatch）。
                if program.structs.iter().any(|s| s.name == prefix)
                    || program.extends.iter().any(|e| e.target_type == prefix)
                    || program.classes.iter().any(|c| c.name == prefix)
                    || program.interfaces.iter().any(|i| i.name == prefix)
                {
                    return Some(prefix.to_string());
                }
            }
            None
        };
        let mut work: Vec<Function> = all_funcs.iter().map(|f| (*f).clone()).collect();
        // w118b：函数名 → 该作用域内「可变（var）声明名」集合。λ 捕获可变变量
        // 时按引用捕获（cjc：此类 λ 只允许直接调用，语义等价于引用捕获）；
        // 嵌套 λ / 局部函数沿合成链继承可变捕获名。
        let mut mut_by_func: HashMap<String, HashSet<String>> = HashMap::new();
        for f in &all_funcs {
            let (mut m, _decl) = collect_mut_declared_names(&f.body);
            if let Some(rs) = localfn_refcaps.get(&f.name) {
                m.extend(rs.iter().cloned());
            }
            mut_by_func.insert(f.name.clone(), m);
        }
        let mut wi = 0usize;
        let mut pushed = 0usize;
        while wi < work.len() {
            let func = work[wi].clone();
            // λ 合成函数继承其外层方法的类上下文；实例方法按首参 this 判定。
            let owner_class: Option<String> = lambda_class_map.get(&func.name).cloned().or_else(|| {
                let instance_ctx = func.params.first().map(|p| p.name == "this").unwrap_or(false)
                    || func.name.starts_with("__") && func.name.ends_with("_init");
                if instance_ctx { class_of_func(&func.name) } else { None }
            });
            // w107c：静态上下文类（静态方法/静态初始化块）；λ 合成函数继承之，
            // 使 λ 体内的裸 static 字段/属性/静态方法调用按该类解析（无 this）。
            let static_owner: Option<String> = lambda_static_map
                .get(&func.name)
                .cloned()
                .or_else(|| static_owner_for_function(program, &func));
            // 每个函数用独立的外层局部类型作用域做 λ 捕获分析；λ 合成函数还需
            // 把自身捕获名纳入作用域，使嵌套 λ 能继续捕获外层 λ 的捕获（捕获链）。
            let mut fctx = type_ctx.clone();
            // 自身捕获名入作用域（捕获链：嵌套 λ 可继续捕获外层 λ 的捕获）。
            if let Some(caps) = caps_by_name.get(&func.name) {
                for (cn, ct) in caps {
                    fctx.add_local(cn.clone(), ct.clone());
                }
            }
            // w91a(g08)：外层（含合成链）已声明的局部函数名以函数值入作用域，
            // 使 λ 体内直接调用外层局部函数成为可捕获的闭包对象值。
            // 先于 collect_locals_from_function 加入，局部同名 let/var 仍可遮蔽。
            // w149a：以「可见局部函数（跨作用域合并后的最后实例）」覆盖捕获表
            // (caps_by_name) 与全局 type_ctx 的同名陈旧条目——捕获表记录的是
            // 声明点外层实例类型，本体内同名新增 arity 的声明才是 λ 体内的最后
            // 可见实例。若不覆盖，λ 捕获展开的「locals 类型 == 可见局部函数签名」
            // 判定失败 → λ 捕获槽不展开，而创建点（local_fn_bindings）已展开
            // → 闭包布局错位（call_indirect 失配 trap）。
            for (n, info) in visible_local_funcs(&func.name, &localfn_infos, &synthetic_owner) {
                fctx.add_local(n, local_fn_ast_type(&info));
            }
            fctx.lambda_owner_class = owner_class.clone();
            fctx.lambda_static_class = static_owner.clone();
            fctx.collect_locals_from_function(&func);
            let parent_mut = mut_by_func.get(&func.name).cloned().unwrap_or_default();
            let before = lambda_caps_list.len();
            for stmt in &func.body {
                collect_lambdas_from_stmt(stmt, func.return_type.as_ref(), &mut lambda_counter, &mut lambda_funcs, &mut lambda_caps_list, &fctx);
            }
            // w148b：λ 按名捕获的局部函数若是重载（本例所在作用域可见多个实例），
            // 按 `name__ov{i}` 多槽展开并登记该 λ 的 cap_infos。
            {
                let vis_for_lambda = visible_local_funcs_multi(&func.name, &localfn_infos, &synthetic_owner);
                for (lname, caps) in &mut lambda_caps_list[before..] {
                    expand_lambda_localfn_caps(
                        caps,
                        &vis_for_lambda,
                        &fctx.locals,
                        lname,
                        &mut localfn_cap_infos,
                    );
                }
            }
            for (name, caps) in &lambda_caps_list[before..] {
                caps_by_name.insert(name.clone(), caps.clone());
                if let Some(cls) = &owner_class {
                    lambda_class_map.insert(name.clone(), cls.clone());
                }
                if let Some(cls) = &static_owner {
                    lambda_static_map.insert(name.clone(), cls.clone());
                }
            }
            // 新发射的 λ 合成函数加入待扫描队列（其体内可能有嵌套 λ）。
            for lf in &lambda_funcs[pushed..] {
                // w118b：该 λ 捕获的可变变量按引用捕获（闭包槽存外层 cell 指针），
                // 使 λ 体内对它们的写入回写到外层；外层声明点因此装箱这些变量。
                let caps = lambda_caps_list
                    .iter()
                    .rev()
                    .find(|(n, _)| n == &lf.name)
                    .map(|(_, c)| c.clone())
                    .unwrap_or_default();
                let refs: HashSet<String> = caps
                    .iter()
                    .filter(|(n, _)| parent_mut.contains(n.as_str()))
                    .map(|(n, _)| n.clone())
                    .collect();
                if !refs.is_empty() {
                    localfn_refcaps
                        .entry(lf.name.clone())
                        .or_default()
                        .extend(refs.iter().cloned());
                    localfn_boxed
                        .entry(func.name.clone())
                        .or_default()
                        .extend(refs.iter().cloned());
                }
                let (mut own_mut, _d) = collect_mut_declared_names(&lf.body);
                own_mut.extend(refs);
                mut_by_func.insert(lf.name.clone(), own_mut);
                work.push(lf.clone());
                // w91a(g08)：记录 λ 的声明点外层函数（并合成链），供后续嵌套 λ
                // 的可见局部函数解析与降低时继承。
                synthetic_owner.insert(lf.name.clone(), func.name.clone());
            }
            pushed = lambda_funcs.len();
            wi += 1;
        }
    }
    let lambda_funcs_owned = lambda_funcs;
    all_funcs.extend(lambda_funcs_owned.iter());

    // w117b：λ 体内声明的局部函数同样按闭包 ABI 提升。λ 合成函数在上面的
    // 预扫描阶段才生成，故此处补扫（enclosing = λ 合成函数名；捕获链、类上下文
    // 经 synthetic_owner / lambda_class_map 继承）。此前 `{ => func g(){...}; g() }`
    // 的 g 从未被提升，调用点解析为空 → 输出 Unit 而非结果。
    {
        let caps_lookup: HashMap<&str, &Vec<(String, Type)>> = lambda_caps_list
            .iter()
            .map(|(n, c)| (n.as_str(), c))
            .collect();
        for lf in &lambda_funcs_owned {
            let mut fctx = type_ctx.clone();
            if let Some(caps) = caps_lookup.get(lf.name.as_str()) {
                for (cn, ct) in *caps {
                    fctx.add_local(cn.clone(), ct.clone());
                }
            }
            if let Some(cls) = lambda_class_map.get(&lf.name) {
                fctx.lambda_owner_class = Some(cls.clone());
                if !fctx.locals.contains_key("this") {
                    fctx.add_local("this".to_string(), Type::Struct(cls.clone(), vec![]));
                }
            }
            if let Some(cls) = lambda_static_map.get(&lf.name) {
                fctx.lambda_static_class = Some(cls.clone());
            }
            for (n, info) in
                visible_local_funcs(&lf.name, &localfn_infos, &synthetic_owner)
            {
                if !fctx.locals.contains_key(n.as_str()) {
                    fctx.add_local(n, local_fn_ast_type(&info));
                }
            }
            fctx.collect_locals_from_function(lf);
            let (mut mut_names, _declared) = collect_mut_declared_names(&lf.body);
            // w118b：λ 按引用捕获的外层可变变量对其体内局部函数同样可变
            //（局部函数据此按引用捕获它们，写入才能穿透 λ 的 cell 回写外层）。
            if let Some(rs) = localfn_refcaps.get(&lf.name) {
                mut_names.extend(rs.iter().cloned());
            }
            let is_static = lambda_static_map.contains_key(&lf.name);
            let class_ctx = lambda_class_map
                .get(&lf.name)
                .map(|c| (c.as_str(), is_static));
            collect_local_funcs_closure(
                &lf.body,
                &lf.name,
                &fctx,
                &mut_names,
                &mut lambda_localfns,
                &mut localfn_caps,
                &mut localfn_refcaps,
                &mut localfn_infos,
                &mut localfn_cap_infos,
                &mut localfn_by_decl,
                &mut localfn_boxed,
                class_ctx,
                &mut localfn_classes,
                &mut synthetic_owner,
            );
        }
        // all_funcs 持有 &Function 引用：lambda_localfns 在外层作用域存活至末尾。
        all_funcs.extend(lambda_localfns.iter());
    }

    // w55c：λ 名 → 捕获列表（供 lower_function 生成捕获载入序言）。
    let mut lambda_caps_map: HashMap<String, Vec<(String, Type)>> =
        lambda_caps_list.into_iter().collect();
    // w58b：局部函数合成函数的捕获列表并入同一张表（它们同样按 __env 序言装载）。
    for (k, v) in &localfn_caps {
        lambda_caps_map.entry(k.clone()).or_insert_with(|| v.clone());
    }

    // w58b：每个函数自己的「引用捕获装箱集」与「局部函数表」。
    let empty_set: HashSet<String> = HashSet::new();

    // w62b：一等函数值（D4）。顶层函数名出现在「值位置」（作实参、赋给变量）时，
    // 必须与被调方期望的闭包 ABI 对齐：所有函数值统一为闭包对象指针
    // `[fn_idx:i32][pad]`，调用点以 __env=对象指针 + 声明实参经 call_indirect。
    // 顶层函数本身签名不含 __env，故为每个被值引用的顶层函数生成一个 thunk
    // `__funcval_<name>`：签名 [__env:i32, 声明形参...] → ret，体内直接调用原函数
    // 并丢弃 __env。lower_expr 的 Var 分支据此构造闭包对象（见
    // `LoweringContext::lower_funcval_box`）。
    let mut funcval_thunks_owned: Vec<Function> = Vec::new();
    {
        use crate::monomorph::AstWalk;
        // w154c：类 static 方法（带 '.' 名）同样可作一等值（`MinHeap<T>(cmpT)`
        // 比较器、`DijkstraClosestFirstIterator.compareTuples`）。此前候选过滤
        // `!name.contains('.')` 把它们排除——特化体内的 Var("Cls$T.m") 得不到
        // __funcval thunk，函数值落零 → call_indirect 类型失配 trap。实例方法
        // 仍排除（其值形态需要 this 捕获，属另一机制）。
        let static_method_names: HashSet<String> = program
            .classes
            .iter()
            .flat_map(|c| {
                c.methods
                    .iter()
                    .filter(|m| m.is_static)
                    .map(|m| m.func.name.clone())
            })
            .collect();
        // 候选：无类型参数、非合成、顶层函数或类 static 方法。
        let candidates: HashMap<String, &Function> = {
            let mut m: HashMap<String, &Function> = HashMap::new();
            for f in &all_funcs {
                if f.type_params.is_empty()
                    && f.extern_import.is_none()
                    && !f.name.starts_with("__")
                    && (!f.name.contains('.') || static_method_names.contains(&f.name))
                {
                    m.entry(f.name.clone()).or_insert(f);
                }
            }
            m
        };
        // 扫描所有函数体，收集被当作值引用的函数名（Call 的被调名不是 Var，故
        // 直接调用不会误触发；Get 的名字在 Call.name 中）。
        let mut used: HashSet<String> = HashSet::new();
        {
            let mut visit = |e: &crate::ast::Expr| {
                if let crate::ast::Expr::Var(n) = e {
                    if candidates.contains_key(n.as_str()) {
                        used.insert(n.clone());
                    } else if std::env::var("CJW_THUNK_DEBUG").is_ok() && n.contains("cmpT") {
                        eprintln!("[DBG var-seen] '{}' not-in-candidates", n);
                    }
                }
            };
            for f in &all_funcs {
                for stmt in &f.body {
                    stmt.walk(&mut visit);
                }
            }
            // w154c：构造函数体（InitDef）中的函数值引用同样需要 thunk——特化
            // init 体（`heap = MinHeap<...>(cmpT)` 的裸名 static 比较器）不在
            // all_funcs（ctor 由 InitDef 在 lowering 期合成），漏扫 → thunk 缺失
            // → 值落零 → call_indirect 类型失配。
            for c in &program.classes {
                if std::env::var("CJW_THUNK_DEBUG").is_ok() && c.name.starts_with("Dijkstra") {
                    eprintln!("[DBG initbody] {} init={:?} inits={} full-ctors-in-allfuncs={}", c.name,
                        c.init.as_ref().map(|i| i.body.len()), c.inits.len(),
                        all_funcs.iter().filter(|f| f.name.contains("Dijkstra")).count());
                }
                if let Some(i) = &c.init {
                    for stmt in &i.body {
                        stmt.walk(&mut visit);
                    }
                }
                for i in &c.inits {
                    for stmt in &i.body {
                        stmt.walk(&mut visit);
                    }
                }
                if let Some(si) = &c.static_init {
                    for stmt in si {
                        stmt.walk(&mut visit);
                    }
                }
            }
        }
        let mut used_sorted: Vec<String> = used.into_iter().collect();
        used_sorted.sort();
        for name in used_sorted {
            let orig = candidates[&name];
            // 形参：[__env:i32] + 原函数全部形参（含默认值形参，thunk 只做转发）。
            let mut params: Vec<Param> = vec![Param {
                name: "__env".to_string(),
                ty: Type::Int32,
                default: None,
                variadic: false,
                is_named: false,
                is_inout: false,
            }];
            let mut call_args: Vec<crate::ast::Expr> = Vec::new();
            for p in &orig.params {
                params.push(Param {
                    name: p.name.clone(),
                    ty: p.ty.clone(),
                    default: None,
                    variadic: p.variadic,
                    is_named: p.is_named,
                    is_inout: p.is_inout,
                });
                call_args.push(crate::ast::Expr::Var(p.name.clone()));
            }
            let body = vec![crate::ast::Stmt::Return(Some(crate::ast::Expr::Call {
                name: orig.name.clone(),
                type_args: None,
                args: call_args,
                named_args: vec![],
            }))];
            funcval_thunks_owned.push(Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: crate::ast::Visibility::Public,
                name: format!("__funcval_{}", name),
                type_params: vec![],
                constraints: vec![],
                params,
                return_type: orig.return_type.clone(),
                throws: None,
                body,
                extern_import: None,
            });
        }
        all_funcs.extend(funcval_thunks_owned.iter());
    }

    // ── w222a：实例方法作一等值（绑定方法）──
    // cjc 语义：`obj.method`（不调用）是捕获接收者的函数值。此前的字段偏移
    // 读取把方法名当字段（读到对象指针/0），后续 call_indirect 按闭包 ABI
    // 解释 → indirect call type mismatch。这里为被值引用的实例方法合成 thunk
    // `__bound_<Cls>_<method>`：签名 [__env:i32, 声明形参...] → ret，体内
    // 从闭包槽 `__env+8` 取接收者后调用原方法（lower_expr 侧构造 16 字节
    // 闭包对象 `[thunk_idx][receiver]`）。
    let mut bound_thunks_owned: Vec<Function> = Vec::new();
    {
        use crate::monomorph::AstWalk;
        use std::collections::BTreeMap;
        #[derive(Clone)]
        struct BoundSig {
            cls_ty: Type,
            params: Vec<Type>,
            ret: Type,
        }
        // 用户类：字段集合 + 非静态方法签名（按方法基名）。
        let mut class_fields: HashMap<String, HashSet<String>> = HashMap::new();
        let mut class_methods: HashMap<String, HashMap<String, BoundSig>> = HashMap::new();
        for c in &program.classes {
            class_fields
                .entry(c.name.clone())
                .or_default()
                .extend(c.fields.iter().map(|f| f.name.clone()).filter(|_| true));
            let mm = class_methods.entry(c.name.clone()).or_default();
            for m in &c.methods {
                if m.is_static {
                    continue;
                }
                let base = m
                    .func
                    .name
                    .rsplit('.')
                    .next()
                    .unwrap_or(&m.func.name)
                    .to_string();
                let ps: Vec<Type> = m
                    .func
                    .params
                    .iter()
                    .filter(|p| p.name != "this" && p.name != "self")
                    .map(|p| p.ty.clone())
                    .collect();
                let ret = m.func.return_type.clone().unwrap_or(Type::Unit);
                if ps.iter().any(ty_has_type_param) || ty_has_type_param(&ret) {
                    continue;
                }
                mm.entry(base).or_insert(BoundSig {
                    cls_ty: Type::Struct(c.name.clone(), vec![]),
                    params: ps,
                    ret,
                });
            }
        }
        let mut used: BTreeMap<(String, String), BoundSig> = BTreeMap::new();
        {
            let mut visit = |e: &crate::ast::Expr| {
                if let crate::ast::Expr::Field { object, field } = e {
                    if let Ok(Type::Struct(cls, _)) = type_ctx.infer_expr(object) {
                        if let Some(mm) = class_methods.get(&cls) {
                            if let Some(sig) = mm.get(field) {
                                let is_field = class_fields
                                    .get(&cls)
                                    .map(|f| f.contains(field))
                                    .unwrap_or(false);
                                if !is_field {
                                    used.entry((cls.clone(), field.clone()))
                                        .or_insert_with(|| sig.clone());
                                }
                            }
                        } else if cls == "Random" {
                            let ret = match field.as_str() {
                                "nextInt8" => Some(Type::Int8),
                                "nextInt16" => Some(Type::Int16),
                                "nextInt32" => Some(Type::Int32),
                                "nextInt64" => Some(Type::Int64),
                                "nextUInt8" => Some(Type::UInt8),
                                "nextUInt16" => Some(Type::UInt16),
                                "nextUInt32" => Some(Type::UInt32),
                                "nextUInt64" => Some(Type::UInt64),
                                "nextBool" => Some(Type::Bool),
                                "nextFloat16" => Some(Type::Float16),
                                "nextFloat32" => Some(Type::Float32),
                                "nextFloat64" => Some(Type::Float64),
                                _ => None,
                            };
                            if let Some(ret) = ret {
                                used.entry((cls.clone(), field.clone())).or_insert(BoundSig {
                                    cls_ty: Type::Struct("Random".to_string(), vec![]),
                                    params: vec![],
                                    ret,
                                });
                            }
                        }
                    }
                }
            };
            for f in &all_funcs {
                for stmt in &f.body {
                    stmt.walk(&mut visit);
                }
            }
            for c in &program.classes {
                if let Some(i) = &c.init {
                    for stmt in &i.body {
                        stmt.walk(&mut visit);
                    }
                }
                for i in &c.inits {
                    for stmt in &i.body {
                        stmt.walk(&mut visit);
                    }
                }
                if let Some(si) = &c.static_init {
                    for stmt in si {
                        stmt.walk(&mut visit);
                    }
                }
            }
        }
        for ((cls, method), sig) in used {
            let mut params: Vec<Param> = vec![Param {
                name: "__env".to_string(),
                ty: Type::Int32,
                default: None,
                variadic: false,
                is_named: false,
                is_inout: false,
            }];
            let mut call_args: Vec<crate::ast::Expr> = Vec::new();
            for (i, t) in sig.params.iter().enumerate() {
                let name = format!("__bp{}", i);
                params.push(Param {
                    name: name.clone(),
                    ty: t.clone(),
                    default: None,
                    variadic: false,
                    is_named: false,
                    is_inout: false,
                });
                call_args.push(crate::ast::Expr::Var(name));
            }
            let recv = crate::ast::Expr::Call {
                name: "__bound_this".to_string(),
                type_args: None,
                args: vec![crate::ast::Expr::Var("__env".to_string())],
                named_args: vec![],
            };
            let let_stmt = crate::ast::Stmt::Let {
                pattern: crate::ast::Pattern::Binding("__bt".to_string()),
                ty: Some(sig.cls_ty.clone()),
                value: recv,
            };
            let mc = crate::ast::Expr::MethodCall {
                object: Box::new(crate::ast::Expr::Var("__bt".to_string())),
                method: method.clone(),
                args: call_args,
                named_args: vec![],
                type_args: None,
                optional: false,
            };
            let body = if matches!(sig.ret, Type::Unit) {
                vec![let_stmt, crate::ast::Stmt::Expr(mc)]
            } else {
                vec![let_stmt, crate::ast::Stmt::Return(Some(mc))]
            };
            bound_thunks_owned.push(Function {
                is_unsafe: false,
                is_mut: false,
                is_c_func: false,
                is_const: false,
                visibility: crate::ast::Visibility::Public,
                name: format!("__bound_{}_{}", cls, method),
                type_params: vec![],
                constraints: vec![],
                params,
                return_type: Some(sig.ret.clone()),
                throws: None,
                body,
                extern_import: None,
            });
        }
    }
    all_funcs.extend(bound_thunks_owned.iter());

    // w75b（项 3）：`Option<C>`（C 为实现了 Hashable/Equatable 的类）作 HashMap
    // 键时，cjc 1.0.5 实测语义是把哈希/相等**委托给 C 的 hashCode/operator ==**
    // （不同实例只要 hashCode/== 相等即同键），而非按对象指针。为把该语义接入
    // 既有「键槽 + 哈希 + call_indirect 相等」的 struct 键路径，为每个非泛型
    // Equatable 类合成两个薄包装：解包 Option 载荷后转调用户方法。
    // （未被用作 Option 键时这些函数为死代码，不影响语义。）
    let option_wrappers_owned = synthesize_option_user_wrappers(program);
    all_funcs.extend(option_wrappers_owned.iter());

    for (i, func) in all_funcs.iter().enumerate() {
        let idx = import_offset + i as u32;
        // 修饰名（按参数数量）：精确匹配重载版本
        if func.name.starts_with("__") && func.name.ends_with("_init") {
            // w57a：构造函数用「名字 + 类型」完整修饰名，避免同 arity 不同类型
            // 的重载互相覆盖；同时保留 arity 修饰名作为回退（首个定义优先）。
            func_indices.insert(init_mangled_name(&func.name, &func.params), idx);
            func_indices.entry(format!("{}${}", func.name, func.params.len())).or_insert(idx);
        } else {
            // w154i：同 arity 重载共享 `name$arity` 键。命名形参（`all!: T`）版本
            // 不可被位置实参调用，若让它占据该键，位置调用（`s.contains(x)`）会被
            // 误绑到命名版本体（字符串实参当集合 for-in → 哈希垃圾指针 → wasm 陷阱）。
            // 全位置形参版本优先占据；无全位置版本时命名版本作回退。
            let arity_key = format!("{}${}", func.name, func.params.len());
            if func.params.iter().any(|p| p.is_named) {
                func_indices.entry(arity_key).or_insert(idx);
            } else {
                func_indices.insert(arity_key, idx);
            }
        }
        // w91c：三态构造模型的 full/tail 合成函数按「名字 + 形参类型」登记完整
        // 修饰名（入口/委派调用点以该精确键解析，避免同 arity 重载互相覆盖）。
        if func.name.contains(".__ctor_full") || func.name.contains(".__ctor_tail") {
            func_indices.insert(init_mangled_name(&func.name, &func.params), idx);
        }
        // 原名：仅当尚未注册时插入（保留首个定义的覆盖规则；重载场景应走修饰名路径）
        func_indices.entry(func.name.clone()).or_insert(idx);
    }

    // 注册运行时助手函数索引（与 CHIRCodeGen 中的 RT_NAMES 顺序一致）
    let rt_base = import_offset + all_funcs.len() as u32;
    let rt_names = [
        "__rt_println_i64", "__rt_print_i64",
        "__rt_println_str", "__rt_print_str",
        "__rt_println_bool", "__rt_print_bool",
        "__rt_println_empty",
        "__alloc",
        "sin", "cos", "tan", "exp", "log", "pow",
        "__i64_to_str", "__bool_to_str", "__str_to_i64",
        "__str_concat", "__f64_to_str",
        "now", "randomInt64", "randomFloat64",
        "__str_contains", "__str_starts_with", "__str_ends_with", "__str_trim",
        "__str_to_array", "__str_index_of", "__str_replace",
        // Collections (must match RT_NAMES in chir_codegen.rs)
        "__arraylist_new", "__arraylist_append", "__arraylist_get", "__arraylist_set", "__arraylist_remove", "__arraylist_size",
        "__hashmap_new", "__hashmap_put", "__hashmap_get", "__hashmap_contains", "__hashmap_remove", "__hashmap_size",
        "__hashset_new", "__hashset_add", "__hashset_contains", "__hashset_size",
        "__pow_i64", "__pow_f64",
        "__str_repeat",
        // w31a: checked 模式助手（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__checked_add_i32", "__checked_sub_i32", "__checked_mul_i32",
        "__checked_add_i64", "__checked_sub_i64", "__checked_mul_i64",
        "__checked_addu_i32", "__checked_subu_i32", "__checked_mulu_i32",
        "__checked_addu_i64", "__checked_subu_i64", "__checked_mulu_i64",
        "__checked_str_eq",
        "__arr_get_i32", "__arr_get_i64", "__arr_get_f64",
        "__arr_set_i32", "__arr_set_i64", "__arr_set_f64",
        // w52b: String API 余项（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__str_index_of_byte", "__str_last_index_of", "__str_last_index_of_byte",
        // w54a: Array API 余项（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__arr_index_of", "__arr_index_of_f", "__arr_slice", "__arr_concat",
        // w54c: __u64_to_str 位于 RT_NAMES 中 w54a 与 w54b 之间，镜像表必须同步以保持索引对齐
        "__u64_to_str",
        // w54b: String API / 迭代 / 插值余项（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__str_split", "__str_substring", "__str_pad_start", "__str_pad_end",
        "__str_ascii_lower", "__str_ascii_upper", "__str_count", "__str_compare",
        "__str_lines", "__str_byte_at", "__rune_to_str",
        // w55c: HashMap<String,_> 内容哈希（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__str_hash", "__hashmap_put_str", "__hashmap_get_str", "__hashmap_contains_str",
        // w56d: 容器方法余项（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__arraylist_insert", "__hashmap_remove_str", "__hashset_remove",
        // w56d: 大整数部分浮点格式化（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__f64_int_str",
        // w56d: HashMap keys()/values() 快照（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__hashmap_keys",
        // w59b: stderr 字符串打印（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__rt_eprint_str",
        "__rt_eprintln_str",
        // w59b: 哈希容器扩容（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__hashmap_grow",
        "__hashset_grow",
        "__hashmap_grow_str",
        // w61a: 异常调用栈快照（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__exc_snapshot",
        "__out_write",
        "__out_flush",
        // w62b: String.runes() 逐 Rune 解码（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__str_rune_at",
        // w62c: std.convert parse 助手（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__parse_i64",
        "__parse_f64",
        // w67d: 切片边界守卫与 HashSet<struct> 自定义哈希（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__arr_slice_guard",
        "__hashset_add_struct", "__hashset_contains_struct", "__hashset_remove_struct",
        // w67c: Array<Array<T>>.flatten 助手（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__arr_flat",
        // w67c: zip(b)(a) 配对助手（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__arr_zip",
        // w69d: String.toRuneArray 逐 Rune 解码为数组（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__str_to_rune_array",
        // w69d: Rune 数组/字节数组 → String（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__runes_to_str",
        "__arr_bytes_to_str",
        // w70b（项 1）: zip(b) 部分应用闭包调用目标（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__zip_curried",
        // w70b（项 3）: HashMap.toArray() 插入序元组数组（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__hashmap_to_array",
        // w72a（D5）: HashMap 以 Hashable struct 为键的 put/get/contains/remove（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__hashmap_put_struct", "__hashmap_get_struct", "__hashmap_contains_struct", "__hashmap_remove_struct",
        // w74b（D5）: Option<i64 载荷> 作 HashMap 键的哈希/相等（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__option_hash_i64", "__option_eq_i64",
        // w75b（项 3）: Option<String> 按内容 / Option<class> 按对象指针（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__option_hash_str", "__option_eq_str", "__option_hash_ptr", "__option_eq_ptr",
        // w78b（项 2）: String.hashCode() 的 wyhash 内容哈希（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__str_wyhash",
        // w85b（D10）: std.math.atan2 四象限反正切（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "atan2",
        // w86a（项 2）：checked 模式 ArrayList 越界检查读/写（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__arraylist_get_chk", "__arraylist_set_chk",
        // w94a：Option<值类型载荷> 作 HashMap/HashSet 键的哈希/相等（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__option_hash_i32", "__option_eq_i32",
        "__option_hash_f32", "__option_eq_f32",
        "__option_hash_f64", "__option_eq_f64",
        // w94a：HashSet 用户元素插入序快照（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__hashset_iter_array",
        // w95a：HashSet<String> 内容哈希辅助（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__hashset_grow_str", "__hashset_add_str", "__hashset_contains_str", "__hashset_remove_str",
        // w104b：Float16 算术结果 half 精度舍回（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__f16_round",
        // w124a：@OverflowSaturating 下 int 加/减/乘饱和助手（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__sat_add_i32_s", "__sat_sub_i32_s", "__sat_mul_i32_s",
        "__sat_add_i64_s", "__sat_sub_i64_s", "__sat_mul_i64_s",
        "__sat_add_i32_u", "__sat_sub_i32_u", "__sat_mul_i32_u",
        "__sat_add_i64_u", "__sat_sub_i64_u", "__sat_mul_i64_u",
        // w127c：toString(radix:) 整数进制文本化（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__i64_to_str_radix", "__u64_to_str_radix",
        // w128c：修订版整数 parse（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__parse_int_i8", "__parse_int_i16", "__parse_int_i32", "__parse_int_i64",
        "__parse_int_u8", "__parse_int_u16", "__parse_int_u32", "__parse_int_u64",
        // w135b：Range 变量切片 step 校验（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__range_step_check",
        // w143a：Array.copyTo 4 参区间拷贝 / Array.clone(Range) 计数核验
        // （必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__arr_copy_to_range", "__arr_range_count",
        // w146b：用户键 contains/get/remove 的 hashCode 预筛桶查找
        // （必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__hashmap_struct_hashop", "__hashset_struct_hashop",
        // w156：Iterable/Collection 接口 for-in 的 RT 容器快照
        // （必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__iface_iter_array",
        // w158c：std 容器接口运行期判型
        // （必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__iface_kind",
        // w168a：std.random.Random(seed) MT19937-64 构造/抽取
        // （必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__random_new", "__random_next",
        // w168a：@OverflowWrapping 整数幂
        // （必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__pow_i64_wrap",
        // w169a：Random 带 upper 实参抽取
        // （必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__random_next_upper",
        // w175a：Random.nextBits / nextGaussian*
        // （必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__random_next_bits", "__random_gauss",
        // w226a：String isAscii/isAsciiBlank/toAsciiTitle/equalsIgnoreAsciiCase
        // 与 UTF-8 校验（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__str_is_ascii", "__str_is_ascii_blank", "__str_ascii_title",
        "__str_eq_ignore_case", "__utf8_validate", "__str_trim_pred",
        // w229a：顺序容器 reserve 容量增长（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__arraylist_reserve",
        // w231a：TreeMap/TreeSet（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__treemap_new", "__treemap_cmp", "__treemap_lower_bound",
        "__treemap_add", "__treemap_get", "__treemap_contains", "__treemap_remove",
        "__treemap_key_at", "__treemap_val_at", "__treemap_to_array",
        "__treemap_clone", "__treemap_eq", "__treemap_clear",
        // w234a：ArrayQueue/ArrayDeque 追加（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__arrayqueue_append",
        // w240a：Rune.fromUtf8 解码（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__rune_from_utf8",
        // w242a：浮点位型重解释（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__f64_bits", "__f64_from_bits", "__f32_bits", "__f32_from_bits",
        "__f16_bits", "__f16_from_bits",
    ];
    for (i, name) in rt_names.iter().enumerate() {
        func_indices.insert(name.to_string(), rt_base + i as u32);
    }
    // G8: --gc String 助手（仅在启用 GC 时追加，索引与 codegen 一致）。
    // 名单长度即条数（与 chir_codegen 的 GC_STRING_RT 同序，避免硬编码漂移）。
    const GC_STRING_HELPERS: &[&str] = &[
        "__gc_linear_to_str", "__gc_str_concat", "__gc_str_eq", "__gc_str_compare",
        "__gc_str_contains", "__gc_str_starts_with", "__gc_str_ends_with",
        "__gc_print_str", "__gc_println_str",
        "__gc_eprint_str", "__gc_eprintln_str",
        // §pkg3(d)：String.hashCode() 的 GC array-i8 内容哈希（须与 codegen 同序末尾）
        "__gc_str_wyhash",
        // 阶段 6（6b-2）：GC 串→线性串桥（须与 codegen GC_STRING_RT 同序末尾）
        "__gc_str_to_linear",
    ];
    if gc_types.gc_string() {
        let gc_base = rt_base + rt_names.len() as u32;
        for (k, name) in GC_STRING_HELPERS.iter().enumerate() {
            func_indices.insert(name.to_string(), gc_base + k as u32);
        }
    }
    // 任务包 #4（2.1a）: --gc ArrayList<ref> 助手（GC String 助手之后，与 codegen
    // 的 GcTypeMap::gc_arraylist_rt_names 同序）。
    if !gc_types.arraylists.is_empty() {
        let al_base = rt_base
            + rt_names.len() as u32
            + if gc_types.gc_string() { GC_STRING_HELPERS.len() as u32 } else { 0 };
        for (k, name) in gc_types.gc_arraylist_rt_names().iter().enumerate() {
            func_indices.insert(name.clone(), al_base + k as u32);
            if std::env::var("CJWASM_GC_DEBUG").is_ok() {
                eprintln!("[gc] al-helper {} idx={}", name, al_base + k as u32);
            }
        }
    }

    // 任务包 #5（阶段 4a）: --gc HashMap/HashSet 助手（ArrayList 助手之后，与
    // codegen 的 GcTypeMap::gc_hash_rt_names 同序）。
    if !gc_types.hashmaps.is_empty() || !gc_types.hashsets.is_empty() {
        let hash_base = rt_base
            + rt_names.len() as u32
            + if gc_types.gc_string() { GC_STRING_HELPERS.len() as u32 } else { 0 }
            + gc_types.gc_arraylist_rt_names().len() as u32;
        for (k, name) in gc_types.gc_hash_rt_names().iter().enumerate() {
            func_indices.insert(name.clone(), hash_base + k as u32);
            if std::env::var("CJWASM_GC_DEBUG").is_ok() {
                eprintln!("[gc] hash-helper {} idx={}", name, hash_base + k as u32);
            }
        }
    }

    // w74d：直接实现接口的结构体实例带 4B RTTI 头，字段偏移整体 +4。
    let struct_rtti_names = struct_rtti_names(&program.structs);
    let struct_rtti_set: HashSet<String> = struct_rtti_names.iter().cloned().collect();

    // 构建结构体字段偏移表
    let mut struct_field_offsets = HashMap::new();
    for struct_def in &program.structs {
        let mut offsets = HashMap::new();
        let mut offset = if struct_rtti_set.contains(&struct_def.name) { 4u32 } else { 0u32 };
        // w105c：static 字段是模块级全局槽（`__static_<S>_<f>`），不占实例布局，
        // 从实例字段偏移计算中排除（否则会虚增实例大小、并使其后的实例字段偏移
        // 与 cjc 不一致）。class 布局保持既有行为不动。
        for field in struct_def.fields.iter().filter(|f| !f.is_static) {
            offsets.insert(field.name.clone(), offset);
            offset += field.ty.size() as u32;
        }
        struct_field_offsets.insert(struct_def.name.clone(), offsets);
    }
    // Range 虚拟结构体：[start:i64 @0][end:i64 @8][step:i64 @16][inclusive:i64 @24]
    // w58c：扩展 step / inclusive，供 .step / .isEmpty() / 变量 Range 迭代使用。
    {
        let mut range_offsets = HashMap::new();
        range_offsets.insert("start".to_string(), 0u32);
        range_offsets.insert("end".to_string(), 8u32);
        range_offsets.insert("step".to_string(), 16u32);
        range_offsets.insert("inclusive".to_string(), 24u32);
        struct_field_offsets.insert("Range".to_string(), range_offsets);
    }

    // 构建类字段偏移表 + 完整字段信息（含类型）
    let mut class_field_offsets = HashMap::new();
    let mut class_field_info: HashMap<String, HashMap<String, (u32, Type)>> = HashMap::new();
    // struct 字段也加入 class_field_info，供 struct 方法中 this.field 访问
    for struct_def in &program.structs {
        let mut offsets = HashMap::new();
        let mut info = HashMap::new();
        let mut offset = if struct_rtti_set.contains(&struct_def.name) { 4u32 } else { 0u32 };
        // w105c：与上方 struct_field_offsets 保持一致，static 字段不占实例布局。
        for field in struct_def.fields.iter().filter(|f| !f.is_static) {
            offsets.insert(field.name.clone(), offset);
            info.insert(field.name.clone(), (offset, field.ty.clone()));
            offset += field.ty.size() as u32;
        }
        class_field_offsets.insert(struct_def.name.clone(), offsets);
        class_field_info.insert(struct_def.name.clone(), info);
    }
    // 构建每个类的完整字段布局（父类字段在前，子类字段在后）
    // 先构建类定义映射
    let class_defs: HashMap<String, &crate::ast::ClassDef> = program.classes.iter()
        .map(|c| (c.name.clone(), c))
        .collect();
    // 递归计算类的字段布局
    fn build_class_fields(
        class_name: &str,
        class_defs: &HashMap<String, &crate::ast::ClassDef>,
        cache: &mut HashMap<String, (HashMap<String, u32>, HashMap<String, (u32, Type)>)>,
    ) {
        if cache.contains_key(class_name) { return; }
        let cd = match class_defs.get(class_name) {
            Some(cd) => cd,
            None => return,
        };
        // w58a：Exception 基类强制带 RTTI 头（type id @0，message 字段随之后移），
        // 使裸 `Exception(...)` 抛出的对象也能参与运行期类型匹配。
        // w66b：所有类实例统一在对象头 offset 0 存放运行期类型 id。运行时判型
        // （接口/类类型模式、is/as、虚派发）依赖该头；若部分类无头，其 obj+0 读到
        // 首字段值，可能与真实类 id 碰撞，导致 `case p: I` 对非实现类误判。
        let needs_vtable = true;
        let mut offsets = HashMap::new();
        let mut info = HashMap::new();
        let mut offset = if needs_vtable { 4u32 } else { 0u32 };
        // 先添加父类字段
        if let Some(ref parent) = cd.extends {
            build_class_fields(parent, class_defs, cache);
            if let Some((p_offsets, p_info)) = cache.get(parent) {
                for (name, &off) in p_offsets {
                    offsets.insert(name.clone(), off);
                }
                for (name, val) in p_info {
                    info.insert(name.clone(), val.clone());
                }
                offset = p_offsets.values().copied().max().unwrap_or(offset);
                if let Some(max_entry) = p_info.values().max_by_key(|(o, _)| *o) {
                    offset = max_entry.0 + max_entry.1.size();
                }
            }
        }
        // 再添加自己的字段
        for field in &cd.fields {
            if !offsets.contains_key(&field.name) {
                offsets.insert(field.name.clone(), offset);
                info.insert(field.name.clone(), (offset, field.ty.clone()));
                offset += field.ty.size() as u32;
            }
        }
        // w88b：类名形式主构造函数的成员变量参数隐式定义实例字段（6.1.2.1(11)）。
        // parser 为保持 sema 6.1.2.1(16) 判定不把它们写入 `fields`，此处按
        // member_param_flags 合成布局，使构造体/方法体内 `x` / `this.x` 可解析。
        for init in cd.init.iter().chain(cd.inits.iter()) {
            for (p, flag) in init.params.iter().zip(init.member_param_flags.iter()) {
                if *flag && !offsets.contains_key(&p.name) {
                    offsets.insert(p.name.clone(), offset);
                    info.insert(p.name.clone(), (offset, p.ty.clone()));
                    offset += p.ty.size() as u32;
                }
            }
        }
        cache.insert(class_name.to_string(), (offsets, info));
    }
    let mut field_cache: HashMap<String, (HashMap<String, u32>, HashMap<String, (u32, Type)>)> = HashMap::new();
    for cd in &program.classes {
        build_class_fields(&cd.name, &class_defs, &mut field_cache);
    }
    for (name, (offsets, info)) in field_cache {
        class_field_offsets.insert(name.clone(), offsets);
        class_field_info.insert(name, info);
    }

    // 构建"方法名 → 类名"映射，用于 lower_function 时传入类上下文
    let mut method_class_map: HashMap<String, String> = HashMap::new();
    for class_def in &program.classes {
        for method in &class_def.methods {
            method_class_map.insert(method.func.name.clone(), class_def.name.clone());
        }
        let init_name = format!("__{}_init", class_def.name);
        method_class_map.insert(init_name, class_def.name.clone());
    }
    // w102a：结构体合成构造 `__<S>_init` 同样需要结构体上下文（`this` 绑定、
    // 裸字段/方法按结构体解析）。
    for init_name in &struct_init_ctor_names {
        if let Some(owner) = init_name
            .strip_prefix("__")
            .and_then(|n| n.strip_suffix("_init"))
        {
            method_class_map.insert(init_name.clone(), owner.to_string());
        }
    }
    // w91c：三态构造模型的 full/tail 合成函数需类上下文（this、裸字段访问、
    // 局部函数/λ 捕获 this 均按该类解析）。按构造声明序登记每个重载的合成名。
    for c in &program.classes {
        if ctor_model.contains(&c.name) {
            let n = ctor_inits(c).len().max(1);
            for i in 0..n {
                method_class_map.insert(ctor_variant_name(&c.name, "full", i), c.name.clone());
                method_class_map.insert(ctor_variant_name(&c.name, "tail", i), c.name.clone());
            }
        }
    }
    // w57b：接口默认方法 `I.f` 与其类方法同样需要类/接口上下文（this 解析、
    // 默认体内对其它接口方法的隐式 this 调用）。
    for it in &program.interfaces {
        for m in &it.methods {
            if m.default_body.is_some() {
                method_class_map.insert(format!("{}.{}", it.name, m.name), it.name.clone());
            }
        }
    }
    // struct 方法（parser 已转为 "StructName.method" 顶级函数）也加入映射
    let struct_names: std::collections::HashSet<String> = program.structs.iter().map(|s| s.name.clone()).collect();
    for func in &all_funcs {
        if let Some(dot) = func.name.find('.') {
            let prefix = &func.name[..dot];
            if struct_names.contains(prefix) && !method_class_map.contains_key(&func.name) {
                method_class_map.insert(func.name.clone(), prefix.to_string());
            }
        }
    }
    // w71b（D7）：枚举实例方法（parser 转为 `Enum.method(this, ...)` 顶级函数）
    // 同样需要类上下文。此前枚举方法未登记，方法体内无前缀调用另一实例方法
    // （`report()` 内 `label()`/`area()`）无法按隐式 this 解析，静默返回 0。
    // 泛型枚举单态化名以 `$` 分隔，取基名判枚举归属，但类上下文用完整前缀。
    let enum_names: std::collections::HashSet<String> =
        program.enums.iter().map(|e| e.name.clone()).collect();
    for func in &all_funcs {
        let has_this = func.params.first().map(|p| p.name == "this").unwrap_or(false);
        if !has_this {
            continue;
        }
        if let Some(dot) = func.name.find('.') {
            let prefix = &func.name[..dot];
            let base = prefix.split('$').next().unwrap_or(prefix);
            if enum_names.contains(base) && !method_class_map.contains_key(&func.name) {
                method_class_map.insert(func.name.clone(), prefix.to_string());
            }
        }
    }
    // w65b：类/struct 上的 extend 方法同样需要类上下文 —— 扩展体内隐式 `this`
    // 绑定与裸字段访问（`n` → `this.n`）按被扩展类型解析；否则 receiver 传入后
    // 字段读取基址错误（e01 `extend Dog { func bark() { ... n ... } }`）。
    // 仅当被扩展类型确实是带布局的类/struct（class_field_info 有登记）时加入；
    // 内建标量/字符串扩展（`extend Int64`）的 `this` 是值型形参，不设类上下文。
    for ext in &program.extends {
        if class_field_info.contains_key(ext.target_type.as_str()) {
            for m in &ext.methods {
                method_class_map.entry(m.name.clone()).or_insert(ext.target_type.clone());
            }
        }
    }
    // w65b：单态化后的 extend 方法（`Pair$Int64.swapped`，由 monomorph 合成到
    // program.functions）同样需要类上下文；按前缀（Pair$Int64，已登记字段布局）
    // 解析裸字段访问。
    for func in &all_funcs {
        if let Some(dot) = func.name.find('.') {
            let prefix = &func.name[..dot];
            if class_field_info.contains_key(prefix) {
                method_class_map.entry(func.name.clone()).or_insert(prefix.to_string());
            }
        }
    }

    // 注册内建 Option / Result 枚举（若用户未自定义）
    let has_user_option = program.enums.iter().any(|e| e.name == "Option");
    let has_user_result = program.enums.iter().any(|e| e.name == "Result");
    let mut all_enums = program.enums.clone();
    if !has_user_option {
        all_enums.push(crate::ast::EnumDef {
            visibility: crate::ast::Visibility::Public,
            name: "Option".to_string(),
            type_params: vec![],
            constraints: vec![],
            variants: vec![
                crate::ast::EnumVariant { name: "None".to_string(), payload: None },
                crate::ast::EnumVariant { name: "Some".to_string(), payload: Some(Type::Int64) },
            ],
            props: vec![],
            derives_equatable: false,
        });
    }
    if !has_user_result {
        all_enums.push(crate::ast::EnumDef {
            visibility: crate::ast::Visibility::Public,
            name: "Result".to_string(),
            type_params: vec![],
            constraints: vec![],
            variants: vec![
                crate::ast::EnumVariant { name: "Ok".to_string(), payload: Some(Type::Int64) },
                crate::ast::EnumVariant { name: "Err".to_string(), payload: Some(Type::String) },
            ],
            props: vec![],
            derives_equatable: false,
        });
    }
    // w54b: 内建 Ordering 枚举（String.compare 的返回值）。
    // 判别值 LT=0 / EQ=1 / GT=2，与 __str_compare / 插值/toString 的映射一致。
    if !program.enums.iter().any(|e| e.name == "Ordering") {
        all_enums.push(crate::ast::EnumDef {
            visibility: crate::ast::Visibility::Public,
            name: "Ordering".to_string(),
            type_params: vec![],
            constraints: vec![],
            variants: vec![
                crate::ast::EnumVariant { name: "LT".to_string(), payload: None },
                crate::ast::EnumVariant { name: "EQ".to_string(), payload: None },
                crate::ast::EnumVariant { name: "GT".to_string(), payload: None },
            ],
            props: vec![],
            derives_equatable: false,
        });
    }

    // 构建函数参数表（含修饰名和原名），用于命名参数默认值补全
    let mut func_params: HashMap<String, Vec<Param>> = HashMap::new();
    for func in &all_funcs {
        let params = func.params.clone();
        if func.name.starts_with("__") && func.name.ends_with("_init") {
            // w57a：构造函数参数表同样用完整修饰名注册，并保留 arity 回退键。
            func_params.insert(init_mangled_name(&func.name, &params), params.clone());
            func_params.entry(format!("{}${}", func.name, func.params.len())).or_insert(params.clone());
        } else {
            // w154i：与 func_indices 同规则——同 arity 重载共享键时全位置形参版本
            // 优先（命名形参版本不可被位置实参调用）。
            let arity_key = format!("{}${}", func.name, func.params.len());
            if params.iter().any(|p| p.is_named) {
                func_params.entry(arity_key).or_insert(params.clone());
            } else {
                func_params.insert(arity_key, params.clone());
            }
        }
        // w91c：三态构造 full/tail 的完整修饰名参数表（供入口/委派调用点查签名）。
        if func.name.contains(".__ctor_full") || func.name.contains(".__ctor_tail") {
            func_params.insert(init_mangled_name(&func.name, &params), params.clone());
        }
        func_params.entry(func.name.clone()).or_insert(params);
    }

    // 构建函数返回类型表
    //
    // w75b（项 1）：sema 预分析推断无返回标注函数/方法的返回类型（由 return
    // 表达式/末尾表达式推断；无 return 则 Unit）。CHIR 此前只读显式标注，
    // 使「返回闭包/标量」的无标注函数在签名与调用点都落成 Unit。此处把
    // 推断结果并入同一张表，lower_function 与本表的所有消费者共用。
    let sema_inferred = crate::sema::analyze(program).inferred_return_types;
    let mut func_return_types: HashMap<String, crate::ast::Type> = HashMap::new();
    for func in &all_funcs {
        // w89b：`mut prop` 的脱糖 setter（`Cls.__set_<prop>`）恒返回 Unit。
        // sema 的按名返回类型推断会把 setter 体末尾表达式（如局部闭包）当成
        // 返回类型，使函数签名返回函数值，语句位置调用残留 i32（非法 wasm）。
        if func.name.contains(".__set_") && func.return_type.is_none() {
            func_return_types.insert(func.name.clone(), crate::ast::Type::Unit);
            func_return_types.insert(
                format!("{}${}", func.name, func.params.len()),
                crate::ast::Type::Unit,
            );
            continue;
        }
        if let Some(ref ret_ty) = func.return_type {
            // w81c(D18)：返回类型可能是类型别名（`func f(): IntList`），展开为
            // 真实泛型实例（ArrayList<Int64>），使调用点得到正确的容器类型以分派
            // 方法/下标（否则 size 读 0、下标越界）。
            let ret_ty = type_ctx.expand_type_alias(ret_ty);
            func_return_types.insert(func.name.clone(), ret_ty);
        } else if let Some(inferred) = sema_inferred.get(&func.name) {
            let inferred = type_ctx.expand_type_alias(inferred);
            func_return_types.insert(func.name.clone(), inferred);
        } else {
            // w89b：monomorph 合成的泛型实例（`f$String`）等既无标注也不在 sema
            // 推断表中的函数，就地按函数体推断返回类型。否则调用点按 Unit 处理，
            // 把返回指针的调用当语句丢弃（`f<String>().x = v` 生成非法 wasm）。
            // main 保持 Unit（sema 对 main 不做返回类型推断；否则变成 i64 返回值，
            // wasmtime 会额外打印退出码）。
            if func.name == "main" {
                continue;
            }
            let mut known = type_ctx.locals.clone();
            for p in &func.params {
                known.insert(p.name.clone(), p.ty.clone());
            }
            if let Some(cls) = method_class_map.get(&func.name) {
                if let Some(fields) = class_field_info.get(cls.as_str()) {
                    for (fname, (_, fty)) in fields {
                        known.insert(fname.clone(), fty.clone());
                    }
                }
            }
            {
                let mut lctx = type_ctx.clone();
                lctx.collect_locals_from_function(func);
                for (k, v) in &lctx.locals {
                    known.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
            if let Some(ret) = crate::sema::infer_return_from_body(&func.body, &known) {
                let ret = type_ctx.expand_type_alias(&ret);
                func_return_types.insert(func.name.clone(), ret);
            }
        }
    }
    // w91c：三态构造 full/tail 合成函数以完整修饰名登记返回类型（Unit），
    // 使入口/委派调用点的静态类型归正为 Unit（否则 infer_expr 按大写类名
    // 误判为 Struct，语句位置对无返回值调用生成 Drop → 栈失配）。
    for func in &all_funcs {
        if func.name.contains(".__ctor_full") || func.name.contains(".__ctor_tail") {
            let ret = func.return_type.clone().unwrap_or(crate::ast::Type::Unit);
            func_return_types.insert(init_mangled_name(&func.name, &func.params), ret);
        }
    }
    // w89b：函数值 thunk（`__funcval_<fn>`）的返回类型继承原函数。此前 thunk 的
    // AST return_type 为空 → 签名 Unit，而调用点按原函数返回类型做 call_indirect，
    // 表内签名不一致 → 运行期 indirect call type mismatch。
    for func in &all_funcs {
        if let Some(orig) = func.name.strip_prefix("__funcval_") {
            if let Some(t) = func_return_types.get(orig).cloned() {
                func_return_types.insert(func.name.clone(), t.clone());
                func_return_types.insert(format!("{}${}", func.name, func.params.len()), t);
            }
        }
    }
    // w89b：同名不同 arity 的重载（典型：`operator func[](i)` 与
    // `operator func[](i, v!)` 共享 "op_index" 名）不能共用按名字记录的推断返回
    // 类型，否则 getter 的 Int64 会被 setter 继承，setter 被编译成 i64 返回而
    // 函数体无结果（非法 wasm：if 分支残留 i64）。这里为「名字重复」的函数按
    // 各自函数体重新推断，并以 `name$arity` 记录（推断不出记 Unit）。
    {
        let mut name_counts: HashMap<&str, usize> = HashMap::new();
        for func in &all_funcs {
            *name_counts.entry(func.name.as_str()).or_default() += 1;
        }
        for func in &all_funcs {
            if func.return_type.is_some() {
                continue;
            }
            // w89b：仅运算符重载（`op_index` 读写等）需要按 arity 独立推断；
            // 普通同名重载保持既有按名推断行为，避免改变其调用点类型。
            if !func.name.contains(".op_") {
                continue;
            }
            if name_counts.get(func.name.as_str()).copied().unwrap_or(0) <= 1 {
                continue;
            }
            let mut known = type_ctx.locals.clone();
            for p in &func.params {
                known.insert(p.name.clone(), p.ty.clone());
            }
            if let Some(cls) = method_class_map.get(&func.name) {
                if let Some(fields) = class_field_info.get(cls.as_str()) {
                    for (fname, (_, fty)) in fields {
                        known.insert(fname.clone(), fty.clone());
                    }
                }
            }
            {
                let mut lctx = type_ctx.clone();
                lctx.collect_locals_from_function(func);
                for (k, v) in &lctx.locals {
                    known.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
            let ret = crate::sema::infer_return_from_body(&func.body, &known)
                .map(|t| type_ctx.expand_type_alias(&t))
                .unwrap_or(crate::ast::Type::Unit);
            func_return_types.insert(format!("{}${}", func.name, func.params.len()), ret);
        }
    }

    // w154i：函数索引 → 实际发射签名的返回类型。虚派发 ladder 的结果块类型必须
    // 与臂内 `call <fi>` 的实际返回宽度一致；按键名（`name$arity`）查不可靠——
    // 同名同 arity 的重载共享键（last-wins），单态化类名在 sema 表常无条目。
    // 取值顺序与 lower_function 的签名推导完全一致：显式标注 → `name$arity`
    // 推断 → 裸名推断 → Unit。
    let mut func_ret_by_idx: HashMap<u32, crate::ast::Type> = HashMap::new();
    for (i, func) in all_funcs.iter().enumerate() {
        let idx = import_offset + i as u32;
        let arity_key = format!("{}${}", func.name, func.params.len());
        let ret = func
            .return_type
            .clone()
            .or_else(|| func_return_types.get(&arity_key).cloned())
            .or_else(|| func_return_types.get(&func.name).cloned())
            .unwrap_or(crate::ast::Type::Unit);
        func_ret_by_idx.insert(idx, type_ctx.expand_type_alias(&ret));
    }

    // w82f：同名同 arity 的重载表（`name$arity` → 声明序候选）。`func_indices`
    // 对同一 `name$arity` 仅保留最后声明的索引（last-wins），使 `f(Int8(1))`
    // 与 `f(UInt8(1))` 都派发到后声明的重载。调用点据此表按实参静态类型决议。
    // 每项为 (形参 AST 类型, 返回类型, 函数索引)，保持声明序（确定性）。
    // 构造器（`__X_init`）不在此列——构造重载由 `find_init_overload` 处理。
    // 仅保留出现 ≥2 次的名字，单候选调用点直接走原有 name$arity 路径。
    {
        let mut function_overloads: HashMap<String, Vec<(Vec<Type>, Type, u32)>> = HashMap::new();
        // b151a：按函数基名的完整形参表重载表（跨 arity，含默认/命名形参）。
        let mut function_overloads_named:
            HashMap<String, Vec<(Vec<crate::ast::Param>, Type, u32)>> = HashMap::new();
        for (i, func) in all_funcs.iter().enumerate() {
            if func.name.starts_with("__") && func.name.ends_with("_init") {
                continue;
            }
            let ret = func
                .return_type
                .clone()
                .or_else(|| func_return_types.get(&func.name).cloned())
                .unwrap_or(Type::Unit);
            let key = format!("{}${}", func.name, func.params.len());
            function_overloads.entry(key).or_default().push((
                func.params.iter().map(|p| p.ty.clone()).collect(),
                ret.clone(),
                import_offset + i as u32,
            ));
            function_overloads_named
                .entry(func.name.clone())
                .or_default()
                .push((func.params.clone(), ret, import_offset + i as u32));
        }
        function_overloads.retain(|_, v| v.len() > 1);
        type_ctx.function_overloads = function_overloads;
        type_ctx.function_overloads_named = function_overloads_named;
    }

    // w56a：类名集合（区分 class/struct 值语义）、static 字段类型表（class → field
    // → type）、static 成员所在类映射（用于静态方法/静态初始化块中无前缀字段访问）。
    let class_names: std::collections::HashSet<String> = program.classes.iter()
        .map(|c| c.name.clone())
        .collect();
    let mut static_field_types: HashMap<String, HashMap<String, Type>> = HashMap::new();
    let mut static_method_class: HashMap<String, String> = HashMap::new();
    for c in &program.classes {
        let mut sf: HashMap<String, Type> = HashMap::new();
        for f in c.fields.iter().filter(|f| f.is_static) {
            sf.insert(f.name.clone(), f.ty.clone());
        }
        if !sf.is_empty() {
            static_field_types.insert(c.name.clone(), sf);
            // static 字段初始化函数也以该类的静态上下文降低。
            static_method_class.insert(format!("{}.__static_fields_init", c.name), c.name.clone());
        }
        for m in &c.methods {
            if m.is_static {
                static_method_class.insert(m.func.name.clone(), c.name.clone());
            }
        }
        // `static init() { ... }` 编译为 ClassName.__static_init，同样处于静态上下文。
        static_method_class.insert(format!("{}.__static_init", c.name), c.name.clone());
    }
    // w104a：struct 的 static 字段（`static let/var`）同样按模块级全局槽
    // `__static_<S>_<field>` 访问。此前 static_field_types 仅登记 class，struct
    // 的 `S.field` 读写无法解析到全局槽（读得 0、写丢失）。此处与 class 一致
    // 登记类型表，并使 `S.__static_fields_init` 以 S 的静态上下文降低。
    for s in &program.structs {
        let mut sf: HashMap<String, Type> = HashMap::new();
        for f in s.fields.iter().filter(|f| f.is_static) {
            sf.insert(f.name.clone(), f.ty.clone());
        }
        if !sf.is_empty() {
            static_field_types.insert(s.name.clone(), sf);
            static_method_class.insert(format!("{}.__static_fields_init", s.name), s.name.clone());
        }
        // w105c：struct 的 `static init() { ... }` 以 `S.__static_init` 形式存在，
        // 体内裸引用静态字段（`x = 9`）须按 S 的静态上下文解析到 `__static_S_x`
        // 全局槽。与 class 路径一致无条件登记（不存在该函数时映射无副作用）。
        static_method_class.insert(format!("{}.__static_init", s.name), s.name.clone());
        // w106a：struct 的常规 static 方法（如 `Store.put`）同样处于该 struct 的
        // 静态上下文——体内裸引用 static 字段须解析到 `__static_<S>_<f>` 全局槽。
        // 实例方法首参为 this/self，不登记（其裸字段走实例布局）；与 class 路径
        // 一致只登记 static 方法，避免把实例方法误当静态上下文。
        let prefix = format!("{}.", s.name);
        for f in &program.functions {
            if f.name.starts_with(&prefix)
                && !f
                    .params
                    .first()
                    .map_or(false, |p| p.name == "this" || p.name == "self")
            {
                static_method_class.insert(f.name.clone(), s.name.clone());
            }
        }
    }
    // w88b：extend 的 static 成员同样处于被扩展类型的静态上下文——扩展体内
    // 裸引用被扩展类型的 static 字段/属性（`extend Foo { static func setP(v) { p = v } }`）
    // 需按 Foo 解析。此前仅登记类自身方法，扩展开启的 static 方法落入无类上下文。
    for ext in &program.extends {
        for (i, m) in ext.methods.iter().enumerate() {
            if ext.static_method_indices.contains(&i) {
                static_method_class
                    .entry(m.name.clone())
                    .or_insert(ext.target_type.clone());
            }
        }
    }
    // w88b：接口的 static 成员（含 static prop 访问器）默认实现同样以静态上下文
    // 降低（裸引用自身 static 字段/属性）。
    for it in &program.interfaces {
        for m in &it.methods {
            if m.is_static && m.default_body.is_some() && m.type_params.is_empty() {
                static_method_class
                    .entry(format!("{}.{}", it.name, m.name))
                    .or_insert(it.name.clone());
            }
        }
        // w120b：接口静态泛型方法的单态实例（monomorph 合成的 `I.id$Int64`，无
        // this 形参）同样处于接口静态上下文——体内裸调用同接口的其它静态泛型
        // 方法（`twice<T>` 内 `id<T>`）需按 `I.id$…` 解析。
        let prefix = format!("{}.", it.name);
        for f in &program.functions {
            if f.name.starts_with(&prefix)
                && !f
                    .params
                    .first()
                    .map_or(false, |p| p.name == "this" || p.name == "self")
            {
                static_method_class.insert(f.name.clone(), it.name.clone());
            }
        }
    }
    // w119b：枚举 static 方法（lift 为顶层函数 "E.f"，无 this 形参）同样处于
    // 枚举的静态上下文——体内裸调用同枚举的其它 static 函数（`static func f()
    // { g() }`）需按 "E.g" 解析；此前未登记，裸调用落到未知方法占位（Nop，
    // 结果恒为默认值 0）。
    for en in &program.enums {
        let prefix = format!("{}.", en.name);
        for f in &program.functions {
            if f.name.starts_with(&prefix)
                && !f
                    .params
                    .first()
                    .map_or(false, |p| p.name == "this" || p.name == "self")
            {
                static_method_class.insert(f.name.clone(), en.name.clone());
            }
        }
    }

    // w88b：无返回标注的「局部函数」返回类型推断（补 sema 盲区——sema 主流程
    // 只遍历顶层函数/类方法）。合成函数首参 __env 跳过；捕获名按 caps 类型入
    // 作用域；类方法内的局部函数并入该类字段（实例/static），使 `s * 2` 这类
    // 末尾表达式可推断出 Int64，与调用点假设一致（否则调用点按 Int64、函数体
    // 按 Unit 生成 → call_indirect 签名失配 trap）。
    let mut localfn_ret_types: HashMap<String, Type> = HashMap::new();
    for f in localfn_funcs.iter().chain(lambda_localfns.iter()) {
        if f.return_type.is_some() {
            continue;
        }
        let mut known: HashMap<String, Type> = type_ctx.locals.clone();
        for p in &f.params {
            known.insert(p.name.clone(), p.ty.clone());
        }
        if let Some(caps) = localfn_caps.get(&f.name) {
            for (cn, ct) in caps {
                known.insert(cn.clone(), ct.clone());
            }
        }
        // w88b：函数体自身的局部变量（`return z` 的 z）也须入推断作用域，
        // 否则 `func local(){ var z=…; return z }` 推断不出返回类型。
        {
            let mut lctx = type_ctx.clone();
            for p in &f.params {
                lctx.add_local(p.name.clone(), p.ty.clone());
            }
            if let Some(caps) = localfn_caps.get(&f.name) {
                for (cn, ct) in caps {
                    lctx.add_local(cn.clone(), ct.clone());
                }
            }
            lctx.collect_locals_from_function(f);
            for (k, v) in &lctx.locals {
                known.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        if let Some((cls, _)) = localfn_classes.get(&f.name) {
            if let Some(fields) = class_field_info.get(cls) {
                for (fname, (_, fty)) in fields {
                    known.insert(fname.clone(), fty.clone());
                }
            }
            if let Some(sf) = static_field_types.get(cls) {
                for (fname, fty) in sf {
                    known.insert(fname.clone(), fty.clone());
                }
            }
        }
        if let Some(ret) = crate::sema::infer_return_from_body(&f.body, &known) {
            localfn_ret_types.insert(f.name.clone(), ret);
        } else if let Some(ret) =
            infer_return_with_call_sigs(&f.body, &known, &func_return_types)
        {
            // w91c：`return g()` 这类调用返回类型经函数返回类型表解析（sema
            // infer_expr 无签名知识 → 局部函数被判 Unit → 栈残留，非法 wasm）。
            let ret = type_ctx.expand_type_alias(&ret);
            localfn_ret_types.insert(f.name.clone(), ret);
        }
    }
    // w88b：把推断到的局部函数返回类型并入函数返回类型表（lower_function 与
    // 调用点共用），使无标注局部函数体内 `return v` / 末尾表达式按真实类型返回。
    for f in localfn_funcs.iter().chain(lambda_localfns.iter()) {
        if f.return_type.is_none() {
            if let Some(ret) = localfn_ret_types.get(&f.name) {
                func_return_types
                    .entry(f.name.clone())
                    .or_insert_with(|| ret.clone());
            }
        }
    }
    // w88b：局部函数「作为返回值」时的函数类型推断——`func foo() { func bar(){}; return bar }`
    // 的 foo 无标注，sema 无从得知 bar 的类型，foo 被判 Unit，调用点（`var f = foo();
    // f()`）无法间接调用。若 foo 的 return/末尾表达式恰为体内声明的局部函数名，
    // 则把 foo 的返回类型定为该局部函数的函数类型。
    {
        let mut localfn_type_of: HashMap<String, Type> = HashMap::new();
        for f in localfn_funcs.iter().chain(lambda_localfns.iter()) {
            let ret = f
                .return_type
                .clone()
                .or_else(|| localfn_ret_types.get(&f.name).cloned())
                .unwrap_or(Type::Unit);
            localfn_type_of.insert(
                f.name.clone(),
                Type::Function {
                    params: f.params.iter().skip(1).map(|p| p.ty.clone()).collect(),
                    ret: Box::new(Some(ret)),
                },
            );
        }
        let mut enclosing_names: Vec<String> = localfn_infos.keys().cloned().collect();
        enclosing_names.sort();
        for enclosing in enclosing_names {
            if func_return_types.contains_key(&enclosing) {
                continue;
            }
            let infos = match localfn_infos.get(&enclosing) {
                Some(i) => i,
                None => continue,
            };
            let body = match all_funcs.iter().find(|f| f.name == enclosing) {
                Some(f) => &f.body,
                None => continue,
            };
            // w147a：多实例表按名取 last-wins 视图（返回函数值语义维持旧行为）。
            let infos_single: HashMap<String, LocalFuncInfo> = infos
                .iter()
                .filter_map(|(k, v)| v.last().map(|i| (k.clone(), i.clone())))
                .collect();
            if let Some(lname) = find_returned_local_fn(body, &infos_single) {
                if let Some(fty) = localfn_type_of.get(&infos_single[&lname].synthetic_name) {
                    func_return_types.insert(enclosing.clone(), fty.clone());
                }
            }
        }
    }

    // 构建类继承关系图
    let class_extends_map: HashMap<String, String> = program.classes.iter()
        .filter_map(|c| c.extends.as_ref().map(|p| (c.name.clone(), p.clone())))
        .collect();

    // w65b：类名 → 构造函数 AST（params + body），供 `super(args)` 沿继承链递归
    // 展开祖先字段初始化（三级及以上构造链，a02 D3）。
    let class_init_info: HashMap<String, (Vec<Param>, Vec<crate::ast::Stmt>)> = program.classes.iter()
        .filter_map(|c| c.init.as_ref().map(|init| (c.name.clone(), (init.params.clone(), init.body.clone()))))
        .collect();

    // w56b：类层次运行期信息（type id = program.classes 下标；supers 含 extends/implements）
    let mut class_dispatch = ClassDispatchInfo::default();
    for (i, c) in program.classes.iter().enumerate() {
        class_dispatch.all_classes.push(c.name.clone());
        // w108a（方案 A）：type id 基址从 1 迁到 CLASS_TYPE_ID_BASE（=128），使 class id
        // 恒 >= 128、与带载荷枚举盒头判别值 `[0, 变体数) < 128` 天然不相交
        // （此前从 1 起会落进判别值区间，触发 w106b 歧义保护放弃枚举分支）。
        // 0 仍保留为「无 RTTI 头」哨兵。无头类实例（如仅作为普通数据、未实现任何
        // 接口且无子类）obj+0 读到 0 时不会与任何真实类 id 碰撞（接口模式 D2）。
        class_dispatch.type_ids.insert(c.name.clone(), crate::chir::lower_expr::class_type_id(i));
        // w72c：泛型模板类（type_params 非空）不可实例化，运行期不会出现其
        // 类型 id；记录之，供虚派发候选枚举跳过（D1）。
        if !c.type_params.is_empty() {
            class_dispatch.generic_templates.insert(c.name.clone());
        }
        // w72c：记录父类型泛型实参，供按 `Box<String>` 等静态类型实参过滤候选。
        class_dispatch
            .supertype_args
            .insert(c.name.clone(), c.supertype_args.clone());
        // w75b（项 4）：记录类级类型参数名（声明顺序），供方法模板签名代入。
        class_dispatch
            .class_type_params
            .insert(c.name.clone(), c.type_params.clone());
        let mut ss: Vec<String> = Vec::new();
        if let Some(p) = &c.extends {
            ss.push(p.clone());
        }
        for im in &c.implements {
            ss.push(im.clone());
        }
        class_dispatch.supers.insert(c.name.clone(), ss);
    }
    // w65b：`extend Foo <: I { ... }` 为目标类型实现的接口补入其 supers，
    // 使 is_subtype(Foo, I) 成立，接口类型上的方法调用能解析到 Foo 的实现
    // （e02 `nm.name()`，nm: Named，实现经 extend 提供）。
    // w163a：`extend T <: I1 & I2 & ...` 须补入**全部**接口（此前仅首个
    // `ext.interface`，后续接口默认方法经 `t.m2()` 解析不到 → 零值）；目标
    // 类型即使不是已登记类（内建标量/未被其它机制登记的结构体）也建立
    // supers 条目，否则 `extend Int64 <: I` 的默认方法完全无法解析（0）。
    for ext in &program.extends {
        let base = ext.target_type.trim().split('<').next().unwrap_or("").trim();
        if base.is_empty() {
            continue;
        }
        let mut all: Vec<&String> = Vec::new();
        if let Some(iface) = &ext.interface {
            all.push(iface);
        }
        all.extend(ext.interfaces.iter().filter(|i| {
            ext.interface.as_ref().map_or(true, |f| *i != f)
        }));
        let ss = class_dispatch.supers.entry(base.to_string()).or_default();
        for iface in all.iter() {
            if !ss.iter().any(|s| s == *iface) {
                ss.push((*iface).clone());
            }
        }
        // w163a：泛型目标的单态化实例（`extend<T> Box<T> <: I1 & I2` →
        // `Box$Int64`）同样实现这些接口。`struct_rtti_names` 说明 program 中
        // 保留了 `Base$Args` 实例；为每个实例补入同一接口集，否则
        // `Box<Int64>` 接收者的默认方法解析（resolve_class_method 从
        // `Box$Int64` 出发）查不到接口默认体 → 返回 0/空。
        let prefix = format!("{}$", base);
        let inst_names: Vec<String> = program
            .structs
            .iter()
            .map(|s| s.name.clone())
            .chain(program.classes.iter().map(|c| c.name.clone()))
            .filter(|n| n.starts_with(&prefix))
            .collect();
        for n in inst_names {
            let es = class_dispatch.supers.entry(n).or_default();
            for iface in all.iter() {
                if !es.iter().any(|s| s == *iface) {
                    es.push((*iface).clone());
                }
            }
        }
    }
    // w67a：接口继承链（I3 <: I2 <: I1）纳入类层次图。此前 supers 只记录类/结构
    // 体的 extends/implements，接口之间的 parents 关系缺失，导致
    // `is_subtype(实现类, 祖先接口)` 为假：接口默认方法经父接口类型引用时
    // 无法虚派发到最派生默认实现（静态解析到该接口自身默认体，D2）。
    // 以接口名为 key 插入其父接口，供 is_subtype/resolve_class_method 沿链上溯。
    for it in &program.interfaces {
        // w141c：登记接口名，供运算符重载降低区分「接口静态类型」（走虚派发）
        // 与具体类/结构体（静态解析到自身 op_*）。
        class_dispatch.iface_names.insert(it.name.clone());
        let e = class_dispatch.supers.entry(it.name.clone()).or_insert_with(Vec::new);
        // w75b（项 4）：接口类型参数名同样登记，供方法模板签名代入。
        class_dispatch
            .class_type_params
            .insert(it.name.clone(), it.type_params.clone());
        for p in &it.parents {
            if !e.iter().any(|s| s == p) {
                e.push(p.clone());
            }
        }
        // w138a：父接口泛型实参（`III<T> <: II<T>`），供迭代器元素类型沿接口
        // 继承链代换解析（supertype_args 只登记类）。
        let mut pe: Vec<(String, Vec<Type>)> = Vec::new();
        for (i, p) in it.parents.iter().enumerate() {
            let args = match it.parent_types.get(i) {
                Some(crate::ast::Type::Struct(_, a)) => a.clone(),
                _ => vec![],
            };
            pe.push((p.clone(), args));
        }
        class_dispatch.iface_parent_args.insert(it.name.clone(), pe);
    }
    // w139a：登记用户 Iterable 实现的 `iterator()` 产出物形态（见
    // `iter_producer_builtin`）。在类/接口层次图（supers/supertype_args）建好后进行。
    {
        let mut kinds: HashMap<String, bool> = HashMap::new();
        for c in &program.classes {
            if let Some(k) = classify_iter_producer(&class_dispatch, program, &c.name, 0) {
                kinds.insert(c.name.clone(), k == IterProducerKind::Builtin);
            }
        }
        class_dispatch.iter_producer_builtin = kinds;
    }
    // w67a：结构体实现的接口（`struct Wrap<T> <: Container<T>`）。解析器把结构体的
    // `<: I1 & I2` 记入 constraints（param = 结构体名，bounds = 接口名）。结构体实例
    // 无 RTTI 头，无法按运行期 type-id 派发；经接口类型引用调用时改用本表静态解析
    // 候选实现（D10）。仅登记「可实例化」的结构体（type_params 为空的模板/非泛型；
    // 单态化实例名如 `Wrap$Int64` 从其基模板 `Wrap` 的 constraints 继承接口）。
    {
        let mut struct_ifaces: HashMap<String, Vec<String>> = HashMap::new();
        for s in &program.structs {
            for c in &s.constraints {
                if c.param == s.name {
                    let v = struct_ifaces.entry(s.name.clone()).or_default();
                    for b in &c.bounds {
                        if !v.iter().any(|x| x == b) {
                            v.push(b.clone());
                        }
                    }
                }
            }
        }
        let mut struct_impls: Vec<(String, String)> = Vec::new();
        for s in &program.structs {
            if !s.type_params.is_empty() {
                continue; // 泛型模板本身不可实例化
            }
            let ifaces: Vec<String> = if let Some(v) = struct_ifaces.get(&s.name) {
                v.clone()
            } else if let Some(base) = s.name.split('$').next() {
                struct_ifaces.get(base).cloned().unwrap_or_default()
            } else {
                Vec::new()
            };
            for i in ifaces {
                struct_impls.push((s.name.clone(), i));
            }
        }
        // 确定性：按 (结构体名, 接口名) 排序，避免 HashMap 迭代序影响派发选择。
        struct_impls.sort();
        struct_impls.dedup();
        // w202a：把结构体实现的接口并入其 supers，与枚举（w89a）/ 类一致，
        // 使结构体方法体内无前缀引用继承自接口的实例默认方法（`S.check { f1() }`
        // 中 f1 定义于所实现接口）可经 `resolve_class_method` 沿 supers 解析；
        // 此前结构体接口只在 struct_impls 中，`resolve_class_method(S, …)` 从
        // 空 supers 出发查不到接口默认体 → 裸调用降为零值。
        // （GC 树注：阶段 16a 的接口 GC 原型此前只在 proto_iface 下做同样的并入，
        // 现由这段通用逻辑覆盖，原型模式的行为不变。）
        for (s, iface) in &struct_impls {
            let ss = class_dispatch.supers.entry(s.clone()).or_insert_with(Vec::new);
            if !ss.iter().any(|x| x == iface) {
                ss.push(iface.clone());
            }
        }
        class_dispatch.struct_impls = struct_impls;
        // w74d：为直接实现接口的结构体分配独立 type-id 命名空间（10001 起，
        // 与 1 起的 class type-id 不冲突）。编号顺序与 codegen 端一致，均取
        // struct_rtti_names 的确定性排序。
        for (i, n) in struct_rtti_names.iter().enumerate() {
            class_dispatch.struct_type_ids.insert(n.clone(), 10001 + i as u32);
        }
        // w74d：结构体 → 实现接口的泛型实参，供虚派发按静态类型实参过滤候选
        // （`Container<Int64>` 只应命中 `Wrap$Int64` 一类实现）。
        for s in &program.structs {
            let mut v: Vec<(String, Vec<Type>)> = Vec::new();
            for c in &s.constraints {
                if c.param == s.name {
                    for (bi, b) in c.bounds.iter().enumerate() {
                        v.push((b.clone(), c.bound_args.get(bi).cloned().unwrap_or_default()));
                    }
                }
            }
            if !v.is_empty() {
                class_dispatch.struct_supertype_args.insert(s.name.clone(), v);
            }
        }
    }

    // w89a（D4）：枚举实现的接口（`enum E <: N`）。解析器把枚举父接口记入
    // constraints（param = 枚举名，bounds = 接口名）。枚举值无 RTTI 头，无法按
    // 运行期 type-id 派发；登记接口实现关系供接口类型上的方法调用以「唯一实现者
    // 静态回退」解析。同时把接口并入枚举的 supers，使接口默认方法体内的无前缀
    // 调用（`greet()` 内 `name()`）判定 `cls_is_interface` 并生成派发。
    {
        let mut enum_ifaces: HashMap<String, Vec<String>> = HashMap::new();
        // w109a：枚举名 → 直接实现接口的（接口名, 泛型实参），供接口静态类型带
        // 泛型实参时过滤枚举实现者候选（避免同一泛型枚举不同实例化混入）。
        let mut enum_iface_args: HashMap<String, Vec<(String, Vec<Type>)>> = HashMap::new();
        for en in &program.enums {
            for c in &en.constraints {
                if c.param == en.name {
                    let v = enum_ifaces.entry(en.name.clone()).or_default();
                    for b in &c.bounds {
                        if !v.iter().any(|x| x == b) {
                            v.push(b.clone());
                        }
                    }
                    let va = enum_iface_args.entry(en.name.clone()).or_default();
                    for (bi, b) in c.bounds.iter().enumerate() {
                        va.push((b.clone(), c.bound_args.get(bi).cloned().unwrap_or_default()));
                    }
                }
            }
        }
        let mut enum_impls: Vec<(String, String)> = Vec::new();
        // 仅登记用户声明的接口（prelude 接口如 ToString/Equatable/Hashable 由内建
        // 类型实现，按唯一枚举实现者回退会误派发 String/Int 等内建值）。
        let user_ifaces: std::collections::HashSet<&str> =
            program.interfaces.iter().map(|i| i.name.as_str()).collect();
        for en in &program.enums {
            // w91b(NF2)：泛型枚举模板的实例未必被单态化（如仅经接口类型变量承接
            // `let a: Describe = Box<Int64>.Empty`，构造点的类型实参未驱动特化），
            // 但模板方法体（类型无关分支）可按枚举值调用。登记模板本身使接口类型
            // 上的方法调用能静态回退到模板实现（此前 continue 直接跳过，describe()
            // 解析不到实现 → 输出空串）。单态化实例（constraints 已重建）同样登记。
            // 若已存在特化实例（`Box$Int64` 之类），跳过模板，避免候选不唯一。
            if !en.type_params.is_empty() {
                let prefix = format!("{}$", en.name);
                if program.enums.iter().any(|o| o.name.starts_with(&prefix)) {
                    continue;
                }
            }
            if let Some(v) = enum_ifaces.get(&en.name) {
                for i in v {
                    if user_ifaces.contains(i.as_str()) {
                        enum_impls.push((en.name.clone(), i.clone()));
                    }
                }
            }
        }
        // 确定性：排序去重，避免 HashMap 迭代序影响候选选择。
        enum_impls.sort();
        enum_impls.dedup();
        for (en, iface) in &enum_impls {
            let ss = class_dispatch.supers.entry(en.clone()).or_insert_with(Vec::new);
            if !ss.iter().any(|s| s == iface) {
                ss.push(iface.clone());
            }
        }
        class_dispatch.enum_impls = enum_impls;
        class_dispatch.enum_supertype_args = enum_iface_args;
    }

    // 预计算每个函数中的 lambda 数量，以便正确分配全局 lambda 索引
    let mut lambda_counts: Vec<u32> = Vec::new();
    for func in &all_funcs {
        let mut cnt = 0u32;
        let mut dummy = Vec::new();
        let mut dummy_caps = Vec::new();
        for stmt in &func.body {
            collect_lambdas_from_stmt(stmt, func.return_type.as_ref(), &mut cnt, &mut dummy, &mut dummy_caps, &type_ctx);
        }
        lambda_counts.push(cnt);
    }

    // 转换所有函数（包含类方法）
    // w69b（D16）：类静态属性 getter 集合（`Cls.__get_<prop>`）——其 `this`
    // 形参在 --gc 下放宽为可空 ref（调用方传 ref.null 占位）。
    // w211a：静态属性 setter（`Cls.__set_<prop>`）同样由 parser 无条件附加
    // `this`（静态调用无真实接收者），一并放宽，否则 GC 下非空 ref 形参收到
    // 调用点的 i32 占位 → "expected (ref $type), found i32"。
    let static_prop_getters: HashSet<String> = program.classes.iter()
        .flat_map(|c| c.methods.iter())
        .filter(|m| m.is_static
            && (m.func.name.contains(".__get_") || m.func.name.contains(".__set_")))
        .map(|m| m.func.name.clone())
        .collect();
    let mut chir_functions = Vec::new();
    let mut global_lambda_offset = 0u32;
    // w202a：函数索引 → 声明包（仅前段 program.functions；合成函数视为未追踪，
    // 恒可见，避免改变既有类方法/默认方法派发）。
    let fn_pkg_by_idx: HashMap<u32, Option<String>> = {
        let mut m: HashMap<u32, Option<String>> = HashMap::new();
        for i in 0..program.functions.len() {
            let pkg = program
                .attr_meta
                .fn_packages
                .get(i)
                .cloned()
                .flatten();
            m.insert(import_offset + i as u32, pkg);
        }
        m
    };
    let pkg_imports: &HashMap<String, Vec<String>> = &program.attr_meta.pkg_imports;
    for (fi, func) in all_funcs.iter().enumerate() {
        // w69a（D5）：λ 合成函数继承外层方法的类上下文（裸字段/方法经 this 解析）。
        let current_class_name = method_class_map
            .get(&func.name)
            .or_else(|| lambda_class_map.get(&func.name))
            .or_else(|| {
                // w88b：类方法/构造函数内合成的局部函数继承实例类上下文
                //（static 方法内的局部函数不设，仅走静态作用域）。
                localfn_classes.get(&func.name).and_then(|(c, st)| {
                    if *st { None } else { Some(c) }
                })
            })
            .map(|s| s.as_str());
        let lambda_base = global_lambda_offset;
        global_lambda_offset += lambda_counts[fi];
        // w91a(g08)：λ / 嵌套局部函数继承外层已声明的局部函数表（内层优先）。
        let func_localfns = visible_local_funcs_multi(&func.name, &localfn_infos, &synthetic_owner);
        // w124a：逐函数按声明属性选择溢出策略；λ / 局部函数沿合成链继承外层声明。
        let func_overflow_mode =
            function_overflow_mode_with_owner(&program.attr_meta, &func.name, &synthetic_owner);
        match lower_function(
            func,
            &type_ctx,
            gc_types,
            &func_indices,
            &func_params,
            &struct_field_offsets,
            &class_field_offsets,
            &class_field_info,
            &class_extends_map,
            &class_init_info,
            &func_return_types,
            &func_ret_by_idx,
            &all_enums,
            current_class_name,
            &static_field_types,
            &class_names,
            static_method_class
                .get(&func.name)
                .map(|s| s.as_str())
                .or_else(|| {
                    // w107c：静态方法/静态初始化块内合成的 λ 继承静态类上下文
                    //（裸 static 字段/属性直连全局槽，裸静态方法调用按类前缀）。
                    lambda_static_map.get(&func.name).map(|s| s.as_str())
                })
                .or_else(|| {
                    // w88b：static 方法内合成的局部函数继承静态类上下文
                    //（裸引用 static 字段/属性按该类解析）。
                    localfn_classes.get(&func.name).and_then(|(c, st)| {
                        if *st { Some(c.as_str()) } else { None }
                    })
                }),
            lambda_base,
            lambda_caps_map.get(&func.name).map(|v| v.as_slice()).unwrap_or(&[]),
            localfn_refcaps.get(&func.name).unwrap_or(&empty_set),
            localfn_boxed.get(&func.name).unwrap_or(&empty_set),
            &func_localfns,
            &localfn_cap_infos,
            &localfn_by_decl,
            &class_dispatch,
            &static_prop_getters,
            // w123a：逐函数按声明属性选择溢出策略。
            func_overflow_mode,
            // w202a：扁平合并后的包身份（裸调用重载可见性过滤）。
            &fn_pkg_by_idx,
            pkg_imports,
            program
                .attr_meta
                .fn_packages
                .get(fi)
                .cloned()
                .flatten()
                .or_else(|| init_global_pkg.get(&func.name).cloned().flatten()),
        ) {
            Ok(chir_func) => {
                chir_functions.push(chir_func);
            }
            Err(e) => {
                // w88b：checked 模式下 lowering 失败必须如实上报，不能静默降为空
                // 函数体（那会掩盖真正的 lowering 缺口，让非法生成的 wasm 通过）。
                // unchecked 模式保留空占位以维持索引对齐（仅供容忍性场景）。
                // G8b：--gc 下始终上抛（w53a 的空函数占位会让"暂不支持 --gc"的
                // bail 变成静默的错误数据），与 checked 上报统一。
                if crate::checked_mode() || gc_types.enabled {
                    return Err(format!(
                        "lower_function({}) 失败: {}",
                        func.name, e
                    ));
                }
                // 生成空函数占位，避免索引错位
                let empty_body = crate::chir::CHIRBlock { stmts: vec![], result: None };
                let return_ty = func
                    .return_type
                    .clone()
                    .or_else(|| func_return_types.get(&func.name).cloned())
                    .unwrap_or(Type::Unit);
                let return_wasm_ty = match &return_ty {
                    Type::Unit | Type::Nothing => wasm_encoder::ValType::I32,
                    t => gc_types.gc_wasm_ty(t),
                };
                let params: Vec<CHIRParam> = func.params.iter().enumerate().map(|(i, p)| {
                    let wt = gc_types.gc_wasm_ty(&p.ty);
                    CHIRParam { name: p.name.clone(), ty: p.ty.clone(), wasm_ty: wt, local_idx: i as u32 }
                }).collect();
                chir_functions.push(CHIRFunction {
                    name: func.name.clone(), params, return_ty, return_wasm_ty,
                    locals: vec![], body: empty_body,
                    local_wasm_types: std::collections::HashMap::new(),
                    overflow_mode: func_overflow_mode,
                });
            }
        }
    }

    // 复制结构体、类、枚举定义
    let structs = program.structs.clone();
    let classes = program.classes.clone();
    let enums = program.enums.clone();

    // w166a：跨包同名顶层绑定（多文件扁平合并后 program.constants 会同时含
    // `p.i8` 与 `q.i8` 这类仅包不同的同名项）。codegen 以 `__global_<name>`
    // 作为模块级槽键，同名项若各自登记会相互覆盖并造成索引空洞 → wasm
    // 「unknown global」。与 3.2.4 遮蔽语义及主包优先原则一致，同名只保留
    // 首个源文件（命令行首个即测试本体/主包）的声明：其余同名初始化不再
    // 重复求值写槽，引用统一落到该槽。
    let mut seen_global_names = std::collections::HashSet::new();
    let globals: Vec<crate::chir::CHIRGlobal> = program.constants.iter()
        .filter(|cd| seen_global_names.insert(cd.name.clone()))
        .map(|cd| {
            // 类型以 type_ctx 为准（无注解时已按初始化表达式推断）。
            let gty = type_ctx.globals.get(&cd.name).cloned().unwrap_or_else(|| cd.ty.clone());
            // fix#4：全局槽的 wasm 类型随 GC 映射（String 等托管类型为 ref；
            // 此前 to_wasm 把 GC String 全局声明为 i32，读写与 ref 助手失配）。
            let wt = match &gty {
                Type::Unit | Type::Nothing => wasm_encoder::ValType::I32,
                t => gc_types.gc_wasm_ty(t),
            };
            crate::chir::CHIRGlobal {
                name: cd.name.clone(),
                ty: gty.clone(),
                wasm_ty: wt,
                init: crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Nop, gty, wt),
            }
        })
        .collect();

    Ok(CHIRProgram {
        functions: chir_functions,
        structs,
        classes,
        enums,
        globals,
        gc: gc_types.enabled,
        gc_types: gc_types.clone(),
        class_ids: class_dispatch.type_ids.iter()
            .map(|(k, v)| (k.clone(), *v as u32))
            .collect(),
    })
}

/// w58b：收集一个函数体中被声明为 `var` 或被赋值的变量名（可变集），以及全部
/// 局部声明名（`let`/`var`）。用于判定局部函数捕获是否需要「按引用」（可变 →
/// 堆 cell），从而让直接调用中的修改回写外层。不下降进局部函数体（其变量属于
/// 合成函数自己的作用域）。
fn collect_mut_declared_names(stmts: &[crate::ast::Stmt]) -> (HashSet<String>, HashSet<String>) {
    use crate::ast::Stmt;
    fn walk(
        stmts: &[Stmt],
        muts: &mut HashSet<String>,
        decls: &mut HashSet<String>,
    ) {
        // w117b：进入表达式内嵌块（`let r = match { case _ => var off = …; func… }`、
        // if/try 的初始化式等），块内 var/赋值同属本函数作用域。
        fn walk_expr_blocks(
            e: &crate::ast::Expr,
            muts: &mut HashSet<String>,
            decls: &mut HashSet<String>,
        ) {
            let mut blocks: Vec<&[Stmt]> = Vec::new();
            for_each_stmt_block_in_expr(e, &mut |b| blocks.push(b));
            for b in blocks {
                walk(b, muts, decls);
            }
        }
        for stmt in stmts {
            match stmt {
                Stmt::Let { pattern, value, .. } => {
                    let mut v = Vec::new();
                    collect_pattern_bound_names(pattern, &mut v);
                    decls.extend(v);
                    walk_expr_blocks(value, muts, decls);
                }
                Stmt::Var { pattern, value, .. } => {
                    let mut v = Vec::new();
                    collect_pattern_bound_names(pattern, &mut v);
                    for n in &v {
                        muts.insert(n.clone());
                    }
                    decls.extend(v);
                    walk_expr_blocks(value, muts, decls);
                }
                Stmt::Const { value, .. } => walk_expr_blocks(value, muts, decls),
                Stmt::Assign { target, value } => {
                    if let crate::ast::AssignTarget::Var(n) = target {
                        muts.insert(n.clone());
                    }
                    walk_expr_blocks(value, muts, decls);
                }
                _ => {
                    // w117b：表达式内嵌块（if/if-let/match/try/普通块）中的 var
                    // 声明与赋值同属本函数作用域。此前未下降，`if` 块内的 var 不被
                    // 判为可变 → 局部函数按值捕获，修改不回写外层。
                    let mut blocks: Vec<&[Stmt]> = Vec::new();
                    for_each_nested_stmt_block(stmt, &mut |b| blocks.push(b));
                    for b in blocks {
                        walk(b, muts, decls);
                    }
                }
            }
        }
    }
    let mut muts = HashSet::new();
    let mut decls = HashSet::new();
    walk(stmts, &mut muts, &mut decls);
    (muts, decls)
}

/// w91c：局部函数返回类型推断的补充——`crate::sema::infer_return_from_body` 的
/// `infer_expr` 对 `Call{name}` 无签名知识（返回 None），使 `func f() { return g() }`
/// 被判 Unit：函数签名无返回值，而体内 `return g()` 压入 i64/i32 后直接返回 →
/// 非法 wasm（「values remaining on stack at end of block」，a46）。此处用已构建的
/// 函数返回类型表解析 return 表达式中的直接调用（同名或 `name$arity`）。
fn infer_return_with_call_sigs(
    body: &[crate::ast::Stmt],
    known: &HashMap<String, Type>,
    sigs: &HashMap<String, Type>,
) -> Option<Type> {
    let mut rets: Vec<Type> = Vec::new();
    collect_ret_types_with_sigs(body, known, sigs, &mut rets);
    if rets.is_empty() {
        return None;
    }
    let first = rets[0].clone();
    if rets.iter().all(|t| *t == first) {
        Some(first)
    } else {
        None
    }
}

fn collect_ret_types_with_sigs(
    stmts: &[crate::ast::Stmt],
    known: &HashMap<String, Type>,
    sigs: &HashMap<String, Type>,
    out: &mut Vec<Type>,
) {
    for stmt in stmts {
        match stmt {
            crate::ast::Stmt::Return(Some(e)) => {
                if let Some(t) = resolve_ret_ty_with_sigs(e, known, sigs) {
                    out.push(t);
                }
            }
            crate::ast::Stmt::Return(None) => {}
            crate::ast::Stmt::Expr(e) => expr_ret_types_with_sigs(e, known, sigs, out),
            crate::ast::Stmt::While { body, .. }
            | crate::ast::Stmt::WhileLet { body, .. }
            | crate::ast::Stmt::DoWhile { body, .. }
            | crate::ast::Stmt::For { body, .. }
            | crate::ast::Stmt::Loop { body } => {
                collect_ret_types_with_sigs(body, known, sigs, out)
            }
            _ => {}
        }
    }
}

fn expr_ret_types_with_sigs(
    expr: &crate::ast::Expr,
    known: &HashMap<String, Type>,
    sigs: &HashMap<String, Type>,
    out: &mut Vec<Type>,
) {
    use crate::ast::Expr as E;
    match expr {
        E::If { then_branch, else_branch, .. } => {
            expr_ret_types_with_sigs(then_branch.as_ref(), known, sigs, out);
            if let Some(eb) = else_branch {
                expr_ret_types_with_sigs(eb.as_ref(), known, sigs, out);
            }
        }
        E::IfLet { then_branch, else_branch, .. } => {
            expr_ret_types_with_sigs(then_branch.as_ref(), known, sigs, out);
            if let Some(eb) = else_branch {
                expr_ret_types_with_sigs(eb.as_ref(), known, sigs, out);
            }
        }
        E::Block(stmts, trailing) => {
            collect_ret_types_with_sigs(stmts, known, sigs, out);
            if let Some(tr) = trailing {
                expr_ret_types_with_sigs(tr.as_ref(), known, sigs, out);
            }
        }
        E::Match { arms, .. } => {
            for arm in arms {
                expr_ret_types_with_sigs(&arm.body, known, sigs, out);
            }
        }
        E::Try(inner) => expr_ret_types_with_sigs(inner.as_ref(), known, sigs, out),
        // 嵌套 lambda 的 return 不属于外层函数。
        E::Lambda { .. } => {}
        _ => {}
    }
}

fn resolve_ret_ty_with_sigs(
    expr: &crate::ast::Expr,
    known: &HashMap<String, Type>,
    sigs: &HashMap<String, Type>,
) -> Option<Type> {
    if let Some(t) = crate::sema::infer_expr(expr, known) {
        return Some(t);
    }
    if let crate::ast::Expr::Call { name, args, .. } = expr {
        if let Some(t) = sigs.get(name.as_str()) {
            return Some(t.clone());
        }
        return sigs.get(&format!("{}${}", name, args.len())).cloned();
    }
    None
}

/// w107c：返回函数所属的**静态**上下文类（静态方法 / 静态初始化块），无则 None。
/// 镜像 `static_method_class` 的登记口径（class static 方法、struct 无 this 的
/// `S.f`、static `__static_init`/`__static_fields_init`、extend/interface 静态
/// 成员），供 λ 预扫描把静态上下文传给嵌套 λ（降低端的权威映射仍由
/// `static_method_class` 提供，本函数只用于 λ 合成函数的上下文继承）。
fn static_owner_for_function(program: &Program, func: &Function) -> Option<String> {
    // class static 方法 / interface 静态默认方法 / extend 静态方法：复用既有的
    // (类名, 是否 static) 判定。
    if let Some((cls, true)) = owning_class_context(program, func) {
        return Some(cls);
    }
    let fname = func.name.as_str();
    // static 初始化块的合成名 `<Cls>.__static_fields_init` / `<Cls>.__static_init`
    // （owning_class_context 不覆盖这两类）。
    if let Some(dot) = fname.find('.') {
        let (prefix, member) = (&fname[..dot], &fname[dot + 1..]);
        if member == "__static_fields_init" || member == "__static_init" {
            if program.classes.iter().any(|c| c.name == prefix)
                || program.structs.iter().any(|s| s.name == prefix)
            {
                return Some(prefix.to_string());
            }
        }
    }
    None
}

/// w88b：返回函数声明点所处的类上下文 `(类名, 是否 static 方法)`。
/// 用于把类方法内局部函数合成为闭包时继承 `this` / 静态作用域（镜像 λ 的
/// `class_of_func`）。顶层函数返回 None。
fn owning_class_context(program: &Program, func: &Function) -> Option<(String, bool)> {
    let fname = func.name.as_str();
    for c in &program.classes {
        for m in &c.methods {
            if m.func.name == fname {
                return Some((c.name.clone(), m.is_static));
            }
        }
        if fname == format!("__{}_init", c.name) {
            return Some((c.name.clone(), false));
        }
    }
    // w102a：结构体合成构造 `__<S>_init` 为实例上下文（局部函数须捕获 this、
    // 解析裸字段）。
    for s in &program.structs {
        if fname == format!("__{}_init", s.name) {
            return Some((s.name.clone(), false));
        }
    }
    // w106d：struct 普通 static func（`S.f`，无 this 接收者）为 (S, static) 上下文，
    // 使体内合成的局部函数继承静态作用域（裸引用 static 字段/属性按 S 解析）。
    if !func
        .params
        .first()
        .map(|p| p.name == "this" || p.name == "self")
        .unwrap_or(false)
    {
        if let Some(dot) = fname.find('.') {
            let prefix = &fname[..dot];
            if program.structs.iter().any(|s| s.name == prefix) {
                return Some((prefix.to_string(), true));
            }
        }
    }
    // w119b：枚举 static 方法（lift 为 `E.f`，无 this 形参）为 (E, static) 上下文，
    // 使体内合成的局部函数/λ 继承静态作用域（裸调用同枚举 static 函数按 E 前缀解析）。
    if !func
        .params
        .first()
        .map(|p| p.name == "this" || p.name == "self")
        .unwrap_or(false)
    {
        if let Some(dot) = fname.find('.') {
            let prefix = &fname[..dot];
            if program.enums.iter().any(|e| e.name == prefix) {
                return Some((prefix.to_string(), true));
            }
        }
    }
    for it in &program.interfaces {
        for m in &it.methods {
            if m.default_body.is_some() && format!("{}.{}", it.name, m.name) == fname {
                return Some((it.name.clone(), m.is_static));
            }
        }
    }
    for ext in &program.extends {
        for (i, m) in ext.methods.iter().enumerate() {
            if m.name == fname {
                let is_static = ext.static_method_indices.contains(&i);
                return Some((ext.target_type.clone(), is_static));
            }
        }
    }
    // struct（及单态化实例化 `S$T.m`）/类方法的合成名：仅当首参为 this 时按实例
    // 上下文处理（static 成员已在类/扩展表中登记）。
    let has_this = func.params.first().map(|p| p.name == "this").unwrap_or(false);
    if has_this {
        if let Some(dot) = fname.find('.') {
            let prefix = &fname[..dot];
            if program.structs.iter().any(|s| s.name == prefix)
                || program.interfaces.iter().any(|i| i.name == prefix)
                || program.extends.iter().any(|e| e.target_type == prefix)
                // w91c：三态构造模型的 `C.__ctor_full`/`C.__ctor_tail` 也按类上下文
                // 处理（其中的局部函数须能捕获 this、解析裸字段）。
                || program.classes.iter().any(|c| c.name == prefix)
            {
                return Some((prefix.to_string(), false));
            }
        }
    }
    None
}

/// w117b：枚举语句中所有「嵌套语句块」的数量级来源——循环体、unsafe 块，以及
/// 表达式内嵌的块（`{ ... }`）、if/if-let 分支、match 臂、try/catch/finally。
/// 局部函数与可变变量收集据此跨越表达式内嵌块（此前 `func f` 写在 `if`/`match`
/// 块内时从未被提升，调用点解析为空 → 静默输出 Unit）。
pub(crate) fn for_each_nested_stmt_block<'a>(
    stmt: &'a crate::ast::Stmt,
    f: &mut dyn FnMut(&'a [crate::ast::Stmt]),
) {
    use crate::ast::Stmt;
    match stmt {
        Stmt::Let { value, .. }
        | Stmt::Var { value, .. }
        | Stmt::Const { value, .. }
        | Stmt::Expr(value)
        | Stmt::Return(Some(value)) => for_each_stmt_block_in_expr(value, f),
        Stmt::Assign { value, .. } => for_each_stmt_block_in_expr(value, f),
        Stmt::While { cond, body } => {
            f(body);
            for_each_stmt_block_in_expr(cond, f);
        }
        Stmt::WhileLet { expr, body, .. } => {
            f(body);
            for_each_stmt_block_in_expr(expr, f);
        }
        Stmt::DoWhile { body, cond } => {
            f(body);
            for_each_stmt_block_in_expr(cond, f);
        }
        Stmt::For { iterable, body, .. } => {
            f(body);
            for_each_stmt_block_in_expr(iterable, f);
        }
        Stmt::Loop { body } | Stmt::UnsafeBlock { body } => f(body),
        Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
            for_each_stmt_block_in_expr(left, f);
            for_each_stmt_block_in_expr(right, f);
        }
        // LocalFunc 的体由 collect_local_funcs_closure 以新 enclosing 单独递归。
        _ => {}
    }
}

/// w117b：表达式中所有内嵌语句块的遍历（与 [`for_each_nested_stmt_block`] 配套）。
pub(crate) fn for_each_stmt_block_in_expr<'a>(
    expr: &'a crate::ast::Expr,
    f: &mut dyn FnMut(&'a [crate::ast::Stmt]),
) {
    use crate::ast::Expr;
    match expr {
        Expr::Block(stmts, tail) => {
            f(stmts.as_slice());
            if let Some(t) = tail {
                for_each_stmt_block_in_expr(t, f);
            }
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            for_each_stmt_block_in_expr(cond, f);
            for_each_stmt_block_in_expr(then_branch, f);
            if let Some(e) = else_branch {
                for_each_stmt_block_in_expr(e, f);
            }
        }
        Expr::IfLet {
            expr,
            then_branch,
            else_branch,
            ..
        } => {
            for_each_stmt_block_in_expr(expr, f);
            for_each_stmt_block_in_expr(then_branch, f);
            if let Some(e) = else_branch {
                for_each_stmt_block_in_expr(e, f);
            }
        }
        Expr::Match { expr, arms } => {
            for_each_stmt_block_in_expr(expr, f);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    for_each_stmt_block_in_expr(g, f);
                }
                for_each_stmt_block_in_expr(&arm.body, f);
            }
        }
        Expr::TryBlock {
            resources,
            body,
            catch_body,
            finally_body,
            ..
        } => {
            for (_, e) in resources {
                for_each_stmt_block_in_expr(e, f);
            }
            f(body.as_slice());
            f(catch_body.as_slice());
            if let Some(fin) = finally_body {
                f(fin.as_slice());
            }
        }
        // λ 体是独立合成函数：其体内的局部函数由 λ 合成函数自身的收集阶段处理。
        Expr::Lambda { .. } => {}
        Expr::Inout(e)
        | Expr::Unary { expr: e, .. }
        | Expr::Cast { expr: e, .. }
        | Expr::Some(e)
        | Expr::Ok(e)
        | Expr::Err(e)
        | Expr::Throw(e)
        | Expr::Try(e)
        | Expr::IsType { expr: e, .. }
        | Expr::PostfixIncr(e)
        | Expr::PostfixDecr(e)
        | Expr::PrefixIncr(e)
        | Expr::PrefixDecr(e)
        | Expr::Field { object: e, .. }
        | Expr::TupleIndex { object: e, .. }
        | Expr::OptionalChain { object: e, .. } => for_each_stmt_block_in_expr(e, f),
        Expr::Binary { left, right, .. } => {
            for_each_stmt_block_in_expr(left, f);
            for_each_stmt_block_in_expr(right, f);
        }
        Expr::Invoke {
            callee,
            args,
            named_args,
        } => {
            for_each_stmt_block_in_expr(callee, f);
            for a in args {
                for_each_stmt_block_in_expr(a, f);
            }
            for (_, a) in named_args {
                for_each_stmt_block_in_expr(a, f);
            }
        }
        Expr::Call {
            args, named_args, ..
        }
        | Expr::ConstructorCall {
            args, named_args, ..
        } => {
            for a in args {
                for_each_stmt_block_in_expr(a, f);
            }
            for (_, a) in named_args {
                for_each_stmt_block_in_expr(a, f);
            }
        }
        Expr::MethodCall {
            object,
            args,
            named_args,
            ..
        } => {
            for_each_stmt_block_in_expr(object, f);
            for a in args {
                for_each_stmt_block_in_expr(a, f);
            }
            for (_, a) in named_args {
                for_each_stmt_block_in_expr(a, f);
            }
        }
        Expr::TrailingClosure {
            callee,
            args,
            closure,
        } => {
            for_each_stmt_block_in_expr(callee, f);
            for a in args {
                for_each_stmt_block_in_expr(a, f);
            }
            for_each_stmt_block_in_expr(closure, f);
        }
        Expr::Tuple(es) | Expr::Array(es) => {
            for e in es {
                for_each_stmt_block_in_expr(e, f);
            }
        }
        Expr::Index { array, index } => {
            for_each_stmt_block_in_expr(array, f);
            for_each_stmt_block_in_expr(index, f);
        }
        Expr::StructInit { fields, .. } => {
            for (_, e) in fields {
                for_each_stmt_block_in_expr(e, f);
            }
        }
        Expr::Range {
            start,
            end,
            step,
            ..
        } => {
            for_each_stmt_block_in_expr(start, f);
            for_each_stmt_block_in_expr(end, f);
            if let Some(s) = step {
                for_each_stmt_block_in_expr(s, f);
            }
        }
        Expr::VariantConst { arg: Some(a), .. } => for_each_stmt_block_in_expr(a, f),
        Expr::NullCoalesce { option, default } => {
            for_each_stmt_block_in_expr(option, f);
            for_each_stmt_block_in_expr(default, f);
        }
        Expr::SliceExpr { array, start, end } => {
            for_each_stmt_block_in_expr(array, f);
            for_each_stmt_block_in_expr(start, f);
            for_each_stmt_block_in_expr(end, f);
        }
        Expr::MapLiteral { entries } => {
            for (k, v) in entries {
                for_each_stmt_block_in_expr(k, f);
                for_each_stmt_block_in_expr(v, f);
            }
        }
        Expr::Interpolate(parts) => {
            for p in parts {
                if let crate::ast::InterpolatePart::Expr(x) = p {
                    for_each_stmt_block_in_expr(x, f);
                }
            }
        }
        _ => {}
    }
}

/// w58b：把函数体内的每处 `Stmt::LocalFunc` 合成为一个闭包 ABI 顶级函数，
/// 并记录声明点构造闭包所需的捕获信息（按名索引到所属函数）。
#[allow(clippy::too_many_arguments)]
fn collect_local_funcs_closure(
    stmts: &[crate::ast::Stmt],
    enclosing: &str,
    ctx: &TypeInferenceContext,
    mut_names: &HashSet<String>,
    out_funcs: &mut Vec<Function>,
    out_caps: &mut HashMap<String, Vec<(String, Type)>>,
    out_refcaps: &mut HashMap<String, HashSet<String>>,
    out_infos: &mut HashMap<String, HashMap<String, Vec<LocalFuncInfo>>>,
    // w147a：合成函数名 → 捕获局部函数信息（捕获槽名、原函数名、声明信息）。
    out_cap_infos: &mut HashMap<String, Vec<(String, String, LocalFuncInfo)>>,
    // w118b：声明节点地址 → 自身合成信息（重名声明按节点区分）。
    out_by_decl: &mut HashMap<usize, LocalFuncInfo>,
    out_boxed: &mut HashMap<String, HashSet<String>>,
    // w88b：局部函数声明点所处的类上下文 (类名, 是否 static 方法内)。
    // 实例方法内的局部函数按 λ 的规则捕获 `this` 并把合成函数降为实例上下文，
    // 使体内裸字段/静态成员访问（`s = 3`、`t = 4`）得以解析。
    class_ctx: Option<(&str, bool)>,
    out_classes: &mut HashMap<String, (String, bool)>,
    // w91a(g08)：合成名 → 声明点外层函数名（局部函数 / λ 合成链），用于把外层
    // 已声明的局部函数表沿合成链传播到内层（λ / 嵌套局部函数体内可直接调用）。
    out_owners: &mut HashMap<String, String>,
) {
    use crate::ast::Stmt;
    for stmt in stmts {
        match stmt {
            Stmt::LocalFunc(f) => {
                let synth_name = format!(
                    "__localfn_{}_{}_{}",
                    enclosing.replace('.', "_"),
                    f.name,
                    out_funcs.len()
                );
                out_owners.insert(synth_name.clone(), enclosing.to_string());
                // ── 捕获分析：自由变量（相对声明点可见的外层局部）＋ 自引用 ──
                let body_expr = crate::ast::Expr::Block(f.body.clone(), None);
                let mut used: Vec<String> = Vec::new();
                collect_used_vars_expr(&body_expr, &mut used);
                let mut bound: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
                collect_bound_names_expr(&body_expr, &mut bound);
                // 自引用捕获：局部函数体可能以「调用」形式递归引用自身名
                // （`fact(x-1)` 是 Call 而非 Var，自由变量分析收集不到），故
                // 一律为局部函数预留首位 self 槽，递归调用经该槽取得闭包指针。
                let self_ty = Type::Function {
                    params: f.params.iter().map(|p| p.ty.clone()).collect(),
                    // w88c（D8）：省略返回类型的局部函数为 Unit，避免递归/嵌套调用
                    // 经该捕获槽时把 Unit 误判为 Int64（call_indirect 签名失配）。
                    ret: Box::new(Some(
                        f.return_type.clone().unwrap_or(Type::Unit),
                    )),
                };
                let self_name = Some(f.name.clone());
                let mut caps: Vec<(String, Type)> = vec![(f.name.clone(), self_ty)];
                // w88b：实例方法内的局部函数捕获 `this`（首槽，先于自由变量），
                // 合成函数按实例上下文降低；static 方法内只登记静态类上下文。
                if let Some((cls, is_static)) = class_ctx {
                    out_classes.insert(synth_name.clone(), (cls.to_string(), is_static));
                    if !is_static {
                        caps.insert(
                            0,
                            ("this".to_string(), Type::Struct(cls.to_string(), vec![])),
                        );
                    }
                }
                let mut ref_caps: HashSet<String> = HashSet::new();
                bound.push(f.name.clone());
                // w91a(g08)：外层作用域中已声明的局部函数名以函数值参与本函数的
                // 自由变量分析——`func g() { f() }` / λ 体内调用外层局部函数 f 时，
                // 先前因 f 不在 ctx.locals 中而未捕获，调用点解析不到（Nop）。
                // w147a：可见局部函数按「名 → 重载列表」展开。同名重载整体捕获：
                // 重载数 > 1 时每个实例用独立捕获名 `name__ov{i}`（捕获槽并存），
                // 单实例仍沿用原名以兼容既有调用路径。
                let vis_multi = visible_local_funcs_multi(enclosing, out_infos, out_owners);
                // w148b：本作用域内声明的局部函数名（跨作用域重载合并时，这些
                // 名字即使出现在 bound 中也不能整名屏蔽外层同名重载）。
                let mut scope_localfns: HashSet<String> = HashSet::new();
                collect_scope_localfn_names(&f.body, &mut scope_localfns);
                let mut cap_infos_entry: Vec<(String, String, LocalFuncInfo)> = Vec::new();
                let ctx_vis = {
                    let mut c = ctx.clone();
                    for (n, infos) in &vis_multi {
                        if !c.locals.contains_key(n.as_str()) {
                            if let Some(info) = infos.last() {
                                c.add_local(n.clone(), local_fn_ast_type(info));
                            }
                        }
                    }
                    c
                };
                for name in &used {
                    let is_scope_localfn = scope_localfns.contains(name.as_str());
                    // 普通 let/var/形参绑定的同名变量整名遮蔽外层局部函数。
                    if bound.iter().any(|b| b == name) && !is_scope_localfn {
                        continue;
                    }
                    if let Some(infos) = vis_multi.get(name) {
                        let multi = infos.len() > 1;
                        for (i, info) in infos.iter().enumerate() {
                            let cap_name = if multi {
                                format!("{}__ov{}", name, i)
                            } else {
                                name.clone()
                            };
                            if caps.iter().any(|(n, _)| n == &cap_name) {
                                continue;
                            }
                            caps.push((cap_name.clone(), local_fn_ast_type(info)));
                            cap_infos_entry.push((cap_name, name.clone(), info.clone()));
                        }
                        continue;
                    }
                    // 本作用域声明了同名局部函数、外层无同名实例：不捕获。
                    if is_scope_localfn {
                        continue;
                    }
                    if caps.iter().any(|(n, _)| n == name) {
                        continue;
                    }
                    if let Some(ty) = ctx_vis.locals.get(name) {
                        if mut_names.contains(name) {
                            ref_caps.insert(name.clone());
                        }
                        caps.push((name.clone(), ty.clone()));
                    }
                }
                for n in &ref_caps {
                    out_boxed.entry(enclosing.to_string()).or_default().insert(n.clone());
                }
                // ── 合成函数：__env 首参 + 声明形参，body 原样复用 ──
                let mut func_params: Vec<Param> = Vec::with_capacity(f.params.len() + 1);
                func_params.push(Param {
                    name: "__env".to_string(),
                    ty: Type::Int32,
                    default: None,
                    variadic: false,
                    is_named: false,
                    is_inout: false,
                });
                func_params.extend(f.params.iter().cloned());
                let synth_fn = Function {
                    visibility: crate::ast::Visibility::Public,
                    name: synth_name.clone(),
                    type_params: vec![],
                    constraints: vec![],
                    params: func_params,
                    return_type: f.return_type.clone(),
                    throws: None,
                    body: f.body.clone(),
                    extern_import: None,
                    is_const: false,
                    is_unsafe: f.is_unsafe,
                    is_c_func: f.is_c_func,
                    is_mut: f.is_mut,
                };
                let info = LocalFuncInfo {
                    synthetic_name: synth_name.clone(),
                    caps: caps.clone(),
                    ref_caps: ref_caps.clone(),
                    self_name,
                    // w91a(g08)：声明形参/显式返回类型，供外层 λ / 局部函数把该
                    // 局部函数名作为函数值捕获时构造 Function 类型。
                    params: f.params.iter().map(|p| p.ty.clone()).collect(),
                    ret: f.return_type.clone(),
                    // w146a：保留完整形参定义（名字 / 默认值 / 命名标记），供
                    // 闭包调用点补全默认实参与按名匹配。
                    param_defs: f.params.clone(),
                };
                out_caps.insert(synth_name.clone(), caps.clone());
                out_refcaps.insert(synth_name.clone(), ref_caps.clone());
                out_boxed
                    .entry(synth_name.clone())
                    .or_default()
                    .extend(ref_caps.iter().cloned());
                // w118b：按声明节点地址登记自身信息（同名声明互不覆盖）。
                out_by_decl.insert(f as *const crate::ast::Function as usize, info.clone());
                cap_infos_entry.push((f.name.clone(), f.name.clone(), info.clone()));
                out_cap_infos.insert(synth_name.clone(), cap_infos_entry.clone());
                out_infos
                    .entry(enclosing.to_string())
                    .or_default()
                    .entry(f.name.clone())
                    .or_default()
                    .push(info);
                out_funcs.push(synth_fn);
                // ── 嵌套局部函数：以本合成函数为新的 enclosing 作用域递归 ──
                let mut sub_ctx = ctx.clone();
                for p in &f.params {
                    sub_ctx.add_local(p.name.clone(), p.ty.clone());
                }
                for (cn, ct) in &caps {
                    sub_ctx.add_local(cn.clone(), ct.clone());
                }
                sub_ctx.collect_locals_from_function(f);
                let mut sub_mut = mut_names.clone();
                let (m2, _d2) = collect_mut_declared_names(&f.body);
                sub_mut.extend(m2);
                collect_local_funcs_closure(
                    &f.body,
                    &synth_name,
                    &sub_ctx,
                    &sub_mut,
                    out_funcs,
                    out_caps,
                    out_refcaps,
                    out_infos,
                    out_cap_infos,
                    out_by_decl,
                    out_boxed,
                    class_ctx,
                    out_classes,
                    out_owners,
                );
            }
            _ => {
                // w117b：局部函数可声明在循环体、unsafe 块以及表达式内嵌块
                //（if/else、if-let、match 臂、try/catch/finally、普通块表达式）中。
                // 统一遍历这些嵌套语句块，以同一 enclosing/捕获上下文继续收集
                //（此前仅循环体被下降，`if` 块内的 func 从未被提升）。
                let mut blocks: Vec<&[crate::ast::Stmt]> = Vec::new();
                for_each_nested_stmt_block(stmt, &mut |b| blocks.push(b));
                for b in blocks {
                    collect_local_funcs_closure(
                        b,
                        enclosing,
                        ctx,
                        mut_names,
                        out_funcs,
                        out_caps,
                        out_refcaps,
                        out_infos,
                        out_cap_infos,
                        out_by_decl,
                        out_boxed,
                        class_ctx,
                        out_classes,
                        out_owners,
                    );
                }
            }
        }
    }
}

/// w91a(g08)：局部函数名作为函数值时的 AST 类型（闭包对象指针）。
fn local_fn_ast_type(info: &LocalFuncInfo) -> Type {
    Type::Function {
        params: info.params.clone(),
        ret: Box::new(info.ret.clone()),
    }
}

/// w91a(g08)：某函数可见的局部函数表——先取自身声明层，再沿合成链（λ / 局部
/// 函数的声明点外层）向外逐层并入外层已声明的局部函数；内层同名优先。
/// w147a：解析重载局部函数的捕获槽名 `name__ov{i}` → (name, i)。
pub(crate) fn parse_overload_cap_name(cap: &str) -> Option<(&str, usize)> {
    let pos = cap.rfind("__ov")?;
    let idx_s = &cap[pos + 4..];
    if idx_s.is_empty() || !idx_s.bytes().all(|b| b.is_ascii_digit()) {
        return Option::None;
    }
    idx_s.parse::<usize>().ok().map(|i| (&cap[..pos], i))
}

fn visible_local_funcs(
    fname: &str,
    localfn_infos: &HashMap<String, HashMap<String, Vec<LocalFuncInfo>>>,
    owner_of: &HashMap<String, String>,
) -> HashMap<String, LocalFuncInfo> {
    // w147a：按名 last-wins 视图（保持既有调用点语义）。
    visible_local_funcs_multi(fname, localfn_infos, owner_of)
        .into_iter()
        .filter_map(|(k, v)| v.last().map(|i| (k, i.clone())))
        .collect()
}

/// w147a：某函数可见的局部函数重载表（名 → 声明顺序的实例列表）。
///
/// w148b：cjc 的重载是「跨作用域合并」而非整名遮蔽——内层同名声明只遮蔽**同签名**
/// 的外层实例，不同 arity / 参数类型的同名重载仍然叠加（`outer f(Int64)` 与
/// `inner f(Int64,Int64)` 两个实例在 inner 体内都可用）。因此这里按「最外层→最内层」
/// 依次拼接各作用域的同名实例，不做整名遮蔽（同签名的遮蔽交给调用点决议的最后
/// 声明优先规则）。顺序之所以必须是外→内：合成函数体的局部函数绑定槽依次是
/// 「捕获到的外层实例（prologue）→ 本体内声明实例」，与捕获槽名 `name__ov{i}` 的
/// 下标一一对应（`lower_local_func_decl` 按 idx 取声明点绑定表）。
fn visible_local_funcs_multi(
    fname: &str,
    localfn_infos: &HashMap<String, HashMap<String, Vec<LocalFuncInfo>>>,
    owner_of: &HashMap<String, String>,
) -> HashMap<String, Vec<LocalFuncInfo>> {
    // 合成链（最内层 → 最外层），随后反转为最外层 → 最内层拼接。
    let mut chain: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut cur = Some(fname.to_string());
    while let Some(n) = cur {
        if !seen.insert(n.clone()) {
            break;
        }
        chain.push(n.clone());
        cur = owner_of.get(&n).cloned();
    }
    let mut out: HashMap<String, Vec<LocalFuncInfo>> = HashMap::new();
    for n in chain.iter().rev() {
        if let Some(infos) = localfn_infos.get(n) {
            for (k, v) in infos {
                out.entry(k.clone()).or_default().extend(v.iter().cloned());
            }
        }
    }
    out
}

/// w148b：λ 捕获同名局部函数重载时按多重槽展开。
///
/// 与嵌套局部函数一致：`{ => f(4) + f(5,6) }` 中 f 有 2 个重载时，λ 需按
/// `f__ov{i}` 分别捕获每个重载的闭包对象（单槽只能存 last-wins 的一个，导致
/// 另一 arity 的调用绑错槽）。展开仅针对确实来自「可见局部函数」的捕获名
/// （其静态类型等于局部函数签名），普通函数类型变量不受影响。展开出的
/// `(捕获槽名, 原函数名, 声明信息)` 记入该 λ 合成函数的 cap_infos，供
/// `lower_function` 在 λ 体内按名注册多槽绑定。
pub(crate) fn expand_lambda_localfn_caps(
    caps: &mut Vec<(String, Type)>,
    vis: &HashMap<String, Vec<LocalFuncInfo>>,
    locals: &HashMap<String, Type>,
    lambda_name: &str,
    cap_infos: &mut HashMap<String, Vec<(String, String, LocalFuncInfo)>>,
) {
    let mut expanded: Vec<(String, Type)> = Vec::with_capacity(caps.len());
    let mut entries: Vec<(String, String, LocalFuncInfo)> = Vec::new();
    for (name, ty) in caps.drain(..) {
        if let Some(infos) = vis.get(&name) {
            let is_localfn = infos
                .last()
                .map(|i| locals.get(&name) == Some(&local_fn_ast_type(i)))
                .unwrap_or(false);
            if is_localfn && infos.len() > 1 {
                for (i, info) in infos.iter().enumerate() {
                    let cap_name = format!("{}__ov{}", name, i);
                    expanded.push((cap_name.clone(), local_fn_ast_type(info)));
                    entries.push((cap_name, name.clone(), info.clone()));
                }
                continue;
            }
        }
        expanded.push((name, ty));
    }
    if !entries.is_empty() {
        cap_infos.insert(lambda_name.to_string(), entries);
    }
    *caps = expanded;
}

/// w148b：收集当前函数作用域内声明的局部函数名（含 if/while/match 等内嵌块，
/// 但不进入嵌套局部函数 / λ 的体——它们各属独立作用域）。用于判断某个自由名
/// 是由「本作用域的同名局部函数声明」绑定（此时仍需按跨作用域重载合并捕获
/// 外层不同签名的实例），还是由普通 let/var/形参绑定（此时外层同名一律不可见）。
/// w154t：实例方法体内裸引用同类实例方法作一等值（`Heap<T>(cmp)` 的 cmp、
/// DijkstraShortestPath.dijkstra 里的 compareTuples）→ 在 λ 预扫描（w58b）前
/// 改写为合成绑定 λ：形参 = 方法声明形参（去 this），体 = this.n(p...)。
/// 此前该形态解析到原方法函数引用（含 this 的 n+1 参签名）直接入比较器槽 →
/// call_indirect 类型失配 trap。复用 w69a 的 λ this 捕获与闭包 ABI。
fn rewrite_bare_bound_method_refs(f: &mut Function, cls_name: &str, program: &Program) {
    let Some(cdef) = program.classes.iter().find(|c| c.name == cls_name) else {
        return;
    };
    let field_names: std::collections::HashSet<&str> = cdef
        .fields
        .iter()
        .map(|fd| fd.name.as_str())
        .collect();
    let imethods: std::collections::HashMap<&str, (&[crate::ast::Param], &Option<Type>)> =
        cdef
            .methods
            .iter()
            .filter(|m| {
                !m.is_static
                    && m.func.type_params.is_empty()
                    && !m.func.body.is_empty()
            })
            .filter_map(|m| {
                let short = m.func.name.rsplit('.').next()?;
                Some((short, (m.func.params.as_slice(), &m.func.return_type)))
            })
            .collect();
    if imethods.is_empty() {
        return;
    }
    let fparam_names: std::collections::HashSet<&str> =
        f.params.iter().map(|p| p.name.as_str()).collect();
    let mut localfns: HashSet<String> = HashSet::new();
    collect_scope_localfn_names(&f.body, &mut localfns);
    // w154t-fix：局部 let/var/const（及 λ / 局部函数形参、for/while-let/match
    // 绑定）与实例方法同名时，方法体内的裸名引用绑定的是**局部变量**而非方法
    // （如 b89_m02_gcsim `Sim.fragmentation` 的 `var run` 遮蔽了 `Sim.run()`）。
    // 此前仅排除形参/局部函数名/字段名，未排除普通局部 → `run` 被改写成绑定 λ
    // （捕获 this 的闭包指针），`run + 1` 变成指针加法，`largestFree = run`
    // 泄出线性内存地址（126904 等）、fragBlocks 随之失真。收集全函数作用域内
    // 的所有局部绑定名统一排除（保守：宁可漏改写也不误改写局部变量）。
    let mut shadowed_locals: HashSet<String> = HashSet::new();
    collect_local_binding_names(&f.body, &mut shadowed_locals);
    collect_expr_scope_binding_names(&mut f.body, &mut shadowed_locals);
    crate::monomorph::walk_all_exprs_mut(&mut f.body, &mut |e: &mut crate::ast::Expr| {
        let crate::ast::Expr::Var(n) = e else { return };
        if fparam_names.contains(n.as_str())
            || localfns.contains(n)
            || shadowed_locals.contains(n.as_str())
            || field_names.contains(n.as_str())
        {
            return;
        }
        let Some((mparams, mret)) = imethods.get(n.as_str()) else {
            return;
        };
        let decl = &mparams[1..]; // 跳过 this
        let pnames: Vec<String> =
            (0..decl.len()).map(|i| format!("__bm{}", i)).collect();
        let lam_params: Vec<(String, Type)> = pnames
            .iter()
            .zip(decl.iter())
            .map(|(pn, p)| (pn.clone(), p.ty.clone()))
            .collect();
        let body = crate::ast::Expr::MethodCall {
            object: Box::new(crate::ast::Expr::Var("this".to_string())),
            method: (*n).clone(),
            args: pnames.iter().map(|pn| crate::ast::Expr::Var(pn.clone())).collect(),
            named_args: vec![],
            type_args: None,
            optional: false,
        };
        *e = crate::ast::Expr::Lambda {
            params: lam_params,
            param_annotated: decl.iter().map(|_| true).collect(),
            return_type: (*mret).clone(),
            body: Box::new(body),
            parenthesized: false,
        };
    });
}

fn collect_scope_localfn_names(stmts: &[crate::ast::Stmt], out: &mut HashSet<String>) {
    use crate::ast::Stmt;
    for s in stmts {
        match s {
            Stmt::LocalFunc(f) => {
                out.insert(f.name.clone());
            }
            _ => {
                let mut blocks: Vec<&[Stmt]> = Vec::new();
                for_each_nested_stmt_block(s, &mut |b| blocks.push(b));
                for b in blocks {
                    collect_scope_localfn_names(b, out);
                }
            }
        }
    }
}

/// w154t-fix：收集函数体（含内嵌块、局部函数体）内所有局部绑定名。用于在
/// [`rewrite_bare_bound_method_refs`] 中避免把被局部变量遮蔽的同名裸引用误改写
/// 成实例方法绑定 λ。保守地覆盖整个函数作用域（不区分声明点先后）。
fn collect_local_binding_names(stmts: &[crate::ast::Stmt], out: &mut HashSet<String>) {
    use crate::ast::Stmt;
    for s in stmts {
        match s {
            Stmt::Let { pattern, .. } | Stmt::Var { pattern, .. } => {
                collect_pattern_binding_names(pattern, out);
            }
            Stmt::Const { name, .. } => {
                out.insert(name.clone());
            }
            Stmt::For { var, body, .. } => {
                out.insert(var.clone());
                collect_local_binding_names(body, out);
            }
            Stmt::WhileLet { pattern, body, .. } => {
                collect_pattern_binding_names(pattern, out);
                collect_local_binding_names(body, out);
            }
            Stmt::While { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body } => collect_local_binding_names(body, out),
            Stmt::LocalFunc(f) => {
                out.insert(f.name.clone());
                for p in &f.params {
                    out.insert(p.name.clone());
                }
                collect_local_binding_names(&f.body, out);
            }
            _ => {
                let mut blocks: Vec<&[Stmt]> = Vec::new();
                for_each_nested_stmt_block(s, &mut |b| blocks.push(b));
                for b in blocks {
                    collect_local_binding_names(b, out);
                }
            }
        }
    }
}

fn collect_pattern_binding_names(p: &crate::ast::Pattern, out: &mut HashSet<String>) {
    use crate::ast::Pattern;
    match p {
        Pattern::Binding(n) => {
            out.insert(n.clone());
        }
        Pattern::Struct { fields, .. } => {
            for (_, sp) in fields {
                collect_pattern_binding_names(sp, out);
            }
        }
        Pattern::Tuple(ps) | Pattern::Or(ps) => {
            for sp in ps {
                collect_pattern_binding_names(sp, out);
            }
        }
        Pattern::Variant { payload, .. } => {
            if let Some(pp) = payload {
                collect_pattern_binding_names(pp, out);
            }
        }
        Pattern::TypeTest { binding, .. } => {
            out.insert(binding.clone());
        }
        Pattern::Wildcard
        | Pattern::Literal(_)
        | Pattern::Range { .. }
        | Pattern::Field { .. }
        | Pattern::Guard(_) => {}
    }
}

/// w154t-fix：收集表达式作用域内的绑定名——λ 形参、if-let / match 模式绑定、
/// try-with-resources 与 catch 变量。与 [`collect_local_binding_names`] 配合，
/// 覆盖语句层递归到不了的表达式内嵌作用域。
fn collect_expr_scope_binding_names(stmts: &mut [crate::ast::Stmt], out: &mut HashSet<String>) {
    use crate::ast::Expr;
    crate::monomorph::walk_all_exprs_mut(stmts, &mut |e: &mut Expr| match e {
        Expr::Lambda { params, .. } => {
            for (n, _) in params.iter() {
                out.insert(n.clone());
            }
        }
        Expr::IfLet { pattern, .. } => collect_pattern_binding_names(pattern, out),
        Expr::Match { arms, .. } => {
            for arm in arms.iter() {
                collect_pattern_binding_names(&arm.pattern, out);
            }
        }
        Expr::TryBlock {
            resources,
            catch_var,
            ..
        } => {
            for (n, _) in resources.iter() {
                out.insert(n.clone());
            }
            if let Some(n) = catch_var {
                out.insert(n.clone());
            }
        }
        _ => {}
    });
}


fn collect_lambdas_from_stmt(
    stmt: &crate::ast::Stmt,
    expected_ret: Option<&Type>,
    counter: &mut u32,
    out: &mut Vec<Function>,
    caps_out: &mut Vec<(String, Vec<(String, Type)>)>,
    ctx: &TypeInferenceContext,
) {
    use crate::ast::Stmt;
    match stmt {
        Stmt::Let { value, ty, .. } | Stmt::Var { value, ty, .. } => {
            // w117b：`let f: (Int64) -> Int64 = { k => … }` 的声明类型作为 λ 的
            // 期望上下文，注入未注解形参/返回类型（此前忽略注解，λ 合成签名与
            // 调用点按注解推断的签名失配 → call_indirect type mismatch）。
            collect_lambdas_from_expr_expected(
                value,
                ty.as_ref(),
                counter,
                out,
                caps_out,
                ctx,
            );
        }
        Stmt::Assign { value, .. } => {
            collect_lambdas_from_expr(value, expected_ret, counter, out, caps_out, ctx);
        }
        Stmt::Expr(e) => collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx),
        // w154c：return 位置的 λ 以所在函数返回类型为期望类型注入未注解形参
        // （`func factory(): (T) -> T { return { x => x } }` 特化后返回类型为
        // (String)->String，λ 形参按 String 注入）。此前 Return 不传期望类型，
        // 未注解形参按占位 Int64 合成 → 闭包签名与调用点 call_indirect 类型
        // 身份不一致 → 运行期 indirect call type mismatch。
        Stmt::Return(Some(e)) => collect_lambdas_from_expr_expected(e, expected_ret, counter, out, caps_out, ctx),
        Stmt::While { cond, body, .. } => {
            collect_lambdas_from_expr(cond, expected_ret, counter, out, caps_out, ctx);
            for s in body { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
        }
        // w95c(NF18)：while-let 体此前没有收集分支，落到 `_ => {}`，体内 λ 未
        // 预注册（lambda_counts 少计、emit 缺失 __lambda_N）→ 创建点 func_idx 回落 0
        // → call_indirect 类型失配 trap。顺序须与 lowering 一致：先条件表达式，
        // 再体语句（lower_stmt 先 lower expr 再逐条 lower body）。
        Stmt::WhileLet { expr, body, .. } => {
            collect_lambdas_from_expr(expr, expected_ret, counter, out, caps_out, ctx);
            for s in body { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
        }
        Stmt::DoWhile { body, cond } => {
            for s in body { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
            collect_lambdas_from_expr(cond, expected_ret, counter, out, caps_out, ctx);
        }
        Stmt::For { iterable, body, .. } => {
            collect_lambdas_from_expr(iterable, expected_ret, counter, out, caps_out, ctx);
            for s in body { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
        }
        Stmt::Loop { body, .. } => {
            for s in body { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
        }
        Stmt::UnsafeBlock { body } => {
            for s in body { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
        }
        Stmt::Const { value, .. } => {
            collect_lambdas_from_expr(value, expected_ret, counter, out, caps_out, ctx);
        }
        // w69a：断言表达式中的 λ（lowering 先左后右求值）。
        Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
            collect_lambdas_from_expr(left, expected_ret, counter, out, caps_out, ctx);
            collect_lambdas_from_expr(right, expected_ret, counter, out, caps_out, ctx);
        }
        _ => {}
    }
}

// ─── w54d：λ 捕获分析 ──────────────────────────────────────────────────────
//
// 闭包捕获的实现方式：生成 `__lambda_N` 顶层函数时，把被捕获的外层局部变量作为
// **前置形参**加入函数签名（捕获名与原局部同名，lambda 体内同名 Var 自然解析为
// 该形参）；lambda 表达式求值处分配闭包对象 `[fn_idx:i32][pad][cap0][cap1]...`，
// 把捕获值复制进去；直接调用点 `f(5)` 先从闭包对象取出捕获值压栈、再从 offset 0
// 取出函数表索引做 call_indirect。无捕获的 λ 保持原有的“裸表索引”表示，零开销。
//
// 捕获判定是纯语法自由变量分析（不依赖外层作用域的具体值），类型由外层
// TypeInferenceContext.locals 解析；无法解析的名字（函数名/全局常量）不捕获。

/// 收集 lambda 需捕获的外层局部变量（名字, 类型），按首次引用顺序。
pub(crate) fn lambda_captures(
    params: &[(String, Type)],
    body: &crate::ast::Expr,
    locals: &HashMap<String, Type>,
) -> Vec<(String, Type)> {
    let mut bound: Vec<String> = params.iter().map(|(n, _)| n.clone()).collect();
    collect_bound_names_expr(body, &mut bound);
    let mut used: Vec<String> = Vec::new();
    collect_used_vars_expr(body, &mut used);
    let mut caps: Vec<(String, Type)> = Vec::new();
    for name in used {
        if bound.iter().any(|b| b == &name) {
            continue;
        }
        if caps.iter().any(|(n, _)| n == &name) {
            continue;
        }
        if let Some(ty) = locals.get(&name) {
            caps.push((name, ty.clone()));
        }
    }
    caps
}

pub(crate) fn collect_pattern_bound_names(pat: &crate::ast::Pattern, bound: &mut Vec<String>) {
    use crate::ast::Pattern;
    match pat {
        Pattern::Binding(n) => bound.push(n.clone()),
        Pattern::Tuple(ps) | Pattern::Or(ps) => {
            for p in ps { collect_pattern_bound_names(p, bound); }
        }
        Pattern::Struct { fields, .. } => {
            for (_, p) in fields { collect_pattern_bound_names(p, bound); }
        }
        Pattern::Variant { payload: Some(p), .. } => collect_pattern_bound_names(p, bound),
        Pattern::TypeTest { binding, .. } => bound.push(binding.clone()),
        _ => {}
    }
}

fn collect_bound_names_stmt(stmt: &crate::ast::Stmt, bound: &mut Vec<String>) {
    use crate::ast::Stmt;
    match stmt {
        Stmt::Let { pattern, value, .. } | Stmt::Var { pattern, value, .. } => {
            collect_pattern_bound_names(pattern, bound);
            collect_bound_names_expr(value, bound);
        }
        Stmt::Const { name, value, .. } => {
            bound.push(name.clone());
            collect_bound_names_expr(value, bound);
        }
        Stmt::Assign { value, .. } | Stmt::Expr(value) | Stmt::Return(Some(value)) => {
            collect_bound_names_expr(value, bound);
        }
        Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            collect_bound_names_expr(cond, bound);
            for s in body { collect_bound_names_stmt(s, bound); }
        }
        Stmt::WhileLet { pattern, expr, body } => {
            collect_pattern_bound_names(pattern, bound);
            collect_bound_names_expr(expr, bound);
            for s in body { collect_bound_names_stmt(s, bound); }
        }
        Stmt::For { var, iterable, body } => {
            bound.push(var.clone());
            collect_bound_names_expr(iterable, bound);
            for s in body { collect_bound_names_stmt(s, bound); }
        }
        Stmt::Loop { body } | Stmt::UnsafeBlock { body } => {
            for s in body { collect_bound_names_stmt(s, bound); }
        }
        Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
            collect_bound_names_expr(left, bound);
            collect_bound_names_expr(right, bound);
        }
        Stmt::LocalFunc(f) => {
            bound.push(f.name.clone());
            for s in &f.body { collect_bound_names_stmt(s, bound); }
        }
    }
}

fn collect_bound_names_expr(expr: &crate::ast::Expr, bound: &mut Vec<String>) {
    use crate::ast::Expr;
    match expr {
        Expr::Block(stmts, result) => {
            for s in stmts { collect_bound_names_stmt(s, bound); }
            if let Some(e) = result { collect_bound_names_expr(e, bound); }
        }
        Expr::If { cond, then_branch, else_branch } => {
            collect_bound_names_expr(cond, bound);
            collect_bound_names_expr(then_branch, bound);
            if let Some(e) = else_branch { collect_bound_names_expr(e, bound); }
        }
        Expr::IfLet { pattern, expr, then_branch, else_branch } => {
            collect_bound_names_expr(expr, bound);
            collect_pattern_bound_names(pattern, bound);
            collect_bound_names_expr(then_branch, bound);
            if let Some(e) = else_branch { collect_bound_names_expr(e, bound); }
        }
        Expr::Match { expr, arms } => {
            collect_bound_names_expr(expr, bound);
            for arm in arms {
                collect_pattern_bound_names(&arm.pattern, bound);
                if let Some(g) = &arm.guard { collect_bound_names_expr(g, bound); }
                collect_bound_names_expr(&arm.body, bound);
            }
        }
        Expr::Lambda { params, body, .. } => {
            for (n, _) in params { bound.push(n.clone()); }
            collect_bound_names_expr(body, bound);
        }
        // w187a：spawn / synchronized 体位于独立合成函数作用域，其内部声明
        // 不计为外层绑定；体内自由变量参与外层捕获分析（见 collect_used_vars_expr）。
        Expr::Spawn { body } => {
            for s in body { collect_bound_names_stmt(s, bound); }
        }
        Expr::Synchronized { lock, body } => {
            collect_bound_names_expr(lock, bound);
            for s in body { collect_bound_names_stmt(s, bound); }
        }
        Expr::Binary { left, right, .. } => {
            collect_bound_names_expr(left, bound);
            collect_bound_names_expr(right, bound);
        }
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::Inout(expr)
        | Expr::Some(expr) | Expr::Ok(expr) | Expr::Err(expr) | Expr::Throw(expr)
        | Expr::Try(expr) | Expr::IsType { expr, .. } | Expr::PostfixIncr(expr)
        | Expr::PostfixDecr(expr) | Expr::PrefixIncr(expr) | Expr::PrefixDecr(expr)
        | Expr::Field { object: expr, .. } | Expr::TupleIndex { object: expr, .. }
        | Expr::OptionalChain { object: expr, .. } => collect_bound_names_expr(expr, bound),
        Expr::Call { args, named_args, .. } | Expr::Invoke { args, named_args, callee: _ } => {
            for a in args { collect_bound_names_expr(a, bound); }
            for (_, a) in named_args { collect_bound_names_expr(a, bound); }
        }
        Expr::MethodCall { object, args, named_args, .. } => {
            collect_bound_names_expr(object, bound);
            for a in args { collect_bound_names_expr(a, bound); }
            for (_, a) in named_args { collect_bound_names_expr(a, bound); }
        }
        Expr::TrailingClosure { callee, args, closure } => {
            collect_bound_names_expr(callee, bound);
            for a in args { collect_bound_names_expr(a, bound); }
            collect_bound_names_expr(closure, bound);
        }
        Expr::Tuple(es) | Expr::Array(es) => {
            for e in es { collect_bound_names_expr(e, bound); }
        }
        Expr::Index { array, index } => {
            collect_bound_names_expr(array, bound);
            collect_bound_names_expr(index, bound);
        }
        Expr::StructInit { fields, .. } => {
            for (_, e) in fields { collect_bound_names_expr(e, bound); }
        }
        Expr::ConstructorCall { args, named_args, .. } => {
            for a in args { collect_bound_names_expr(a, bound); }
            for (_, a) in named_args { collect_bound_names_expr(a, bound); }
        }
        Expr::Range { start, end, step, .. } => {
            collect_bound_names_expr(start, bound);
            collect_bound_names_expr(end, bound);
            if let Some(s) = step { collect_bound_names_expr(s, bound); }
        }
        Expr::VariantConst { arg: Some(a), .. } => collect_bound_names_expr(a, bound),
        Expr::NullCoalesce { option, default } => {
            collect_bound_names_expr(option, bound);
            collect_bound_names_expr(default, bound);
        }
        Expr::TryBlock { body, catch_var, catch_body, finally_body, .. } => {
            for s in body { collect_bound_names_stmt(s, bound); }
            if let Some(cv) = catch_var { bound.push(cv.clone()); }
            for s in catch_body { collect_bound_names_stmt(s, bound); }
            if let Some(fin) = finally_body {
                for s in fin { collect_bound_names_stmt(s, bound); }
            }
        }
        Expr::SliceExpr { array, start, end } => {
            collect_bound_names_expr(array, bound);
            collect_bound_names_expr(start, bound);
            collect_bound_names_expr(end, bound);
        }
        Expr::MapLiteral { entries } => {
            for (k, v) in entries {
                collect_bound_names_expr(k, bound);
                collect_bound_names_expr(v, bound);
            }
        }
        _ => {}
    }
}

pub(crate) fn collect_used_vars_expr(expr: &crate::ast::Expr, out: &mut Vec<String>) {
    use crate::ast::Expr;
    match expr {
        Expr::Var(name) => {
            if !out.iter().any(|n| n == name) {
                out.push(name.clone());
            }
        }
        // w81d（R5/R9）：插值串 `${x}` 中的变量同样是 λ 的自由变量引用。此前
        // 此函数无 Interpolate 分支，使「仅在插值中出现」的外层局部变量未被捕获，
        // λ 体内该名解析到错误槽位（打印堆偏移数字而非字符串/默认值）。
        Expr::Interpolate(parts) => {
            for p in parts {
                if let crate::ast::InterpolatePart::Expr(x) = p {
                    collect_used_vars_expr(x, out);
                }
            }
        }
        Expr::Inout(e) | Expr::Unary { expr: e, .. } | Expr::Cast { expr: e, .. }
        | Expr::Some(e) | Expr::Ok(e) | Expr::Err(e) | Expr::Throw(e) | Expr::Try(e)
        | Expr::IsType { expr: e, .. } | Expr::PostfixIncr(e) | Expr::PostfixDecr(e)
        | Expr::PrefixIncr(e) | Expr::PrefixDecr(e)
        | Expr::Field { object: e, .. } | Expr::TupleIndex { object: e, .. }
        | Expr::OptionalChain { object: e, .. } => collect_used_vars_expr(e, out),
        Expr::Binary { left, right, .. } => {
            collect_used_vars_expr(left, out);
            collect_used_vars_expr(right, out);
        }
        // w69a（D3）：`f(args)` 的 callee 名可能是函数类型的局部变量（闭包）。
        // 此前只收集实参，使 λ 捕获“函数值”时漏掉该变量 → λ 体内 `f(...)`
        // 无法解析为 call_indirect（D3 trap）。名字是否真正成为捕获由
        // lambda_captures 按外层 locals 过滤（非局部名如顶层函数被忽略）。
        Expr::Call { name, args, named_args, .. } => {
            if !out.iter().any(|n| n == name) {
                out.push(name.clone());
            }
            for a in args { collect_used_vars_expr(a, out); }
            for (_, a) in named_args { collect_used_vars_expr(a, out); }
        }
        // w69a（D3）：变量调用在 parser 中是 Invoke{callee: Var(f)}，被调用者
        // 同样是外层局部变量的引用（如 `f(g(x))` 的 f 与 g），须收集。
        Expr::Invoke { callee, args, named_args } => {
            collect_used_vars_expr(callee, out);
            for a in args { collect_used_vars_expr(a, out); }
            for (_, a) in named_args { collect_used_vars_expr(a, out); }
        }
        Expr::MethodCall { object, args, named_args, .. } => {
            collect_used_vars_expr(object, out);
            for a in args { collect_used_vars_expr(a, out); }
            for (_, a) in named_args { collect_used_vars_expr(a, out); }
        }
        Expr::If { cond, then_branch, else_branch } => {
            collect_used_vars_expr(cond, out);
            collect_used_vars_expr(then_branch, out);
            if let Some(e) = else_branch { collect_used_vars_expr(e, out); }
        }
        Expr::IfLet { expr, then_branch, else_branch, .. } => {
            collect_used_vars_expr(expr, out);
            collect_used_vars_expr(then_branch, out);
            if let Some(e) = else_branch { collect_used_vars_expr(e, out); }
        }
        Expr::Block(stmts, result) => {
            for s in stmts { collect_used_vars_stmt(s, out); }
            if let Some(e) = result { collect_used_vars_expr(e, out); }
        }
        Expr::Tuple(es) | Expr::Array(es) => {
            for e in es { collect_used_vars_expr(e, out); }
        }
        Expr::Index { array, index } => {
            collect_used_vars_expr(array, out);
            collect_used_vars_expr(index, out);
        }
        Expr::StructInit { fields, .. } => {
            for (_, e) in fields { collect_used_vars_expr(e, out); }
        }
        Expr::ConstructorCall { args, named_args, .. } => {
            for a in args { collect_used_vars_expr(a, out); }
            for (_, a) in named_args { collect_used_vars_expr(a, out); }
        }
        Expr::Range { start, end, step, .. } => {
            collect_used_vars_expr(start, out);
            collect_used_vars_expr(end, out);
            if let Some(s) = step { collect_used_vars_expr(s, out); }
        }
        Expr::VariantConst { arg: Some(a), .. } => collect_used_vars_expr(a, out),
        Expr::Match { expr, arms } => {
            collect_used_vars_expr(expr, out);
            for arm in arms {
                if let Some(g) = &arm.guard { collect_used_vars_expr(g, out); }
                collect_used_vars_expr(&arm.body, out);
            }
        }
        Expr::Lambda { body, .. } => collect_used_vars_expr(body, out),
        // w187a：spawn / synchronized 体内的自由变量同样是外层闭包的捕获来源
        // （单线程模拟把 spawn 体发射为独立合成函数，其捕获值取自外层的捕获槽）。
        Expr::Spawn { body } => {
            for s in body { collect_used_vars_stmt(s, out); }
        }
        Expr::Synchronized { lock, body } => {
            collect_used_vars_expr(lock, out);
            for s in body { collect_used_vars_stmt(s, out); }
        }
        Expr::NullCoalesce { option, default } => {
            collect_used_vars_expr(option, out);
            collect_used_vars_expr(default, out);
        }
        Expr::TryBlock { resources, body, catch_body, finally_body, .. } => {
            for (_, e) in resources { collect_used_vars_expr(e, out); }
            for s in body { collect_used_vars_stmt(s, out); }
            for s in catch_body { collect_used_vars_stmt(s, out); }
            if let Some(fin) = finally_body {
                for s in fin { collect_used_vars_stmt(s, out); }
            }
        }
        Expr::SliceExpr { array, start, end } => {
            collect_used_vars_expr(array, out);
            collect_used_vars_expr(start, out);
            collect_used_vars_expr(end, out);
        }
        Expr::TrailingClosure { callee, args, closure } => {
            collect_used_vars_expr(callee, out);
            for a in args { collect_used_vars_expr(a, out); }
            collect_used_vars_expr(closure, out);
        }
        Expr::MapLiteral { entries } => {
            for (k, v) in entries {
                collect_used_vars_expr(k, out);
                collect_used_vars_expr(v, out);
            }
        }
        _ => {}
    }
}

/// w88c（D8）：赋值目标中作为自由变量引用的局部名（局部函数捕获分析用）。
/// `t = v` 的 `t`、`arr[i] = v` 的 `arr`、`obj.f = v` 的 `obj` 都需计入。
fn collect_assign_target_vars(t: &crate::ast::AssignTarget, out: &mut Vec<String>) {
    use crate::ast::AssignTarget as T;
    fn push(out: &mut Vec<String>, n: &str) {
        if !out.iter().any(|x| x == n) {
            out.push(n.to_string());
        }
    }
    match t {
        T::Var(n) => push(out, n),
        T::Index { array, index } => {
            push(out, array);
            collect_used_vars_expr(index, out);
        }
        T::Field { object, .. } => push(out, object),
        T::FieldPath { base, .. } | T::IndexPath { base, .. } => push(out, base),
        T::ExprIndex { expr, index } => {
            collect_used_vars_expr(expr, out);
            collect_used_vars_expr(index, out);
        }
        T::ExprField { object, .. } | T::OptionalField { object, .. } => {
            collect_used_vars_expr(object, out);
        }
        T::Slice { array, start, end } => {
            collect_used_vars_expr(array, out);
            collect_used_vars_expr(start, out);
            collect_used_vars_expr(end, out);
        }
        T::Tuple(ts) => {
            for x in ts {
                collect_assign_target_vars(x, out);
            }
        }
        T::SuperField { .. } => {}
    }
}

fn collect_used_vars_stmt(stmt: &crate::ast::Stmt, out: &mut Vec<String>) {
    use crate::ast::Stmt;
    match stmt {
        Stmt::Assign { target, value } => {
            // w88b：赋值左值同样是「对自由变量的引用」。此前只收集右值，
            // 使局部函数 / λ 体内 `outer = ...` 的外层可变变量未被捕获，
            // 合成函数降低时该名解析失败（变量未定义）。
            collect_used_vars_target(target, out);
            collect_used_vars_expr(value, out);
        }
        Stmt::Let { value, .. } | Stmt::Var { value, .. } | Stmt::Const { value, .. }
        | Stmt::Expr(value) | Stmt::Return(Some(value)) => {
            collect_used_vars_expr(value, out);
        }
        Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            collect_used_vars_expr(cond, out);
            for s in body { collect_used_vars_stmt(s, out); }
        }
        Stmt::WhileLet { expr, body, .. } => {
            collect_used_vars_expr(expr, out);
            for s in body { collect_used_vars_stmt(s, out); }
        }
        Stmt::For { iterable, body, .. } => {
            collect_used_vars_expr(iterable, out);
            for s in body { collect_used_vars_stmt(s, out); }
        }
        Stmt::Loop { body } | Stmt::UnsafeBlock { body } => {
            for s in body { collect_used_vars_stmt(s, out); }
        }
        Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
            collect_used_vars_expr(left, out);
            collect_used_vars_expr(right, out);
        }
        Stmt::LocalFunc(f) => {
            for s in &f.body { collect_used_vars_stmt(s, out); }
        }
    }
}

/// w88b：在函数体内查找 `return <局部函数名>` / 末尾表达式恰为局部函数名的情形，
/// 返回该局部函数名（用于推断外层函数的返回值是「函数类型」）。
fn find_returned_local_fn(
    stmts: &[crate::ast::Stmt],
    infos: &HashMap<String, LocalFuncInfo>,
) -> Option<String> {
    use crate::ast::{Expr, Stmt};
    fn scan_expr(e: &Expr, infos: &HashMap<String, LocalFuncInfo>, out: &mut Option<String>) {
        if out.is_some() {
            return;
        }
        match e {
            Expr::Block(ss, result) => {
                scan_stmts(ss, infos, out);
                if out.is_none() {
                    if let Some(r) = result {
                        scan_expr(r, infos, out);
                    }
                }
            }
            Expr::If { then_branch, else_branch, .. } => {
                scan_expr(then_branch, infos, out);
                if let Some(e) = else_branch {
                    scan_expr(e, infos, out);
                }
            }
            Expr::IfLet { then_branch, else_branch, .. } => {
                scan_expr(then_branch, infos, out);
                if let Some(e) = else_branch {
                    scan_expr(e, infos, out);
                }
            }
            Expr::Match { arms, .. } => {
                for a in arms {
                    scan_expr(&a.body, infos, out);
                }
            }
            _ => {}
        }
    }
    fn scan_stmts(ss: &[Stmt], infos: &HashMap<String, LocalFuncInfo>, out: &mut Option<String>) {
        for s in ss {
            if out.is_some() {
                return;
            }
            match s {
                Stmt::Return(Some(Expr::Var(n))) => {
                    if infos.contains_key(n) {
                        *out = Some(n.clone());
                    }
                }
                Stmt::Return(Some(e)) | Stmt::Expr(e) => scan_expr(e, infos, out),
                Stmt::While { body, .. }
                | Stmt::WhileLet { body, .. }
                | Stmt::DoWhile { body, .. }
                | Stmt::For { body, .. }
                | Stmt::Loop { body }
                | Stmt::UnsafeBlock { body } => scan_stmts(body, infos, out),
                Stmt::Let { value, .. }
                | Stmt::Var { value, .. }
                | Stmt::Const { value, .. }
                | Stmt::Assign { value, .. } => scan_expr(value, infos, out),
                _ => {}
            }
        }
        // 末尾表达式（隐式返回）
        if out.is_none() {
            if let Some(Stmt::Expr(Expr::Var(n))) = ss.last() {
                if infos.contains_key(n) {
                    *out = Some(n.clone());
                }
            }
        }
    }
    let mut out = None;
    scan_stmts(stmts, infos, &mut out);
    out
}

/// w88b：收集赋值左值中出现的变量名（供闭包捕获分析）。字段名/属性名不算自由
/// 变量；`_`（通配符）忽略。与 `collect_bound_names_*` 及 `expr_to_assign_target`
/// 的形态保持一致。
fn collect_used_vars_target(target: &crate::ast::AssignTarget, out: &mut Vec<String>) {
    use crate::ast::AssignTarget;
    let mut push = |n: &String, out: &mut Vec<String>| {
        if n != "_" && !out.iter().any(|x| x == n) {
            out.push(n.clone());
        }
    };
    match target {
        AssignTarget::Var(name) => push(name, out),
        AssignTarget::Index { array, index } => {
            push(array, out);
            collect_used_vars_expr(index, out);
        }
        AssignTarget::Field { object, .. } => push(object, out),
        AssignTarget::FieldPath { base, .. } => push(base, out),
        AssignTarget::IndexPath { base, index, .. } => {
            push(base, out);
            collect_used_vars_expr(index, out);
        }
        AssignTarget::ExprIndex { expr, index } => {
            collect_used_vars_expr(expr, out);
            collect_used_vars_expr(index, out);
        }
        AssignTarget::ExprField { object, .. }
        | AssignTarget::OptionalField { object, .. } => collect_used_vars_expr(object, out),
        AssignTarget::Slice { array, start, end } => {
            collect_used_vars_expr(array, out);
            collect_used_vars_expr(start, out);
            collect_used_vars_expr(end, out);
        }
        AssignTarget::Tuple(targets) => {
            for t in targets { collect_used_vars_target(t, out); }
        }
        AssignTarget::SuperField { .. } => {}
    }
}

/// 生成一个 `__lambda_N` 顶层函数（按收集顺序编号，与 lower_expr 的 lambda_counter 一致）。
///
/// `ret_override` 是上下文期望的返回类型（如 `Array<T>(n, {λ})` 的元素类型 T）。
/// 返回类型推断优先级：显式标注 > 上下文期望 > body 推断（与调用点一致）> 参数类型 > Int64。
/// 未注解形参的 `Type` 只是占位，实际类型由上下文函数类型给出（此处 Array 构造为
/// `(Int64) -> T`，故形参保持 Int64 占位即可）。
///
/// w54d/w55c：闭包采用「环境指针」ABI。`__lambda_N` 的函数签名统一为
/// `(__env: i32, 声明形参...) -> ret`；捕获值存放在闭包对象 `[fn_idx][pad][cap0]...`
/// 中，lambda 体内的捕获名由函数序言从 `__env + 8 + 8*i` 载入（见 `lower_function`
/// 的 `lambda_caps` 形参）。无捕获 λ 也装箱为闭包对象（仅含 fn_idx），从而所有
/// 函数类型值都是闭包对象指针，可直接经形参/高阶传递后统一按闭包调用。
/// w89b：从 λ 体推断未注解形参的真实类型——找到形参作为实参出现的位置，按
/// 被调函数的签名取对应形参的 AST 类型。仅用于占位 `TypeParam("_")` 形参。
fn infer_lambda_param_ty_from_body(
    body: &crate::ast::Expr,
    pname: &str,
    ctx: &TypeInferenceContext,
) -> Option<Type> {
    use crate::ast::Expr;
    fn walk(e: &Expr, pname: &str, ctx: &TypeInferenceContext) -> Option<Type> {
        match e {
            Expr::Call { name, args, .. } => {
                if let Some(ix) = args
                    .iter()
                    .position(|a| matches!(a, Expr::Var(n) if n == pname))
                {
                    let key = format!("{}${}", name, args.len());
                    let sig = ctx
                        .functions
                        .get(&key)
                        .or_else(|| ctx.functions.get(name.as_str()));
                    if let Some(sig) = sig {
                        if let Some(t) = sig.params.get(ix) {
                            if !matches!(t, Type::TypeParam(_)) {
                                return Some(t.clone());
                            }
                        }
                    }
                }
                args.iter().find_map(|a| walk(a, pname, ctx))
            }
            // `a ~> b` 脱糖为 Invoke{callee: Var(a), args:[arg]}（函数值调用）。
            Expr::Invoke { callee, args, .. } => {
                if let Some(ix) = args
                    .iter()
                    .position(|a| matches!(a, Expr::Var(n) if n == pname))
                {
                    if let Expr::Var(fname) = callee.as_ref() {
                        let key = format!("{}${}", fname, args.len());
                        let key1 = format!("{}${}", fname, args.len() + 1);
                        let sig = ctx
                            .functions
                            .get(&key)
                            .or_else(|| ctx.functions.get(fname.as_str()))
                            .or_else(|| ctx.functions.get(&key1));
                        if let Some(sig) = sig {
                            let pi = if sig.params.len() == args.len() + 1 { ix + 1 } else { ix };
                            if let Some(t) = sig.params.get(pi) {
                                if !matches!(t, Type::TypeParam(_)) {
                                    return Some(t.clone());
                                }
                            }
                        }
                    }
                }
                args.iter().find_map(|a| walk(a, pname, ctx))
            }
            Expr::Binary { left, right, .. } => {
                walk(left, pname, ctx).or_else(|| walk(right, pname, ctx))
            }
            Expr::Unary { expr, .. } => walk(expr, pname, ctx),
            Expr::If { cond, then_branch, else_branch } => walk(cond, pname, ctx)
                .or_else(|| walk(then_branch, pname, ctx))
                .or_else(|| else_branch.as_ref().and_then(|b| walk(b, pname, ctx))),
            Expr::Block(stmts, trailing) => {
                for s in stmts {
                    if let crate::ast::Stmt::Expr(x) = s {
                        if let Some(t) = walk(x, pname, ctx) {
                            return Some(t);
                        }
                    }
                }
                trailing.as_ref().and_then(|t| walk(t, pname, ctx))
            }
            _ => None,
        }
    }
    walk(body, pname, ctx)
}

fn emit_lambda_function(
    params: &[(String, Type)],
    body: &crate::ast::Expr,
    explicit_ret: Option<Type>,
    ret_override: Option<Type>,
    counter: &mut u32,
    out: &mut Vec<Function>,
    caps_out: &mut Vec<(String, Vec<(String, Type)>)>,
    ctx: &TypeInferenceContext,
) {
    use crate::ast::{Param, Visibility};
    let idx = *counter;
    *counter += 1;
    let lambda_name = format!("__lambda_{}", idx);

    // w89b：未注解 λ 形参（占位 `TypeParam("_")`）按函数体首次用作实参的位置，
    // 从被调函数签名推断真实类型。典型 `add5 ~> sqr` 脱糖为
    // `{ __compose_arg => sqr(add5(__compose_arg)) }`，形参实为 Int64；此前按
    // i32 生成合成函数，而调用点按 i64 传参 → indirect call type mismatch。
    let inferred_params: Vec<(String, Type)> = params
        .iter()
        .map(|(n, t)| {
            if matches!(t, crate::ast::Type::TypeParam(p) if p == "_") {
                (
                    n.clone(),
                    infer_lambda_param_ty_from_body(body, n, ctx).unwrap_or_else(|| t.clone()),
                )
            } else {
                (n.clone(), t.clone())
            }
        })
        .collect();
    let params: &[(String, Type)] = &inferred_params;

    let mut captures = lambda_captures(params, body, &ctx.locals);
    // w69a（D5）：λ 位于实例方法/构造函数内 → 首位捕获 this（i32 对象指针）。
    // λ 合成函数降低时以其为 receiver：裸字段读为 this.field、裸方法调为
    // this.m()。创建点（lower_expr::Lambda）按相同规则写入闭包对象首槽。
    if let Some(cls) = &ctx.lambda_owner_class {
        captures.retain(|(n, _)| n != "this");
        captures.insert(0, ("this".to_string(), Type::Struct(cls.clone(), vec![])));
    }

    // 返回类型：显式 > 上下文 > body 推断（形参与捕获名入作用域，与调用点
    // type_inference 的 Lambda 推断完全一致，避免 call_indirect 结果类型不匹配）。
    let inferred_ret = {
        let mut sub = ctx.clone();
        if let Some(cls) = &ctx.lambda_owner_class {
            // λ 体内的 this / 裸字段名参与类型推断（否则 `{ => n }` 推断为 Int32，
            // 与调用点 `() -> Int64` 的间接调用签名失配 → trap）。
            let cls_ty = Type::Struct(cls.clone(), vec![]);
            sub.add_local("this".to_string(), cls_ty.clone());
            sub.add_local("self".to_string(), cls_ty);
            if let Some(fields) = ctx.class_fields.get(cls) {
                for (fname, fty) in fields {
                    sub.add_local(fname.clone(), fty.clone());
                }
            }
        }
        for (pname, pty) in params {
            sub.add_local(pname.clone(), pty.clone());
        }
        for (cname, cty) in &captures {
            sub.add_local(cname.clone(), cty.clone());
        }
        // w58b：块体 λ 体内的 let/var 需入作用域，否则 `{ => let k=2; k*10 }`
        // 的结果类型被推断为 Int32（k 未知），与实际 i64 不符（D8）。
        if let crate::ast::Expr::Block(stmts, _) = body {
            sub.collect_locals_from_stmts(stmts);
            // w117b：λ 体内局部函数的返回类型也须参与推断（见 helper 注释）。
            crate::chir::type_inference::seed_local_fn_types_in_stmts(stmts, &mut sub);
        }
        sub.infer_expr(body).ok()
    };
    let ret_type = explicit_ret
        .or(ret_override)
        .or(inferred_ret)
        .or_else(|| params.first().map(|(_, ty)| ty.clone()))
        .or(Some(Type::Int64));

    // w55c：首参为闭包环境指针（捕获值由序言从其中载入），随后是声明形参。
    let mut func_params: Vec<Param> = Vec::new();
    func_params.push(Param {
        name: "__env".to_string(),
        ty: Type::Int32,
        default: None,
        variadic: false,
        is_named: false,
        is_inout: false,
    });
    for (name, ty) in params {
        func_params.push(Param {
            name: name.clone(),
            ty: ty.clone(),
            default: None,
            variadic: false,
            is_named: false,
            is_inout: false,
        });
    }
    // w58b：块体 λ 展平为语句序列（末表达式/result 转 Return），使体内局部声明
    // 对后续扫描（嵌套 λ 捕获、类型推断）可见；单表达式体仍包一层 Return。
    let is_unit_ret = matches!(ret_type, Some(Type::Unit) | Some(Type::Nothing));
    let body_stmt: Vec<crate::ast::Stmt> = match body {
        crate::ast::Expr::Block(stmts, result) => {
            let mut v: Vec<crate::ast::Stmt> = stmts.clone();
            if let Some(r) = result {
                if is_unit_ret {
                    v.push(crate::ast::Stmt::Expr((**r).clone()));
                } else {
                    v.push(crate::ast::Stmt::Return(Some((**r).clone())));
                }
            } else if !is_unit_ret {
                if matches!(v.last(), Some(crate::ast::Stmt::Expr(_))) {
                    if let Some(crate::ast::Stmt::Expr(e)) = v.pop() {
                        v.push(crate::ast::Stmt::Return(Some(e)));
                    }
                } else {
                    v.push(crate::ast::Stmt::Return(None));
                }
            }
            v
        }
        _ => vec![crate::ast::Stmt::Return(Some(body.clone()))],
    };
    out.push(Function {
        is_unsafe: false,
        is_mut: false,
        is_c_func: false,
        is_const: false,
        visibility: Visibility::Public,
        name: lambda_name.clone(),
        type_params: vec![],
        constraints: vec![],
        params: func_params,
        return_type: ret_type,
        throws: None,
        body: body_stmt,
        extern_import: None,
    });
    caps_out.push((lambda_name, captures));
}

/// w187a：`spawn { body }` 的单线程顺序模拟合成函数。
///
/// 线程函数体按零参闭包发射（`__lambda_N`，与 λ 共用编号序列），返回类型
/// 由 `Expr::Block(body, None)` 推断——与 `type_inference::Expr::Spawn` 的
/// payload 推断、`lower_expr` 的 CallIndirect 结果类型同源，保证间调签名一致。
/// 创建点（lower_expr 的 Spawn 分支）立即通过 call_indirect 把该函数执行到
/// 结束，并把结果存入 Future 盒；`.get()` 读取已保存结果。
fn emit_spawn_function(
    body: &[crate::ast::Stmt],
    counter: &mut u32,
    out: &mut Vec<Function>,
    caps_out: &mut Vec<(String, Vec<(String, Type)>)>,
    ctx: &TypeInferenceContext,
) {
    let block = crate::ast::Expr::Block(body.to_vec(), None);
    emit_lambda_function(&[], &block, None, None, counter, out, caps_out, ctx);
}

/// 收集一次调用/构造调用的实参中的 lambda。
///
/// 特例：`Array<T>(n, { i => ... })` 的构造 lambda 期望签名是 `(Int64) -> T`，
/// 其返回类型必须取元素类型 T，而非未注解形参默认的 Int64。否则 Float64 等
/// 元素类型的 lambda 体（如 `Float64(i) + 0.5`）会被按 Int64 截断后落槽。
fn collect_call_args_with_ctor_hint(
    name: &str,
    args: &[crate::ast::Expr],
    type_args: &Option<Vec<Type>>,
    counter: &mut u32,
    out: &mut Vec<Function>,
    caps_out: &mut Vec<(String, Vec<(String, Type)>)>,
    ctx: &TypeInferenceContext,
) {
    use crate::ast::Expr;
    let ctor_elem_ty = if (name == "Array" || name == "ArrayList") && args.len() == 2 {
        type_args.as_ref().and_then(|tys| tys.first().cloned())
    } else {
        None
    };
    // w73b（项 4）：被调函数（含单态化后名字）的形参类型，用于给 λ 实参注入
    // 未标注的参数/返回类型（如 `mape<String,Int64>("abcd", { s => s.size })`）。
    let mut expected_params: Option<Vec<Type>> = ctx
        .functions
        .get(format!("{}${}", name, args.len()).as_str())
        .or_else(|| ctx.functions.get(name))
        .map(|sig| sig.params.clone());
    // w76b（D2）：构造调用（struct/class）没有 `__X_init` 函数签名（struct 无
    // init 函数、class init 在 lowering 期合成），`functions` 表查不到期望形参，
    // λ 形参退回默认 Int64 —— `Holder<String>({ s => s + s }, "")` 的 λ 合成为
    // (i64)->i64，与字段 `(T)->T` 特化后的 call_indirect (i32)->i32 失配 trap。
    // 回退到构造实参类型表：优先 init 形参候选（arity 精确），再按非 static
    // 字段声明序（位置实参与字段一一对应）。
    if expected_params.is_none() {
        let base = ctx.canon_name(name);
        let mut keys: Vec<String> = Vec::new();
        if let Some(tas) = type_args {
            if !tas.is_empty() {
                keys.push(crate::monomorph::mangle_name(&base, tas));
            }
        }
        keys.push(base.clone());
        if base.as_str() != name {
            keys.push(name.to_string());
        }
        'params: for k in &keys {
            if let Some(cands) = ctx.ctor_param_types.get(k) {
                if let Some(c) = cands.iter().find(|c| c.len() == args.len()) {
                    expected_params = Some(c.clone());
                    break 'params;
                }
            }
        }
        if expected_params.is_none() {
            for k in &keys {
                if let Some(fts) = ctx.ctor_field_types.get(k) {
                    if !fts.is_empty() {
                        expected_params = Some(fts.clone());
                        break;
                    }
                }
            }
        }
    }
    for (i, a) in args.iter().enumerate() {
        if i == 1 {
            if let (Some(elem_ty), Expr::Lambda { params, return_type, body, .. }) =
                (ctor_elem_ty.as_ref(), a)
            {
                emit_lambda_function(params, body, return_type.clone(), Some(elem_ty.clone()), counter, out, caps_out, ctx);
                // w58b：不递归进入 λ 体（嵌套 λ 由该 λ 合成函数扫描时发射）。
                continue;
            }
        }
        collect_lambdas_from_expr_expected(
            a,
            expected_params.as_ref().and_then(|v| v.get(i)),
            counter,
            out,
            caps_out,
            ctx,
        );
    }
}

/// w73b（项 4）：λ 期望类型驱动的收集——把期望函数类型的形参/返回类型注入
/// 未标注的 λ 形参后发射合成函数，使 `__lambda_N` 的 wasm 签名与调用点
/// call_indirect 一致（否则 i64/i32 或返回宽度失配 → "indirect call type
/// mismatch" trap）。非 λ 或期望不是函数类型时退回普通收集。
fn collect_lambdas_from_expr_expected(
    expr: &crate::ast::Expr,
    expected: Option<&Type>,
    counter: &mut u32,
    out: &mut Vec<Function>,
    caps_out: &mut Vec<(String, Vec<(String, Type)>)>,
    ctx: &TypeInferenceContext,
) {
    use crate::ast::Expr;
    if let (
        Expr::Lambda { params, param_annotated, return_type, body, .. },
        Some(Type::Function { params: ep, ret }),
    ) = (expr, expected)
    {
        let mut injected = params.clone();
        for (i, (_, ty)) in injected.iter_mut().enumerate() {
            if !param_annotated.get(i).copied().unwrap_or(false) {
                if let Some(pt) = ep.get(i) {
                    *ty = pt.clone();
                }
            }
        }
        let explicit = return_type
            .clone()
            .or_else(|| ret.as_ref().as_ref().cloned());
        emit_lambda_function(&injected, body, explicit, None, counter, out, caps_out, ctx);
        return;
    }
    collect_lambdas_from_expr(expr, None, counter, out, caps_out, ctx);
}

/// w88d(D1)：内置高阶函数（Array/ArrayList/ArrayStack/LinkedList 与 Option 上的
/// map/removeIf/filter/count/forEach）单参 λ 的期望形参类型 = 接收者元素静态类型。
/// 此前 parser 把未注解 λ 形参默认成 Int64，合成闭包按 i64 槽生成，而运行期传入
/// 的是 String/类 i32 ref 指针 → indirect call type mismatch（Int64 元素两侧同为
/// i64，故此前未暴露）。仅对单实参 HOF 与内建接收者返回 `Some`，避免影响用户自定义
/// 同名方法。
fn builtin_hof_lambda_elem_ty(
    ctx: &TypeInferenceContext,
    object: &crate::ast::Expr,
    method: &str,
    nargs: usize,
) -> Option<Type> {
    use crate::ast::Type;
    if nargs != 1 {
        return None;
    }
    if !matches!(method, "map" | "removeIf" | "filter" | "count" | "forEach") {
        return None;
    }
    let obj = ctx.infer_expr(object).ok()?;
    match obj {
        Type::Array(e) => Some(*e),
        Type::Option(p) => Some(*p),
        Type::Struct(n, a)
            if n == "ArrayList" || n == "ArrayStack" || n == "LinkedList" || n == "Option" =>
        {
            a.first().cloned()
        }
        // w234a：TreeMap/TreeSet 的 removeIf 谓词首形参为键类型（TreeMap<String,_>
        // 的谓词 `k` 须按 String 生成闭包签名，否则 call_indirect 失配）。
        Type::Struct(n, a) if n == "TreeMap" || n == "TreeSet" => a.first().cloned(),
        _ => None,
    }
}

/// w73b（项 4）/ w75b（项 4）：解析实例方法的形参 AST 类型（含 this，故实参 i
/// 对应 i+1）。先按 receiver 单态化名查 `Cls$Args.method[ $arity]`，再回退原名；
/// 均缺失时（隐式方法级泛型 `b.map { s => s.size }`）扫描已生成的单态化方法
/// 实例（`GenBox$String.map$Int64`），以 λ 体返回类型与形参函数类型的一致性
/// 选定实例，返回其形参类型，使 λ 合成函数获得正确的形参/返回签名。
fn resolve_method_param_ast_tys(
    ctx: &TypeInferenceContext,
    object: &crate::ast::Expr,
    method: &str,
    args: &[crate::ast::Expr],
) -> Option<Vec<Type>> {
    let arity = args.len() + 1;
    let obj_ty = ctx.infer_expr(object).ok()?;
    // 任务包 #4（2.2-3）：Option/ArrayList/Array 的 HOF（map/filter/flatMap/
    // removeIf/forEach）——元素为 GC ref（String/类）时，未标注 λ 形参默认是
    // Int64，而调用点会把元素 ref 直接传入 → λ 合成函数签名失配，运行期
    // "indirect call type mismatch"。此处把 λ 形参注入为元素类型（返回类型留空
    // 由 λ 体推断）。--gc 下全部 HOF 生效；默认路径仅对「`map` 且元素为引用
    // （String/类/容器）」生效（任务包 #4 阶段 3 新实现的 ArrayList.map，示例库
    // 无既有调用，不改变默认路径产物字节）。
    fn map_elem_non_scalar(t: &Type) -> bool {
        matches!(
            t,
            Type::String
                | Type::Struct(_, _)
                | Type::Option(_)
                | Type::Array(_)
                | Type::VArray(_, _)
                | Type::Slice(_)
                | Type::Result(_, _)
                | Type::Map(_, _)
                | Type::Tuple(_)
                | Type::Function { .. }
        )
    }
    let map_needs_inject = args.len() == 1
        && method == "map"
        && match &obj_ty {
            Type::Array(t) | Type::VArray(t, _) => map_elem_non_scalar(t),
            Type::Struct(n, a) if n == "ArrayList" && a.len() == 1 => map_elem_non_scalar(&a[0]),
            _ => false,
        };
    if crate::chir::gc::gc_mode() || map_needs_inject {
        if args.len() == 1 {
            let elem = match &obj_ty {
                Type::Option(t) => Some((**t).clone()),
                Type::Struct(n, a) if n == "Option" && a.len() == 1 => Some(a[0].clone()),
                Type::Struct(n, a)
                    if (n == "ArrayList" || n == "ArrayStack" || n == "LinkedList")
                        && a.len() == 1 =>
                {
                    Some(a[0].clone())
                }
                Type::Array(t) | Type::VArray(t, _) => Some((**t).clone()),
                _ => None,
            };
            if let Some(elem) = elem {
                if matches!(
                    method,
                    "map" | "filter" | "flatMap" | "removeIf" | "forEach"
                ) {
                    let lam_ty = Type::Function {
                        params: vec![elem.clone()],
                        ret: Box::new(None),
                    };
                    return Some(vec![Type::Option(Box::new(elem)), lam_ty]);
                }
            }
        }
    }
    let (base, tas) = match &obj_ty {
        Type::Struct(n, a) => (n.clone(), a.clone()),
        _ => return None,
    };
    let mut starts: Vec<String> = Vec::new();
    // w79c(T1)：接口 receiver 的实例方法——iface_methods 存接口声明形参（不含 this），
    // 按 receiver 的类型实参代入后给 λ 实参注入期望类型。否则泛型接口默认方法的
    // λ 实参按未代入的 TypeParam/默认 Int64 生成，与调用点（String 等）签名失配
    // → call_indirect trap（x02 pick()）。
    if let Some(tps) = ctx.type_params_of.get(&base) {
        if let Some(cands) = ctx.iface_methods.get(&base).and_then(|m| m.get(method)) {
            if let Some((ps, _)) = cands
                .iter()
                .find(|(ps, _)| ps.len() == args.len())
                .or_else(|| cands.first())
            {
                let subst_params: Vec<Type> = ps
                    .iter()
                    .map(|t| {
                        crate::chir::type_inference::TypeInferenceContext::subst_named_params(
                            t, tps, &tas,
                        )
                    })
                    .collect();
                if !subst_params.iter().any(ty_has_type_param) {
                    let mut out = vec![Type::Struct(base.clone(), tas.clone())];
                    out.extend(subst_params);
                    if out.len() == arity {
                        return Some(out);
                    }
                }
            }
        }
    }
    if !tas.is_empty() {
        starts.push(crate::monomorph::mangle_name(&base, &tas));
    }
    starts.push(base.clone());
    for start in &starts {
        let m = format!("{}.{}", start, method);
        if let Some(sig) = ctx
            .functions
            .get(format!("{}${}", m, arity).as_str())
            .or_else(|| ctx.functions.get(m.as_str()))
        {
            // w76a（D1）：命中的若是**未代入方法级类型实参的模板**（形参/返回含
            // TypeParam，如 `Wrap$Int64.map$2` 的 `(T)->U`），不能用来给 λ 注入
            // 形参类型（会得到 TypeParam → 生成 i64/i32 失配的 λ）。跳过，
            // 交由下方「隐式方法级泛型实例」按 λ 体类型选出具体实例。
            if !sig.params.iter().any(ty_has_type_param)
                && !ty_has_type_param(&sig.return_ty)
            {
                return Some(sig.params.clone());
            }
        }
    }
    // 隐式方法级泛型实例：按类名后缀（单态化类型实参）与 λ 体返回类型筛选。
    let suffix: Option<String> = if tas.is_empty() {
        None
    } else {
        Some(
            crate::monomorph::mangle_name(&base, &tas)
                .splitn(2, '$')
                .nth(1)
                .unwrap_or("")
                .to_string(),
        )
    };
    let mut hits: Vec<Vec<Type>> = Vec::new();
    for (key, sig) in ctx.functions.iter() {
        let Some(dot) = key.rfind('.') else { continue };
        let cls = &key[..dot];
        let mpart = &key[dot + 1..];
        let short = mpart.split('$').next().unwrap_or(mpart);
        if short != method || key.split('.').count() != 2 {
            continue;
        }
        // 候选实现类：同名基类，或单态化名 `Cls$<T>` 且其后缀与 receiver 的
        // 类型实参一致（接口的实现类名不带接口前缀，故按后缀匹配）。
        let cls_ok = cls == base
            || match (&suffix, cls.rfind('$')) {
                (Some(sfx), Some(pos)) => &cls[pos + 1..] == sfx.as_str(),
                _ => false,
            };
        if !cls_ok {
            continue;
        }
        if sig.params.len() != arity {
            continue;
        }
        let Some(Type::Function { params: fps, ret }) = sig.params.get(1) else {
            continue;
        };
        let Some(rt) = ret.as_ref().as_ref() else { continue };
        if matches!(rt, Type::TypeParam(_))
            || fps.iter().any(|t| matches!(t, Type::TypeParam(_)))
        {
            continue;
        }
        // 用 λ 体返回类型验证该实例：全部 λ 实参体类型须等于形参返回类型。
        let mut ok = true;
        for (i, a) in args.iter().enumerate() {
            let Some(Type::Function { params: fp, .. }) = sig.params.get(i + 1) else {
                ok = false;
                break;
            };
            if let crate::ast::Expr::Lambda { params: lps, body, .. } = a {
                let mut sub = ctx.clone();
                for ((n, _), ft) in lps.iter().zip(fp.iter()) {
                    sub.add_local(n.clone(), ft.clone());
                }
                match sub.infer_expr(body) {
                    Ok(bt) if bt == *rt => {}
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
        }
        if ok {
            hits.push(sig.params.clone());
        }
    }
    // 仅当全部匹配一致时采用，避免不同类/实例的同名方法误配。
    if let Some(first) = hits.first() {
        if hits.iter().all(|h| h == first) {
            return Some(first.clone());
        }
    }
    None
}

fn collect_lambdas_from_expr(
    expr: &crate::ast::Expr,
    expected_ret: Option<&Type>,
    counter: &mut u32,
    out: &mut Vec<Function>,
    caps_out: &mut Vec<(String, Vec<(String, Type)>)>,
    ctx: &TypeInferenceContext,
) {
    use crate::ast::Expr;
    match expr {
        Expr::Lambda { params, return_type, body, .. } => {
            emit_lambda_function(params, body, return_type.clone(), None, counter, out, caps_out, ctx);
            // w58b：不在此递归进入 λ 体 —— 嵌套 λ 在该 λ 合成函数被扫描时发射，
            // 保证发射顺序与降低顺序一致（D13）。
        }
        // （插值串中的 λ 收集见本函数末尾 w81c(D15) 的 Expr::Interpolate 分支；w81d(R5/R6) 的同一修复与之合并。）
        Expr::Binary { left, right, .. } => {
            collect_lambdas_from_expr(left, expected_ret, counter, out, caps_out, ctx);
            collect_lambdas_from_expr(right, expected_ret, counter, out, caps_out, ctx);
        }
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::Inout(expr)
        | Expr::Some(expr) | Expr::Ok(expr) | Expr::Err(expr) | Expr::Throw(expr)
        | Expr::Try(expr) | Expr::IsType { expr, .. }
        | Expr::PostfixIncr(expr) | Expr::PostfixDecr(expr)
        | Expr::PrefixIncr(expr) | Expr::PrefixDecr(expr) => {
            collect_lambdas_from_expr(expr, expected_ret, counter, out, caps_out, ctx)
        }
        Expr::Field { object, .. } | Expr::TupleIndex { object, .. }
        | Expr::OptionalChain { object, .. } => {
            collect_lambdas_from_expr(object, expected_ret, counter, out, caps_out, ctx)
        }
        Expr::Call { name, args, type_args, named_args, .. } => {
            collect_call_args_with_ctor_hint(name, args, type_args, counter, out, caps_out, ctx);
            // w60b：具名实参中的 λ（如 sort(a, by: {...}) 的比较器）也须发射，
            // 发射顺序与 lowering 一致（位置实参在前，具名在后）。
            for (_, e) in named_args {
                collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx);
            }
        }
        Expr::MethodCall { object, method, args, named_args, .. } => {
            collect_lambdas_from_expr(object, expected_ret, counter, out, caps_out, ctx);
            // w73b（项 4）：按实例化方法签名给 λ 实参注入期望参数类型
            //（`d.map<Int64>({ s => s.size })` 中 s 应为 String）。
            let expected = resolve_method_param_ast_tys(
                ctx,
                object,
                method,
                args,
            );
            // w88d(D1)：内建 HOF（Array/ArrayList/Option 的 map/removeIf/filter/
            // count/forEach）未命中实例化签名时，按接收者元素静态类型给未注解 λ
            // 形参注入期望类型（String/类→i32 ref、Int64→i64），使合成闭包与
            // call_indirect 结果槽宽度一致，避免 indirect call type mismatch。
            let builtin_elem = if expected.is_none() {
                builtin_hof_lambda_elem_ty(ctx, object, method, args.len())
            } else {
                None
            };
            for (i, a) in args.iter().enumerate() {
                let builtin_owned;
                let exp = if let Some(v) = expected.as_ref().and_then(|v| v.get(i + 1)) {
                    Some(v)
                } else if let Some(et) = builtin_elem.as_ref() {
                    builtin_owned = Type::Function {
                        params: vec![et.clone()],
                        ret: Box::new(None),
                    };
                    Some(&builtin_owned)
                } else {
                    None
                };
                collect_lambdas_from_expr_expected(
                    a,
                    exp,
                    counter, out, caps_out, ctx,
                );
            }
            for (j, (_, e)) in named_args.iter().enumerate() {
                collect_lambdas_from_expr_expected(
                    e,
                    expected.as_ref().and_then(|v| v.get(1 + args.len() + j)),
                    counter, out, caps_out, ctx,
                );
            }
        }
        // w69a（D7）：`f(args)` 的任意被调用者（parser 把变量调用记为 Invoke）。
        // 先扫描被调用者再扫描实参，与 lowering 的求值顺序一致。
        Expr::Invoke { callee, args, named_args } => {
            collect_lambdas_from_expr(callee, expected_ret, counter, out, caps_out, ctx);
            for a in args { collect_lambdas_from_expr(a, expected_ret, counter, out, caps_out, ctx); }
            for (_, e) in named_args { collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx); }
        }
        Expr::If { cond, then_branch, else_branch, .. } => {
            collect_lambdas_from_expr(cond, expected_ret, counter, out, caps_out, ctx);
            collect_lambdas_from_expr(then_branch, expected_ret, counter, out, caps_out, ctx);
            if let Some(e) = else_branch { collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx); }
        }
        Expr::IfLet { expr, then_branch, else_branch, .. } => {
            collect_lambdas_from_expr(expr, expected_ret, counter, out, caps_out, ctx);
            collect_lambdas_from_expr(then_branch, expected_ret, counter, out, caps_out, ctx);
            if let Some(e) = else_branch { collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx); }
        }
        Expr::Block(stmts, expr) => {
            for s in stmts { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
            if let Some(e) = expr { collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx); }
        }
        // w54c: `(opt.map(λ)) ?? default` 的 λ 位于 ?? 左侧，需递归收集
        Expr::NullCoalesce { option, default } => {
            collect_lambdas_from_expr(option, expected_ret, counter, out, caps_out, ctx);
            collect_lambdas_from_expr(default, expected_ret, counter, out, caps_out, ctx);
        }
        Expr::Array(elems) | Expr::Tuple(elems) => {
            for e in elems { collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx); }
        }
        Expr::Index { array, index } => {
            collect_lambdas_from_expr(array, expected_ret, counter, out, caps_out, ctx);
            collect_lambdas_from_expr(index, expected_ret, counter, out, caps_out, ctx);
        }
        Expr::SliceExpr { array, start, end } => {
            collect_lambdas_from_expr(array, expected_ret, counter, out, caps_out, ctx);
            collect_lambdas_from_expr(start, expected_ret, counter, out, caps_out, ctx);
            collect_lambdas_from_expr(end, expected_ret, counter, out, caps_out, ctx);
        }
        Expr::Range { start, end, step, .. } => {
            collect_lambdas_from_expr(start, expected_ret, counter, out, caps_out, ctx);
            collect_lambdas_from_expr(end, expected_ret, counter, out, caps_out, ctx);
            if let Some(s) = step { collect_lambdas_from_expr(s, expected_ret, counter, out, caps_out, ctx); }
        }
        Expr::ConstructorCall { name, args, type_args, named_args, .. } => {
            collect_call_args_with_ctor_hint(name, args, type_args, counter, out, caps_out, ctx);
            for (_, e) in named_args { collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx); }
        }
        Expr::SuperCall { args, named_args, .. } => {
            for a in args { collect_lambdas_from_expr(a, expected_ret, counter, out, caps_out, ctx); }
            for (_, e) in named_args { collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx); }
        }
        Expr::StructInit { fields, .. } => {
            for (_, e) in fields { collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx); }
        }
        Expr::VariantConst { arg: Some(a), .. } => {
            collect_lambdas_from_expr(a, expected_ret, counter, out, caps_out, ctx)
        }
        Expr::Match { expr, arms } => {
            collect_lambdas_from_expr(expr, expected_ret, counter, out, caps_out, ctx);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_lambdas_from_expr(g, expected_ret, counter, out, caps_out, ctx);
                }
                collect_lambdas_from_expr(&arm.body, expected_ret, counter, out, caps_out, ctx);
            }
        }
        // w69a（D7）：try 体/catch/finally 中的 λ。此前缺此分支，使
        // `try { let f = { => throw Exception(...) }; f() } catch ...` 的 λ 从不
        // 发射（闭包对象 fn_idx 落 0 → 间接调用表首项 → trap）。顺序对齐
        // lowering：resources → try 体 → catch 体 → finally。
        Expr::TryBlock { resources, body, catch_body, catch_clauses, finally_body, .. } => {
            for (_, e) in resources {
                collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx);
            }
            for s in body { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
            // 与 lowering 一致：catch_clauses 非空时只用它，否则回退到首个子句字段。
            if !catch_clauses.is_empty() {
                for c in catch_clauses {
                    for s in &c.body { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
                }
            } else {
                for s in catch_body { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
            }
            if let Some(fin) = finally_body {
                for s in fin { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
            }
        }
        Expr::TrailingClosure { args, closure, .. } => {
            for a in args { collect_lambdas_from_expr(a, expected_ret, counter, out, caps_out, ctx); }
            collect_lambdas_from_expr(closure, expected_ret, counter, out, caps_out, ctx);
        }
        Expr::Return(Some(e)) => collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx),
        Expr::MapLiteral { entries } => {
            for (k, v) in entries {
                collect_lambdas_from_expr(k, expected_ret, counter, out, caps_out, ctx);
                collect_lambdas_from_expr(v, expected_ret, counter, out, caps_out, ctx);
            }
        }
        Expr::Spawn { body } => {
            // w187a：单线程顺序模拟。spawn 体预注册为一个零参合成函数
            // `__lambda_N`（与 λ 同一编号序列，lower_expr 的 Spawn 分支创建一个
            // 等价的无捕获参数闭包并以 call_indirect 立即调用），因此这里不再
            // 递归扫描 body 自身的 λ——它们在该合成函数被扫描时发射。
            emit_spawn_function(body, counter, out, caps_out, ctx);
        }
        Expr::Synchronized { lock, body } => {
            collect_lambdas_from_expr(lock, expected_ret, counter, out, caps_out, ctx);
            for s in body { collect_lambdas_from_stmt(s, expected_ret, counter, out, caps_out, ctx); }
        }
        // w81c(D15)：字符串插值中的 λ（如 `println("${applyTwice<Int64>({ x => x*2 }, 3)}")`）
        // 此前缺此分支，插值内的 λ 从不发射，闭包对象 fn_idx 落 0 → 间接调用表首项
        // 签名失配 trap。按 lowering 顺序（左→右）收集各插值表达式的 λ。
        Expr::Interpolate(parts) => {
            for p in parts {
                if let crate::ast::InterpolatePart::Expr(e) = p {
                    collect_lambdas_from_expr(e, expected_ret, counter, out, caps_out, ctx);
                }
            }
        }
        _ => {}
    }
}

/// w61a：是否为内建异常类型名（含基类）。
fn is_builtin_exc_name(name: &str) -> bool {
    name == "Exception" || BUILTIN_EXCEPTION_SUBTYPES.iter().any(|n| *n == name)
}

/// w58a：类型是否引用 `Exception`（Struct/Qualified 形态）。
fn type_uses_exception(t: &Type) -> bool {
    match t {
        Type::Struct(n, args) => is_builtin_exc_name(n) || args.iter().any(type_uses_exception),
        Type::Qualified(parts) => parts
            .last()
            .map(|s| is_builtin_exc_name(s))
            .unwrap_or(false),
        _ => false,
    }
}

/// w58a：程序是否使用异常（用于按需合成 Exception 基类，避免影响无关程序）。
/// 检测：类继承/实现 Exception、函数/字段参数返回类型提及 Exception、
/// 任意 `throw`、`Exception(...)` 构造、catch 类型为 Exception。
/// w75b（项 3）：为「实现 Hashable/Equatable 的非泛型类」合成 `Option<C>` 键的
/// 哈希/相等包装函数：
///   `__option_hash_user_C(a: Option<C>): Int64` —— None → 0；Some(x) → x.hashCode()
///   `__option_eq_user_C(a: Option<C>, b: Option<C>): Bool` —— tag 不同 → false；
///     均 None → true；均 Some → a.getOrThrow() == b.getOrThrow()
///
/// cjc 1.0.5 实测：`Option<C>`（C: Hashable & Equatable）作 HashMap 键时，哈希/
/// 相等委托给 C 的 `hashCode`/`operator ==`（不同实例只要用户判定相等即同键），
/// 而非按对象指针。包装函数复用既有「键槽 + 哈希 + call_indirect 相等」的
/// struct 键路径。未被用作 Option 键时这些函数为死代码，不影响语义。
fn synthesize_option_user_wrappers(program: &Program) -> Vec<Function> {
    use crate::ast::{BinOp, Expr, Stmt};
    // w94a：候选类型 = 实现 `hashCode` + `op_eq` 的非泛型 class/struct/enum。
    // class 的方法保存在 ClassDef.methods；struct/enum 方法以 "{Type}.{m}" 形式
    // 展开到 program.functions（见 parser/decl.rs 的结构体/枚举成员解析）。
    let mut candidates: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for c in &program.classes {
        if !c.type_params.is_empty() {
            continue;
        }
        let has_hash = c.methods.iter().any(|m| m.func.name == format!("{}.hashCode", c.name));
        let has_eq = c.methods.iter().any(|m| m.func.name == format!("{}.op_eq", c.name));
        if has_hash && has_eq && seen.insert(c.name.clone()) {
            candidates.push(c.name.clone());
        }
    }
    let mut fn_has_hash: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut fn_has_eq: std::collections::HashSet<String> = std::collections::HashSet::new();
    for f in &program.functions {
        if let Some(t) = f.name.strip_suffix(".hashCode") {
            fn_has_hash.insert(t.to_string());
        }
        if let Some(t) = f.name.strip_suffix(".op_eq") {
            fn_has_eq.insert(t.to_string());
        }
    }
    let nongeneric_struct_or_enum = |name: &str| {
        program
            .structs
            .iter()
            .any(|s| s.name == name && s.type_params.is_empty())
            || program
                .enums
                .iter()
                .any(|e| e.name == name && e.type_params.is_empty())
    };
    let mut derived: Vec<String> = fn_has_hash
        .iter()
        .filter(|t| fn_has_eq.contains(*t) && nongeneric_struct_or_enum(t))
        .cloned()
        .collect();
    // 稳定顺序（HashMap 迭代序不确定；按名字排序保证输出确定）。
    derived.sort();
    for t in derived {
        if seen.insert(t.clone()) {
            candidates.push(t);
        }
    }
    let mut out = Vec::new();
    for name in candidates {
        let cls_ty = Type::Struct(name.clone(), vec![]);
        let opt_ty = Type::Option(Box::new(cls_ty));
        let var = |n: &str| Expr::Var(n.to_string());
        let method = |obj: Expr, m: &str| Expr::MethodCall {
            object: Box::new(obj),
            method: m.to_string(),
            args: vec![],
            named_args: vec![],
            type_args: None,
            optional: false,
        };
        let param = |n: &str| Param {
            name: n.to_string(),
            ty: opt_ty.clone(),
            default: None,
            variadic: false,
            is_named: false,
            is_inout: false,
        };
        let ret_if = |cond: Expr, value: Expr| {
            Stmt::Expr(Expr::If {
                cond: Box::new(cond),
                then_branch: Box::new(Expr::Block(vec![Stmt::Return(Some(value))], None)),
                else_branch: None,
            })
        };
        // hash body: if a.isNone() { return 0 } ; return a.getOrThrow().hashCode()
        let hash_body = vec![
            ret_if(method(var("a"), "isNone"), Expr::Integer(0)),
            Stmt::Return(Some(method(method(var("a"), "getOrThrow"), "hashCode"))),
        ];
        out.push(Function {
            is_unsafe: false,
            is_mut: false,
            is_c_func: false,
            is_const: false,
            visibility: crate::ast::Visibility::Public,
            name: format!("__option_hash_user_{}", name),
            type_params: vec![],
            constraints: vec![],
            params: vec![param("a")],
            return_type: Some(Type::Int64),
            throws: None,
            body: hash_body,
            extern_import: None,
        });
        // eq body: if a.isNone() { return b.isNone() } ; if b.isNone() { return false }
        //          ; return a.getOrThrow() == b.getOrThrow()
        let eq_body = vec![
            ret_if(method(var("a"), "isNone"), method(var("b"), "isNone")),
            ret_if(method(var("b"), "isNone"), Expr::Bool(false)),
            Stmt::Return(Some(Expr::Binary {
                op: BinOp::Eq,
                left: Box::new(method(var("a"), "getOrThrow")),
                right: Box::new(method(var("b"), "getOrThrow")),
            })),
        ];
        out.push(Function {
            is_unsafe: false,
            is_mut: false,
            is_c_func: false,
            is_const: false,
            visibility: crate::ast::Visibility::Public,
            name: format!("__option_eq_user_{}", name),
            type_params: vec![],
            constraints: vec![],
            params: vec![param("a"), param("b")],
            return_type: Some(Type::Bool),
            throws: None,
            body: eq_body,
            extern_import: None,
        });
    }
    out
}

pub(crate) fn program_uses_exception(program: &Program) -> bool {
    use crate::ast::Stmt;
    for c in &program.classes {
        if c.extends.as_deref().map_or(false, is_builtin_exc_name)
            || c.implements.iter().any(|s| is_builtin_exc_name(s))
            || c.supertype_args.iter().any(|(n, _)| is_builtin_exc_name(n))
        {
            return true;
        }
        if c.fields.iter().any(|f| type_uses_exception(&f.ty)) {
            return true;
        }
        if c.primary_ctor_params.iter().any(|p| type_uses_exception(&p.ty)) {
            return true;
        }
        let inits_use = c.inits.iter().any(|i| {
            i.params.iter().any(|p| type_uses_exception(&p.ty))
                || i.body.iter().any(stmt_uses_exception)
        });
        if inits_use {
            return true;
        }
        if c.static_init.as_ref().map_or(false, |b| b.iter().any(stmt_uses_exception)) {
            return true;
        }
        if c.deinit.as_ref().map_or(false, |b| b.iter().any(stmt_uses_exception)) {
            return true;
        }
        if c.methods.iter().any(|m| func_uses_exception(&m.func)) {
            return true;
        }
    }
    for s in &program.structs {
        if s.fields.iter().any(|f| type_uses_exception(&f.ty)) {
            return true;
        }
        if s.inits.iter().any(|i| i.body.iter().any(stmt_uses_exception)) {
            return true;
        }
    }
    for f in &program.functions {
        if func_uses_exception(f) {
            return true;
        }
    }
    for e in &program.extends {
        if e.methods.iter().any(func_uses_exception) {
            return true;
        }
    }
    for cd in &program.constants {
        if expr_uses_exception(&cd.init) {
            return true;
        }
    }
    false
}

fn func_uses_exception(f: &Function) -> bool {
    f.params.iter().any(|p| type_uses_exception(&p.ty))
        || f.return_type.as_ref().map_or(false, type_uses_exception)
        || f.body.iter().any(stmt_uses_exception)
}

fn stmt_uses_exception(s: &crate::ast::Stmt) -> bool {
    use crate::ast::Stmt;
    match s {
        Stmt::Let { value, .. } | Stmt::Var { value, .. } | Stmt::Const { value, .. } => {
            expr_uses_exception(value)
        }
        Stmt::Assign { value, .. } => expr_uses_exception(value),
        Stmt::Expr(e) => expr_uses_exception(e),
        Stmt::Return(Some(e)) => expr_uses_exception(e),
        Stmt::Return(None) | Stmt::Break | Stmt::Continue => false,
        Stmt::While { cond, body } => expr_uses_exception(cond) || body.iter().any(stmt_uses_exception),
        Stmt::WhileLet { expr, body, .. } => expr_uses_exception(expr) || body.iter().any(stmt_uses_exception),
        Stmt::DoWhile { body, cond } => body.iter().any(stmt_uses_exception) || expr_uses_exception(cond),
        Stmt::For { iterable, body, .. } => expr_uses_exception(iterable) || body.iter().any(stmt_uses_exception),
        Stmt::Loop { body } | Stmt::UnsafeBlock { body } => body.iter().any(stmt_uses_exception),
        Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
            expr_uses_exception(left) || expr_uses_exception(right)
        }
        Stmt::LocalFunc(f) => func_uses_exception(f),
    }
}

fn expr_uses_exception(e: &crate::ast::Expr) -> bool {
    use crate::ast::Expr;
    match e {
        Expr::Throw(_) => true,
        Expr::Call { name, args, named_args, .. } => {
            is_builtin_exc_name(name)
                || args.iter().any(expr_uses_exception)
                || named_args.iter().any(|(_, a)| expr_uses_exception(a))
        }
        Expr::ConstructorCall { name, args, named_args, .. } => {
            is_builtin_exc_name(name)
                || args.iter().any(expr_uses_exception)
                || named_args.iter().any(|(_, a)| expr_uses_exception(a))
        }
        Expr::TryBlock { resources, body, catch_type, catch_types, catch_clauses, catch_body, finally_body, .. } => {
            catch_type.as_ref().map_or(false, type_uses_exception)
                || catch_types.iter().any(type_uses_exception)
                || catch_clauses.iter().any(|c| c.types.iter().any(type_uses_exception))
                || resources.iter().any(|(_, x)| expr_uses_exception(x))
                || body.iter().any(stmt_uses_exception)
                || catch_body.iter().any(stmt_uses_exception)
                || catch_clauses.iter().any(|c| c.body.iter().any(stmt_uses_exception))
                || finally_body.as_ref().map_or(false, |b| b.iter().any(stmt_uses_exception))
        }
        Expr::Unary { expr, .. } | Expr::Inout(expr) | Expr::Some(expr) | Expr::Ok(expr)
        | Expr::Err(expr) | Expr::Try(expr) | Expr::Cast { expr, .. } | Expr::IsType { expr, .. }
        | Expr::PostfixIncr(expr) | Expr::PostfixDecr(expr) | Expr::PrefixIncr(expr)
        | Expr::PrefixDecr(expr) | Expr::Field { object: expr, .. }
        | Expr::TupleIndex { object: expr, .. } | Expr::OptionalChain { object: expr, .. }
        | Expr::VariantConst { arg: Some(expr), .. } => expr_uses_exception(expr),
        Expr::VariantConst { arg: None, .. } | Expr::None { .. } | Expr::Var(_) => false,
        Expr::Binary { left, right, .. } => expr_uses_exception(left) || expr_uses_exception(right),
        Expr::MethodCall { object, args, named_args, .. } => {
            expr_uses_exception(object)
                || args.iter().any(expr_uses_exception)
                || named_args.iter().any(|(_, a)| expr_uses_exception(a))
        }
        Expr::SuperCall { args, named_args, .. } => {
            args.iter().any(expr_uses_exception)
                || named_args.iter().any(|(_, a)| expr_uses_exception(a))
        }
        Expr::If { cond, then_branch, else_branch } => {
            expr_uses_exception(cond) || expr_uses_exception(then_branch)
                || else_branch.as_ref().map_or(false, |e| expr_uses_exception(e))
        }
        Expr::IfLet { expr, then_branch, else_branch, .. } => {
            expr_uses_exception(expr) || expr_uses_exception(then_branch)
                || else_branch.as_ref().map_or(false, |e| expr_uses_exception(e))
        }
        Expr::Block(stmts, result) => {
            stmts.iter().any(stmt_uses_exception)
                || result.as_ref().map_or(false, |e| expr_uses_exception(e))
        }
        Expr::Tuple(es) | Expr::Array(es) => es.iter().any(expr_uses_exception),
        Expr::Index { array, index } => expr_uses_exception(array) || expr_uses_exception(index),
        Expr::StructInit { fields, .. } => fields.iter().any(|(_, e)| expr_uses_exception(e)),
        Expr::Range { start, end, step, .. } => {
            expr_uses_exception(start) || expr_uses_exception(end)
                || step.as_ref().map_or(false, |e| expr_uses_exception(e))
        }
        Expr::Match { expr, arms } => {
            expr_uses_exception(expr)
                || arms.iter().any(|a| {
                    a.guard.as_ref().map_or(false, |g| expr_uses_exception(g))
                        || expr_uses_exception(&a.body)
                })
        }
        Expr::Lambda { body, .. } => expr_uses_exception(body),
        Expr::NullCoalesce { option, default } => {
            expr_uses_exception(option) || expr_uses_exception(default)
        }
        Expr::Return(Some(e)) => expr_uses_exception(e),
        Expr::Return(None) | Expr::Break | Expr::Continue => false,
        Expr::SliceExpr { array, start, end } => {
            expr_uses_exception(array) || expr_uses_exception(start) || expr_uses_exception(end)
        }
        Expr::MapLiteral { entries } => {
            entries.iter().any(|(k, v)| expr_uses_exception(k) || expr_uses_exception(v))
        }
        // w61a：try/catch/finally。catch 类型提及 Exception/内建异常子类、任一
        // 子句体/资源/finally 使用异常，均视为「使用异常」，以便合成基类与子类。
        Expr::TryBlock {
            resources,
            body,
            catch_body,
            catch_type,
            catch_types,
            catch_clauses,
            finally_body,
            ..
        } => {
            if body.iter().any(stmt_uses_exception)
                || resources.iter().any(|(_, e)| expr_uses_exception(e))
                || finally_body
                    .as_ref()
                    .map_or(false, |b| b.iter().any(stmt_uses_exception))
                || catch_body.iter().any(stmt_uses_exception)
            {
                return true;
            }
            if catch_type.as_ref().map_or(false, type_uses_exception)
                || catch_types.iter().any(type_uses_exception)
            {
                return true;
            }
            catch_clauses.iter().any(|c| {
                c.types.iter().any(type_uses_exception)
                    || c.body.iter().any(stmt_uses_exception)
            })
        }
        Expr::Spawn { body } => body.iter().any(stmt_uses_exception),
        Expr::Synchronized { lock, body } => {
            expr_uses_exception(lock) || body.iter().any(stmt_uses_exception)
        }
        Expr::TrailingClosure { callee, args, closure } => {
            expr_uses_exception(callee) || args.iter().any(expr_uses_exception) || expr_uses_exception(closure)
        }
        Expr::Invoke { callee, args, named_args } => {
            expr_uses_exception(callee)
                || args.iter().any(expr_uses_exception)
                || named_args.iter().any(|(_, a)| expr_uses_exception(a))
        }
        Expr::Macro { args, .. } => args.iter().any(expr_uses_exception),
        Expr::Interpolate(parts) => parts.iter().any(|p| match p {
            crate::ast::InterpolatePart::Expr(e) => expr_uses_exception(e),
            _ => false,
        }),
        _ => false,
    }
}

/// w61a：内建异常子类名（合成类，父类 Exception，独立 type-id）。
pub(crate) const BUILTIN_EXCEPTION_SUBTYPES: &[&str] = &[
    "OverflowException",
    "IndexOutOfBoundsException",
    "ArithmeticException",
    "NegativeArraySizeException",
    "ConcurrentModificationException",
    // w62c：std.convert parse 非法/溢出抛出的异常子类
    "IllegalArgumentException",
    // w69b（D1）：Option.getOrThrow() 在 None 上抛出的异常子类
    "NoneValueException",
];

/// b146c：合成异常类的 `toString()` 方法体 AST。
///
/// cjc 1.0.5 实测（std.core `Exception`）：
/// - `Exception("m").toString()` → `"Exception: m"`；
/// - 空 message（`Exception("")`）→ `"Exception"`（无冒号/空格）；
/// - 自定义子类未覆写时继承基类实现（前缀仍是 `Exception`）；
/// - 内建子类（`OverflowException` 等）各自以自己的类名为前缀
///   （`OverflowException: m`），空 message 时仅类名。
///
/// 方法体：`if (message.size == 0) { return "<name>" }
///          return "<name>: " + message`
fn exception_to_string_method(class_name: &str) -> crate::ast::ClassMethod {
    use crate::ast::{BinOp, ClassMethod, Expr, Function, Param, Stmt, Type, Visibility};
    let msg = || Expr::Field {
        object: Box::new(Expr::Var("this".to_string())),
        field: "message".to_string(),
    };
    let size = || Expr::Field {
        object: Box::new(msg()),
        field: "size".to_string(),
    };
    let func = Function {
        visibility: Visibility::Public,
        // 类方法的 lowered 名必须是 `Class.method`（parser 对源码成员做同样
        // 限定）；裸 `toString` 会被当作全局函数，导致 `Exception.toString`
        // 解析到用户类的同名覆写（b146c 实测）。
        name: format!("{}.toString", class_name),
        type_params: vec![],
        constraints: vec![],
        params: vec![Param {
            name: "this".to_string(),
            ty: Type::Struct(class_name.to_string(), vec![]),
            default: None,
            variadic: false,
            is_named: false,
            is_inout: false,
        }],
        return_type: Some(Type::String),
        throws: None,
        body: vec![
            Stmt::Expr(Expr::If {
                cond: Box::new(Expr::Binary {
                    op: BinOp::Eq,
                    left: Box::new(size()),
                    right: Box::new(Expr::Integer(0)),
                }),
                then_branch: Box::new(Expr::Block(
                    vec![Stmt::Return(Some(Expr::String(class_name.to_string())))],
                    None,
                )),
                else_branch: None,
            }),
            Stmt::Return(Some(Expr::Binary {
                op: BinOp::Add,
                left: Box::new(Expr::String(format!("{}: ", class_name))),
                right: Box::new(msg()),
            })),
        ],
        extern_import: None,
        is_const: false,
        is_unsafe: false,
        is_c_func: false,
        is_mut: false,
    };
    ClassMethod {
        override_: false,
        has_override_kw: false,
        is_static: false,
        is_open: true,
        is_abstract: false,
        has_body: true,
        is_prop_mut: false,
        is_const: false,
        func,
    }
}

/// b146c：合成异常类的 `init(message: String)`（写入继承来的 `message` 字段）。
/// 内建异常子类此前无构造函数，`OverflowException("ovf")` 的实参被丢弃，
/// `message` 恒为空指针（cjc：写入 message）。
fn exception_message_init() -> crate::ast::InitDef {
    use crate::ast::{AssignTarget, Expr, InitDef, Param, Stmt, Type, Visibility};
    InitDef {
        params: vec![Param {
            name: "message".to_string(),
            ty: Type::String,
            default: None,
            variadic: false,
            is_named: false,
            is_inout: false,
        }],
        body: vec![Stmt::Assign {
            target: AssignTarget::Field {
                object: "this".to_string(),
                field: "message".to_string(),
            },
            value: Expr::Var("message".to_string()),
        }],
        member_param_flags: vec![false],
        member_param_vis: vec![Visibility::Internal],
        member_param_mut: vec![false],
        is_const: false,
        visibility: Visibility::Public,
    }
}

/// w61a：合成内建异常子类。继承 Exception 的 `message` 字段
/// （offset 4，父类 RTTI 头占 4 字节）；仅用于运行期类型 id 与 catch 匹配。
pub(crate) fn synthetic_exception_subclass(name: &str) -> crate::ast::ClassDef {
    // w65c：cjc 的 OverflowException <: ArithmeticException（溢出属算术异常，
    // `catch (e: ArithmeticException)` 能捕获溢出）。其余子类直接挂 Exception。
    let parent = if name == "OverflowException" {
        "ArithmeticException"
    } else {
        "Exception"
    };
    crate::ast::ClassDef {
        decl_order: 0,
        visibility: crate::ast::Visibility::Public,
        name: name.to_string(),
        type_params: vec![],
        constraints: vec![],
        is_abstract: false,
        is_sealed: false,
        is_open: true,
        has_decl_attr: false,
        extends: Some(parent.to_string()),
        implements: vec![],
        supertype_args: vec![],
        fields: vec![],
        init: Some(exception_message_init()),
        inits: vec![exception_message_init()],
        deinit: None,
        static_init: None,
        methods: vec![exception_to_string_method(name)],
        primary_ctor_params: vec![],
        primary_ctor_member_flags: vec![],
    }
}

/// w58a：合成内建基类 `Exception`。
///
/// 布局：`Exception` 强制带 RTTI 头（offset 0 = 运行期类型 id，见 codegen 对
/// `Exception` 的 has_vtable 特判），字段 `message: String` 位于 offset 4。
/// `init(message: String)` 把 `message` 写入 `this.message`。子类
/// `class X <: Exception` 通过 `super(m)` 写入继承来的 message 字段。
pub(crate) fn synthetic_exception_class() -> crate::ast::ClassDef {
    use crate::ast::{AssignTarget, Expr, FieldDef, InitDef, Stmt, Visibility};
    let message_field = FieldDef {
        name: "message".to_string(),
        ty: Type::String,
        default: None,
        is_mut: false,
        is_static: false,
        decl_kw: true,
        is_const: false,
        visibility: Visibility::Public,
    };
    let init = InitDef {
        params: vec![Param {
            name: "message".to_string(),
            ty: Type::String,
            default: None,
            variadic: false,
            is_named: false,
            is_inout: false,
        }],
        body: vec![Stmt::Assign {
            target: AssignTarget::Field {
                object: "this".to_string(),
                field: "message".to_string(),
            },
            value: Expr::Var("message".to_string()),
        }],
        member_param_flags: vec![false],
        member_param_vis: vec![Visibility::Internal],
        member_param_mut: vec![false],
        is_const: false,
        visibility: Visibility::Public,
    };
    crate::ast::ClassDef {
        decl_order: 0,
        visibility: Visibility::Public,
        name: "Exception".to_string(),
        type_params: vec![],
        constraints: vec![],
        is_abstract: false,
        is_sealed: false,
        is_open: true,
        has_decl_attr: false,
        extends: None,
        implements: vec![],
        supertype_args: vec![],
        fields: vec![message_field],
        init: Some(init.clone()),
        inits: vec![init],
        deinit: None,
        static_init: None,
        methods: vec![exception_to_string_method("Exception")],
        primary_ctor_params: vec![],
        primary_ctor_member_flags: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{ClassDef, ClassMethod, Expr, FieldDef, Param, Stmt, Visibility};

    fn make_func(name: &str, params: Vec<Param>, body: Vec<Stmt>) -> Function {
        Function {
            is_unsafe: false,
            is_mut: false,
            is_c_func: false,
            is_const: false,
            name: name.to_string(),
            type_params: vec![],
            params,
            return_type: Some(Type::Int64),
            body,
            constraints: vec![],
            visibility: crate::ast::Visibility::Public,
            throws: None,
            extern_import: None,
        }
    }

    /// w81b（R10）：函数体/嵌套块语句现以 `if(!__exc_flag)` 守卫包裹（抛出后
    /// 函数级展开）。结构断言需取出被包裹的内层语句；非守卫语句原样返回。
    fn contains_exc_flag(e: &crate::chir::CHIRExpr) -> bool {
        use crate::chir::CHIRExprKind as K;
        match &e.kind {
            K::Global(n) => n == "__exc_flag",
            K::Unary { expr, .. } => contains_exc_flag(expr),
            K::Binary { left, right, .. } => contains_exc_flag(left) || contains_exc_flag(right),
            _ => false,
        }
    }

    fn unwrap_exc_guard(s: &crate::chir::CHIRStmt) -> &crate::chir::CHIRStmt {
        if let crate::chir::CHIRStmt::Expr(e) = s {
            if let crate::chir::CHIRExprKind::If { cond, then_block, .. } = &e.kind {
                if contains_exc_flag(cond) && then_block.stmts.len() == 1 {
                    return &then_block.stmts[0];
                }
            }
        }
        s
    }
    fn make_param(name: &str) -> Param {
        Param {
            name: name.to_string(),
            ty: Type::Int64,
            default: None,
            variadic: false,
            is_named: false,
            is_inout: false,
        }
    }

    fn make_program(functions: Vec<Function>) -> crate::ast::Program {
        crate::ast::Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            functions,
            structs: vec![],
            classes: vec![],
            enums: vec![],
            interfaces: vec![],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        }
    }

    #[test]
    fn test_lower_simple_function() {
        let func = make_func("test", vec![], vec![Stmt::Return(Some(Expr::Integer(42)))]);

        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();
        let class_extends_map = HashMap::new();
        let class_init_info: HashMap<String, (Vec<Param>, Vec<crate::ast::Stmt>)> = HashMap::new();

        let func_return_types = HashMap::new();
        let chir_func = lower_function(
            &func,
            &type_ctx,
            &GcTypeMap::default(),
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
            &class_extends_map,
            &class_init_info,
            &func_return_types,
            &HashMap::new(),
            &[],
            None,
            &HashMap::new(),
            &std::collections::HashSet::new(),
            None,
            0,
            &[],
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &ClassDispatchInfo::default(),
            &std::collections::HashSet::new(),
            crate::chir::lower_expr::OverflowMode::Normal,
            &HashMap::new(),
            &HashMap::new(),
            None,
        ).unwrap();

        assert_eq!(chir_func.name, "test");
        assert_eq!(chir_func.return_wasm_ty, wasm_encoder::ValType::I64);
    }

    #[test]
    fn test_lower_function_with_params() {
        let func = make_func(
            "add",
            vec![make_param("a"), make_param("b")],
            vec![Stmt::Return(Some(Expr::Binary {
                op: crate::ast::BinOp::Add,
                left: Box::new(Expr::Var("a".to_string())),
                right: Box::new(Expr::Var("b".to_string())),
            }))],
        );

        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();
        let class_extends_map = HashMap::new();
        let class_init_info: HashMap<String, (Vec<Param>, Vec<crate::ast::Stmt>)> = HashMap::new();

        let func_return_types = HashMap::new();
        let chir_func = lower_function(
            &func,
            &type_ctx,
            &GcTypeMap::default(),
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
            &class_extends_map,
            &class_init_info,
            &func_return_types,
            &HashMap::new(),
            &[],
            None,
            &HashMap::new(),
            &std::collections::HashSet::new(),
            None,
            0,
            &[],
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &ClassDispatchInfo::default(),
            &std::collections::HashSet::new(),
            crate::chir::lower_expr::OverflowMode::Normal,
            &HashMap::new(),
            &HashMap::new(),
            None,
        ).unwrap();

        assert_eq!(chir_func.params.len(), 2);
        assert_eq!(chir_func.params[0].name, "a");
        assert_eq!(chir_func.params[1].name, "b");
    }

    #[test]
    fn w118b_sibling_local_funcs_both_lowered() {
        let src = "main() {\n\
             let a = 1\n\
             if (a > 0) {\n\
             func f(x: Int64): Int64 { x + 1 }\n\
             println(f(a))\n\
             } else {\n\
             func f(x: Int64): Int64 { x - 1 }\n\
             println(f(a))\n\
             }\n\
             }\n";
        let program = crate::pipeline::parse_source_ast(src).expect("语法解析应成功");
        let chir = lower_program(&program).expect("lower 应成功");
        let names: Vec<&str> = chir
            .functions
            .iter()
            .filter(|f| f.name.starts_with("__localfn_") && f.name.contains("_f_"))
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(
            names.len(),
            2,
            "互斥分支的同名局部函数应各自合成独立函数: {:?}",
            names
        );
        assert_ne!(names[0], names[1], "两个合成函数应有不同名字");
    }

    #[test]
    fn test_lower_program() {
        let program = make_program(vec![
            make_func("main", vec![], vec![Stmt::Return(Some(Expr::Integer(0)))])
        ]);

        let chir_program = lower_program(&program).unwrap();

        assert_eq!(chir_program.functions.len(), 1);
        assert_eq!(chir_program.functions[0].name, "main");
    }

    #[test]
    fn test_lower_function_class_method() {
        // Class method with this param and class fields in context
        let this_param = Param {
            name: "this".to_string(),
            ty: Type::Struct("Counter".to_string(), vec![]),
            default: None,
            variadic: false,
            is_named: false,
            is_inout: false,
        };
        let func = make_func(
            "Counter.getN",
            vec![this_param],
            vec![Stmt::Return(Some(Expr::Field {
                object: Box::new(Expr::Var("this".to_string())),
                field: "n".to_string(),
            }))],
        );

        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let mut class_offsets = HashMap::new();
        class_offsets.insert("Counter".to_string(), [("n".to_string(), 8u32)].into_iter().collect());
        let mut class_field_info: HashMap<String, HashMap<String, (u32, Type)>> = HashMap::new();
        let mut info = HashMap::new();
        info.insert("n".to_string(), (8, Type::Int64));
        class_field_info.insert("Counter".to_string(), info);

        let class_extends_map = HashMap::new();
        let class_init_info: HashMap<String, (Vec<Param>, Vec<crate::ast::Stmt>)> = HashMap::new();
        let func_return_types = HashMap::new();
        let chir_func = lower_function(
            &func,
            &type_ctx,
            &GcTypeMap::default(),
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
            &class_extends_map,
            &class_init_info,
            &func_return_types,
            &HashMap::new(),
            &[],
            Some("Counter"),
            &HashMap::new(),
            &std::collections::HashSet::new(),
            None,
            0,
            &[],
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &ClassDispatchInfo::default(),
            &std::collections::HashSet::new(),
            crate::chir::lower_expr::OverflowMode::Normal,
            &HashMap::new(),
            &HashMap::new(),
            None,
        ).unwrap();

        assert_eq!(chir_func.name, "Counter.getN");
        assert_eq!(chir_func.params[0].name, "this");
    }

    #[test]
    fn test_lower_program_with_class() {
        let class_method_func = make_func(
            "Counter.inc",
            vec![Param {
                name: "this".to_string(),
                ty: Type::Struct("Counter".to_string(), vec![]),
                default: None,
                variadic: false,
                is_named: false,
                is_inout: false,
            }],
            vec![Stmt::Return(Some(Expr::Integer(1)))],
        );
        let class_def = ClassDef {
            decl_order: 0,
            visibility: Visibility::default(),
            name: "Counter".to_string(),
            type_params: vec![],
            constraints: vec![],
            is_abstract: false,
            is_sealed: false,
            is_open: false,
            has_decl_attr: false,
            extends: None,
            implements: vec![],
            supertype_args: vec![],
            fields: vec![FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                name: "n".to_string(),
                ty: Type::Int64,
                default: None,
                is_mut: true,
                decl_kw: true,
            }],
            init: None,
            deinit: None,
            static_init: None,
            methods: vec![ClassMethod {
                override_: false,
                has_override_kw: false,
                is_static: false,
                is_open: false,
                is_abstract: false,
                has_body: true,
                is_prop_mut: false,
                is_const: false,
                func: class_method_func,
            }],
            inits: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],
        };

        let program = crate::ast::Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            functions: vec![make_func("main", vec![], vec![Stmt::Return(Some(Expr::Integer(0)))])],
            structs: vec![],
            classes: vec![class_def],
            enums: vec![],
            interfaces: vec![],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };

        let chir_program = lower_program(&program).unwrap();
        assert_eq!(chir_program.functions.len(), 2); // main + Counter.inc
        assert!(chir_program.classes.len() == 1);
        assert_eq!(chir_program.classes[0].name, "Counter");
    }

    /// w57b：接口默认方法（有方法体）须降低为顶级函数 `I.f`（首参 this），
    /// 使实现类未覆写时 resolve_class_method 能解析到接口默认实现；仅声明无
    /// 方法体的接口方法不生成函数。
    #[test]
    fn test_lower_interface_default_method() {
        let mk_method = |name: &str, body: Option<Vec<Stmt>>| crate::ast::InterfaceMethod {
            name: name.to_string(),
            params: vec![],
            return_type: Some(Type::Int64),
            default_body: body,
            visibility: Visibility::Public,
            is_static: false,
            type_params: vec![],
            constraints: vec![],
            is_const: false,
            is_prop_mut: false,
            is_mut: false,
        };
        let iface = crate::ast::InterfaceDef {
            visibility: Visibility::Public,
            is_sealed: false,
            name: "I".to_string(),
            type_params: vec![],
            constraints: vec![],
            parents: vec![],
            parent_types: vec![],
            methods: vec![
                mk_method("f", Some(vec![Stmt::Return(Some(Expr::Integer(1)))])),
                mk_method("g", None),
            ],
            assoc_types: vec![],
        };
        let program = crate::ast::Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            functions: vec![make_func("main", vec![], vec![Stmt::Return(Some(Expr::Integer(0)))])],
            structs: vec![],
            classes: vec![],
            enums: vec![],
            interfaces: vec![iface],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        let chir = lower_program(&program).unwrap();
        let names: Vec<&str> = chir.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"I.f"), "接口默认方法应降低为 I.f, got {:?}", names);
        assert!(!names.contains(&"I.g"), "无方法体的接口方法不应生成函数, got {:?}", names);
        // 默认方法首参为 this
        let f = chir.functions.iter().find(|f| f.name == "I.f").unwrap();
        assert_eq!(f.params.first().map(|p| p.name.as_str()), Some("this"));
    }

    /// w56a：字段初始化器须前置到无参 init 体之前；static 字段读写降为全局槽。
    #[test]
    fn test_lower_class_field_init_and_static_global() {
        fn contains_global(block: &crate::chir::CHIRBlock, name: &str) -> bool {
            fn scan_expr(e: &crate::chir::CHIRExpr, name: &str) -> bool {
                match &e.kind {
                    crate::chir::CHIRExprKind::Global(n) => n == name,
                    crate::chir::CHIRExprKind::Call { args, .. }
                    | crate::chir::CHIRExprKind::ArrayLiteral { elements: args } => {
                        args.iter().any(|a| scan_expr(a, name))
                    }
                    crate::chir::CHIRExprKind::FieldGet { object, .. } => scan_expr(object, name),
                    _ => false,
                }
            }
            block.stmts.iter().any(|s| match unwrap_exc_guard(s) {
                crate::chir::CHIRStmt::Return(Some(e)) => scan_expr(e, name),
                crate::chir::CHIRStmt::Expr(e) => scan_expr(e, name),
                crate::chir::CHIRStmt::Let { value, .. } => scan_expr(value, name),
                crate::chir::CHIRStmt::Assign { value, .. } => scan_expr(value, name),
                _ => false,
            })
        }

        let get_func = make_func(
            "K.get",
            vec![],
            vec![Stmt::Return(Some(Expr::Var("cnt".to_string())))],
        );
        let class_def = ClassDef {
            decl_order: 0,
            visibility: Visibility::default(),
            name: "K".to_string(),
            type_params: vec![],
            constraints: vec![],
            is_abstract: false,
            is_sealed: false,
            is_open: false,
            has_decl_attr: false,
            extends: None,
            implements: vec![],
            supertype_args: vec![],
            fields: vec![
                FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                    name: "n".to_string(), ty: Type::Int64, default: Some(Expr::Integer(7)),
                    is_mut: true, decl_kw: true },
                FieldDef { is_const: false, is_static: true, visibility: crate::ast::Visibility::Public,
                    name: "cnt".to_string(), ty: Type::Int64, default: Some(Expr::Integer(0)),
                    is_mut: true, decl_kw: true },
            ],
            init: Some(crate::ast::InitDef {
                params: vec![], body: vec![],
                member_param_flags: vec![], member_param_vis: vec![], member_param_mut: vec![],
                is_const: false, visibility: Visibility::Internal,
            }),
            inits: vec![crate::ast::InitDef {
                params: vec![], body: vec![],
                member_param_flags: vec![], member_param_vis: vec![], member_param_mut: vec![],
                is_const: false, visibility: Visibility::Internal,
            }],
            deinit: None,
            static_init: None,
            methods: vec![ClassMethod {
                override_: false, has_override_kw: false, is_static: true, is_open: false,
                is_abstract: false, has_body: true, is_prop_mut: false, is_const: false,
                func: get_func,
            }],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],
        };
        let program = crate::ast::Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            functions: vec![make_func("main", vec![], vec![Stmt::Return(Some(Expr::Integer(0)))])],
            structs: vec![],
            classes: vec![class_def],
            enums: vec![],
            interfaces: vec![],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };
        let chir_program = lower_program(&program).unwrap();
        // 无参 init 体的首条语句应为字段初始化器 this.n = 7
        let init_fn = chir_program.functions.iter()
            .find(|f| f.name == "__K_init")
            .expect("应生成 __K_init");
        let first_is_field_init = init_fn.body.stmts.first().map_or(false, |s| {
            matches!(unwrap_exc_guard(s), crate::chir::CHIRStmt::Assign { value, .. }
                if matches!(value.kind, crate::chir::CHIRExprKind::Integer(7)))
        });
        assert!(first_is_field_init, "字段初始化器应前置到 init 体首: {:?}", init_fn.body.stmts.first());
        // 静态方法中无前缀读 cnt → 全局槽
        let get_fn = chir_program.functions.iter()
            .find(|f| f.name == "K.get")
            .expect("应生成 K.get");
        assert!(contains_global(&get_fn.body, "__static_K_cnt"), "static 读应降为全局槽");
    }

    #[test]
    fn test_lower_program_function_fails_reported() {
        // w88b：checked 模式下 lowering 失败必须如实上报原错误（不得静默降为空表，
        // 否则非法生成的 wasm 会被 conformance 的「编译成功即 pass」口径掩盖）。
        use crate::ast::AssignTarget;
        let bad_func = make_func(
            "bad",
            vec![],
            vec![Stmt::Assign {
                target: AssignTarget::Var("__nonexistent_var__".to_string()),
                value: Expr::Integer(0),
            }],
        );
        let program = make_program(vec![bad_func]);
        let err = lower_program(&program).expect_err("checked 模式应报 lowering 错误");
        assert!(
            err.contains("__nonexistent_var__"),
            "错误信息应包含原变量名: {}",
            err
        );
        assert!(err.contains("bad"), "错误信息应包含函数名: {}", err);
    }

    // ── w58b：局部函数 / 闭包 / 嵌套 λ 回归 ─────────────────────────────

    fn parse_and_lower(src: &str) -> crate::chir::CHIRProgram {
        let tokens: Vec<_> = crate::lexer::Lexer::new(src)
            .collect::<Result<Vec<_>, _>>()
            .expect("词法应成功");
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse_program().expect("语法应成功");
        lower_program(&program).expect("降低应成功")
    }

    #[test]
    fn test_block_body_lambda_returns_i64() {
        // D8：块体 λ `{ => let k = 2; k * 10 }` 末表达式须作为返回值（i64），
        // 不再退化为 Int32/0。
        let p = parse_and_lower(
            "main(): Int64 {\n let f = { =>\n  let k = 2\n  k * 10\n }\n return f()\n}",
        );
        let lam = p.functions.iter()
            .find(|f| f.name.starts_with("__lambda_"))
            .expect("应生成 __lambda_N 合成函数");
        assert_eq!(lam.return_ty, Type::Int64);
        assert_eq!(lam.return_wasm_ty, wasm_encoder::ValType::I64);
    }

    // ── w69a：闭包捕获函数值 / 循环变量 / this / throwing lambda ──────────

    /// 在 CHIR 块中递归查找满足谓词的表达式节点（覆盖嵌套块/If/While/Loop）。
    fn chir_block_has<F>(block: &crate::chir::CHIRBlock, pred: &F) -> bool
    where
        F: Fn(&crate::chir::CHIRExprKind) -> bool,
    {
        fn ex<F>(e: &crate::chir::CHIRExpr, pred: &F) -> bool
        where
            F: Fn(&crate::chir::CHIRExprKind) -> bool,
        {
            use crate::chir::CHIRExprKind;
            if pred(&e.kind) {
                return true;
            }
            match &e.kind {
                CHIRExprKind::Block(b) => blk(b, pred),
                CHIRExprKind::If { cond, then_block, else_block } => {
                    ex(cond, pred) || blk(then_block, pred)
                        || else_block.as_ref().map_or(false, |b| blk(b, pred))
                }
                CHIRExprKind::Binary { left, right, .. } => ex(left, pred) || ex(right, pred),
                CHIRExprKind::Unary { expr, .. } | CHIRExprKind::Cast { expr, .. } => ex(expr, pred),
                CHIRExprKind::Call { args, .. }
                | CHIRExprKind::ArrayLiteral { elements: args } => args.iter().any(|a| ex(a, pred)),
                CHIRExprKind::CallIndirect { args, callee, .. } => {
                    ex(callee, pred) || args.iter().any(|a| ex(a, pred))
                }
                CHIRExprKind::FieldGet { object, .. } | CHIRExprKind::Load { ptr: object, .. } => {
                    ex(object, pred)
                }
                CHIRExprKind::Store { ptr, value, .. } => ex(ptr, pred) || ex(value, pred),
                _ => false,
            }
        }
        fn blk<F>(b: &crate::chir::CHIRBlock, pred: &F) -> bool
        where
            F: Fn(&crate::chir::CHIRExprKind) -> bool,
        {
            use crate::chir::CHIRStmt;
            b.stmts.iter().any(|s| match s {
                CHIRStmt::Let { value, .. } => ex(value, pred),
                CHIRStmt::Assign { target, value } => {
                    let target_hit = match target {
                        crate::chir::CHIRLValue::Global(n) => {
                            pred(&crate::chir::CHIRExprKind::Global(n.clone()))
                        }
                        _ => false,
                    };
                    target_hit || ex(value, pred)
                }
                CHIRStmt::Expr(e) | CHIRStmt::Return(Some(e)) => ex(e, pred),
                CHIRStmt::While { cond, body } => ex(cond, pred) || blk(body, pred),
                CHIRStmt::Loop { body } => blk(body, pred),
                _ => false,
            }) || b.result.as_ref().map_or(false, |e| ex(e, pred))
        }
        blk(block, pred)
    }

    #[test]
    fn test_try_body_lambda_is_emitted() {
        // D7：try 体内的 λ 此前从不发射（闭包 fn_idx 落 0 → 间接调用表首项 trap）。
        let p = parse_and_lower(
            "main(): Int64 {\n try {\n  let f = { => throw Exception(\"x\") }\n  f()\n } catch (e: Exception) {\n  println(\"c\")\n }\n return 0\n}",
        );
        let lams: Vec<_> = p.functions.iter()
            .filter(|f| f.name.starts_with("__lambda_"))
            .collect();
        assert_eq!(lams.len(), 1, "try 体内的 λ 应发射为合成函数");
        assert!(!lams[0].body.stmts.is_empty(), "λ 体不应为空占位");
        // λ 体内应含异常标志写入（throw 语义被保留）。
        assert!(
            chir_block_has(&lams[0].body, &|k| matches!(
                k, crate::chir::CHIRExprKind::Global(n) if n == "__exc_flag")),
            "λ 体内 throw 应写 __exc_flag"
        );
    }

    #[test]
    fn test_lambda_captures_function_valued_param() {
        // D3：`{ x => f(g(x)) }` 捕获函数值 f/g；捕获后体内应为 call_indirect，
        // 而非把 f/g 当未知全局（此前 λ 体降低失败 → 空占位 + trap）。
        let p = parse_and_lower(
            "func compose(f: (Int64) -> Int64, g: (Int64) -> Int64): (Int64) -> Int64 {\n return { x: Int64 => f(g(x)) }\n}\nmain(): Int64 {\n let d = { x: Int64 => x * 2 }\n let c = compose(d, d)\n return c(3)\n}",
        );
        let lam = p.functions.iter()
            .filter(|f| f.name.starts_with("__lambda_"))
            .find(|f| f.params.len() == 2)
            .expect("compose 的 λ 合成函数（__env + x）");
        assert!(!lam.body.stmts.is_empty(), "λ 体不应为空");
        assert!(
            chir_block_has(&lam.body, &|k| matches!(k, crate::chir::CHIRExprKind::CallIndirect { .. })),
            "捕获函数值后 f(g(x)) 应降为 call_indirect"
        );
    }

    #[test]
    fn test_lambda_in_method_captures_this() {
        // D5：实例方法内 λ 捕获 this；闭包对象 16 字节（this 占首槽），
        // λ 体内裸字段 `n` 解析为 this.n（FieldGet）而非未知全局。
        let p = parse_and_lower(
            "class C {\n var n: Int64 = 0\n public func inc(): Int64 {\n  n = n + 1\n  return n\n }\n public func mk(): () -> Int64 {\n  return { => n }\n }\n}\nmain(): Int64 {\n return 0\n}",
        );
        let lam = p.functions.iter()
            .find(|f| f.name.starts_with("__lambda_"))
            .expect("应生成 λ 合成函数");
        assert!(!lam.body.stmts.is_empty(), "λ 体不应为空");
        assert!(
            chir_block_has(&lam.body, &|k| matches!(k, crate::chir::CHIRExprKind::FieldGet { .. })),
            "λ 体内裸字段 n 应解析为 this.n 字段访问"
        );
        // mk 中的闭包分配大小 16 = [fn_idx:i32][pad] + this 槽。
        let mk = p.functions.iter().find(|f| f.name == "C.mk").expect("C.mk 存在");
        assert!(
            chir_block_has(&mk.body, &|k| matches!(
                k, crate::chir::CHIRExprKind::Call { args, .. }
                    if args.iter().any(|a| matches!(
                        &a.kind, crate::chir::CHIRExprKind::Integer(16))))),
            "捕获 this 的闭包对象应为 16 字节"
        );
    }

    #[test]
    fn test_loop_var_capture_lambda_is_i64() {
        // D4：`for (i in 0..3) { { => i } }` —— 捕获的循环变量为 Int64，
        // 与创建点（i64 store）一致（此前 λ 端按 Int32 → call_indirect 失配）。
        let p = parse_and_lower(
            "main(): Int64 {\n for (i in 0..3) {\n  let g = { => i }\n }\n return 0\n}",
        );
        let lam = p.functions.iter()
            .find(|f| f.name.starts_with("__lambda_"))
            .expect("应生成 λ 合成函数");
        assert_eq!(lam.return_ty, Type::Int64);
        assert_eq!(lam.return_wasm_ty, wasm_encoder::ValType::I64);
    }

    #[test]
    fn test_local_func_lowers_to_closure_abi_with_capture() {
        // D5：局部函数捕获外层参数 → 合成函数首参为 __env，并把捕获值入槽。
        let p = parse_and_lower(
            "func outer(n: Int64): Int64 {\n func twice(): Int64 {\n  return n * 2\n }\n return twice() + n\n}\nmain(): Int64 {\n return outer(7)\n}",
        );
        let lf = p.functions.iter()
            .find(|f| f.name.starts_with("__localfn_"))
            .expect("应生成 __localfn_* 合成函数");
        assert_eq!(lf.params.first().map(|p| p.name.as_str()), Some("__env"));
        assert_eq!(lf.params.first().map(|p| p.wasm_ty), Some(wasm_encoder::ValType::I32));
        // 捕获序言：函数体以从 __env 载入捕获的 Let 开头。
        assert!(matches!(lf.body.stmts.first().map(|s| unwrap_exc_guard(s)), Some(crate::chir::CHIRStmt::Let { .. })));
        // 外层 outer 中应有闭包构造（Let 绑定值是一个 Block）。
        let outer = p.functions.iter().find(|f| f.name == "outer").expect("outer 存在");
        let has_closure_let = outer.body.stmts.iter().any(|s| matches!(
            unwrap_exc_guard(s),
            crate::chir::CHIRStmt::Let { value, .. }
                if matches!(value.kind, crate::chir::CHIRExprKind::Block(_))
        ));
        assert!(has_closure_let, "外层应有闭包对象构造语句");
    }

    #[test]
    fn test_recursive_local_func_gets_env_and_declared_param() {
        // D4：递归局部函数提升为 (__env, x) -> ret 的合成函数（自递归经 self 槽）。
        let p = parse_and_lower(
            "func outer(n: Int64): Int64 {\n func fact(x: Int64): Int64 {\n  if (x <= 1) {\n   return 1\n  }\n  return x * fact(x - 1)\n }\n return fact(n)\n}\nmain(): Int64 {\n return outer(5)\n}",
        );
        let lf = p.functions.iter()
            .find(|f| f.name.starts_with("__localfn_"))
            .expect("应生成 __localfn_* 合成函数");
        assert_eq!(lf.params.len(), 2, "__env + 声明形参 x");
        assert_eq!(lf.params[0].name, "__env");
        assert_eq!(lf.params[1].name, "x");
    }

    #[test]
    fn test_w62a_default_init_runs_field_initializers() {
        // w62a/D3：类未声明 init 时，合成默认无参构造执行字段初始化器
        // （此前该类走 StructNew 零初始化，字段初始化器整体丢失）。
        let p = parse_and_lower(
            "class E {\n var x: Int64 = 42\n var s: String = \"hi\"\n}\nmain(): Int64 {\n let e = E()\n return e.x\n}",
        );
        let init = p.functions.iter()
            .find(|f| f.name == "__E_init")
            .expect("无 init 的类应合成 __E_init");
        assert_eq!(init.body.stmts.len(), 2, "两字段各一条初始化赋值");
        match unwrap_exc_guard(&init.body.stmts[0]) {
            crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Field { .. }, value } => {
                assert!(matches!(value.kind, crate::chir::CHIRExprKind::Integer(42)));
            }
            other => panic!("首条应为字段初始化赋值，实际 {:?}", other),
        }
    }

    #[test]
    fn test_w62a_top_level_globals_init() {
        // w62a/D6：顶层 let/const 非字面量初始化器 → 全局槽；w201a 起每个
        // 顶层声明生成独立初始化单元 `__init_global_{声明序号}`，由 codegen
        // 按声明序与类型静态初始化交错调用。
        let p = parse_and_lower(
            "const A = 7\nconst B = A + 1\nlet g4 = 5 * 2\nlet gs = \"hi\"\nmain(): Int64 {\n return B + g4\n}",
        );
        let names: Vec<&str> = p.globals.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, vec!["A", "B", "g4", "gs"], "顶层绑定按声明序生成全局槽");
        // 无注解顶层绑定按初始化表达式推断槽类型（String 不再占位为 Int64）。
        assert_eq!(p.globals[3].ty, Type::String);
        // 逐声明初始化单元按声明序号命名并各含一条赋值。
        let mut units: Vec<(&str, &crate::chir::CHIRFunction)> = p
            .functions
            .iter()
            .filter(|f| f.name.starts_with("__init_global_"))
            .map(|f| (f.name.as_str(), f))
            .collect();
        units.sort_by_key(|(n, _)| {
            n.strip_prefix("__init_global_")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(usize::MAX)
        });
        assert_eq!(units.len(), 4, "四条顶层声明各生成一个初始化单元");
        let mut seen = Vec::new();
        for (_, u) in &units {
            assert_eq!(u.body.stmts.len(), 1, "单声明单元含一条赋值");
            match unwrap_exc_guard(&u.body.stmts[0]) {
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Global(n), value,
                } => {
                    seen.push(n.clone());
                    if n == "__global_B" {
                        // 非字面量初始化器必须保序求值（A + 1）
                        assert!(matches!(value.kind, crate::chir::CHIRExprKind::Binary { .. }));
                    }
                }
                other => panic!("应为全局槽赋值，实际 {:?}", other),
            }
        }
        assert_eq!(seen, vec!["__global_A", "__global_B", "__global_g4", "__global_gs"]);
    }

    #[test]
    fn test_w201a_global_init_unit_orders_by_decl_order() {
        // w201a：顶层绑定初始化单元按 parser 记录的声明序号命名/排序（供 main
        // 序言与类型静态初始化交错）。`let a, b = ...` 元组绑定共享同一单元。
        let p = parse_and_lower(
            "let (a, b) = (1, 2)\nvar x = a + b\nmain(): Int64 {\n return x\n}",
        );
        let mut units: Vec<(usize, usize)> = p
            .functions
            .iter()
            .filter_map(|f| {
                f.name.strip_prefix("__init_global_").and_then(|s| {
                    s.parse::<usize>().ok().map(|o| (o, f.body.stmts.len()))
                })
            })
            .collect();
        units.sort();
        // 第一个单元对应 `let a, b = (1, 2)`（两条赋值，同一序号）；第二个
        // 对应 `var x = a + b`（一条赋值），序号更大。
        assert_eq!(units.len(), 2, "元组绑定合并为一个单元、var 单独一个单元");
        assert_eq!(units[0].1, 2, "元组绑定在同一单元内产生两条全局赋值");
        assert_eq!(units[1].1, 1);
        assert!(units[0].0 < units[1].0, "单元序号按声明序递增");
    }

    #[test]
    fn test_w62a_static_field_init_calls_static_method() {
        // w62a/D5：static 字段初始化器中的无前缀静态方法调用需按当前静态类
        // 补全方法前缀（此前解析失败，调用被丢弃）。
        let p = parse_and_lower(
            "class A {\n static var x: Int64 = initX()\n static func initX(): Int64 {\n  return 5\n }\n}\nmain(): Int64 {\n return A.x\n}",
        );
        let f = p.functions.iter()
            .find(|f| f.name == "A.__static_fields_init")
            .expect("static 字段初始化函数应存在");
        // w79a（D4）：初始化器为可能抛出的调用，赋值被包进「无挂起异常才写回」的
        // 守卫块（Block[Let tmp=call, If(__exc_flag==0){ Assign }]）。取出内层赋值。
        let first = unwrap_exc_guard(&f.body.stmts[0]);
        let assign = match first {
            crate::chir::CHIRStmt::Expr(e) => match &e.kind {
                crate::chir::CHIRExprKind::Block(b) => {
                    if let Some(crate::chir::CHIRStmt::Let { value, .. }) = b.stmts.first() {
                        assert!(
                            matches!(value.kind, crate::chir::CHIRExprKind::Call { .. }),
                            "初始化器应降为 initX() 调用，实际 {:?}", value.kind
                        );
                    }
                    match b.stmts.get(1) {
                    Some(crate::chir::CHIRStmt::Expr(ife)) => match &ife.kind {
                        crate::chir::CHIRExprKind::If { then_block, .. } if !then_block.stmts.is_empty() => {
                            &then_block.stmts[0]
                        }
                        _ => panic!("守卫块应为 If，实际 {:?}", ife.kind),
                    },
                    _ => panic!("守卫块第二条应为 If，实际 {:?}", b.stmts),
                    }
                },
                _ => panic!("应为赋值守卫块，实际 {:?}", e.kind),
            },
            other => other,
        };
        match assign {
            crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Global(g), value,
            } => {
                assert_eq!(g, "__static_A_x");
                assert!(
                    matches!(value.kind, crate::chir::CHIRExprKind::Local(_)),
                    "守卫块内的赋值应读回临时局部，实际 {:?}", value.kind
                );
            }
            other => panic!("应为 static 字段赋值，实际 {:?}", other),
        }
    }

    #[test]
    fn test_w104a_struct_static_field_init_generated() {
        // w104a：struct 的 static 字段初始化器应生成 `S.__static_fields_init`，
        // 并按 `S.bump = <default>` 写入模块级全局槽 `__static_S_bump`；`S.bump`
        // 读取解析为同一全局槽。此前仅 class 生成初始化器/全局槽，struct 的
        // static 字段读得 wasm 全局零值（b103_p15 静默读 0 的根因）。
        let p = parse_and_lower(
            "struct S {\n static let bump: Int64 = 7\n var x: Int64\n init() { this.x = 0 }\n}\nmain() {\n println(S.bump)\n}",
        );
        let f = p.functions.iter()
            .find(|f| f.name == "S.__static_fields_init")
            .expect("struct static 字段初始化函数应存在");
        // 初始化器赋值被包进「无挂起异常才写回」的守卫块（与 class 路径一致）。
        let first = unwrap_exc_guard(&f.body.stmts[0]);
        match first {
            crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Global(g),
                value,
            } => {
                assert_eq!(g, "__static_S_bump");
                assert!(
                    matches!(value.kind, crate::chir::CHIRExprKind::Integer(7)),
                    "static 字段初值应为 7，实际 {:?}", value.kind
                );
            }
            other => panic!("应为 static 字段赋值，实际 {:?}", other),
        }
        // main 中 `S.bump` 读取应解析为同一全局槽（而非零值/字段偏移）。
        let main = p.functions.iter().find(|f| f.name == "main").expect("main 应存在");
        let dump = format!("{:?}", main.body);
        assert!(
            dump.contains("__static_S_bump"),
            "main 中 S.bump 应读取 __static_S_bump，实际函数体 {dump}"
        );
    }

    #[test]
    fn test_w105c_struct_static_init_synthesized_without_throw() {
        // w105c：struct 的 static init 体即使不含 throw 也应合成 `S.__static_init`
        // 并在启动序执行；体内裸引用静态字段按 S 的静态上下文降低到全局槽。
        let p = parse_and_lower(
            "struct S {\n static var x: Int64 = 0\n static init() { x = 9 }\n}\nmain() {\n println(S.x)\n}",
        );
        let f = p.functions.iter()
            .find(|f| f.name == "S.__static_init")
            .expect("非抛 struct static init 应合成为 S.__static_init");
        assert!(!f.body.stmts.is_empty(), "static init 体不应为空");
        let dump = format!("{:?}", f.body);
        assert!(
            dump.contains("__static_S_x"),
            "static init 中 `x = 9` 应写入全局槽 __static_S_x，实际 {dump}"
        );
        assert!(
            dump.contains("Integer(9)"),
            "static init 应写入 9，实际 {dump}"
        );
    }

    #[test]
    fn test_w105c_struct_static_field_excluded_from_instance_layout() {
        // w105c：struct static 字段不占实例布局——a@0、b@8（旧布局 b@16）。
        let p = parse_and_lower(
            "struct S {\n var a: Int64 = 1\n static var tag: Int64 = 2\n var b: Int64 = 3\n}\nmain() {\n let s = S()\n println(s.b)\n}",
        );
        let main = p.functions.iter().find(|f| f.name == "main").expect("main 应存在");
        let dump = format!("{:?}", main.body);
        assert!(
            dump.contains("offset: 8"),
            "实例字段 b 应位于偏移 8（static 字段不占槽），实际 {dump}"
        );
        assert!(
            !dump.contains("offset: 16"),
            "实例字段不应因 static 字段后移到偏移 16，实际 {dump}"
        );
    }

    #[test]
    fn test_w106a_struct_static_func_static_field_global() {
        // w106a：struct 的常规 static 方法体内裸引用 static 字段须解析为模块级
        // 全局槽 `__static_<S>_<field>`（此前 lowering 报「变量未定义: slot」，
        // 因 struct static 方法未登记到该 struct 的静态上下文）。
        let p = parse_and_lower(
            "struct Store {\n static var count: Int64 = 0\n static var slot: Int64 = 0\n static func put(v: Int64) {\n slot = v\n count = count + 1\n }\n}\nmain() {\n Store.put(3)\n println(Store.count)\n}",
        );
        let put = p
            .functions
            .iter()
            .find(|f| f.name == "Store.put")
            .expect("Store.put 应存在");
        let dump = format!("{:?}", put.body);
        assert!(
            dump.contains("__static_Store_slot"),
            "static 字段 slot 应降为全局槽，实际 {dump}"
        );
        assert!(
            dump.contains("__static_Store_count"),
            "static 字段 count 应降为全局槽，实际 {dump}"
        );
    }

    #[test]
    fn test_nested_lambda_captures_outer_param() {
        // D13：嵌套 λ 捕获外层 λ 形参 —— 内层 λ 合成函数的捕获列表应含 i。
        let p = parse_and_lower(
            "main(): Int64 {\n let a = Array<Array<Int64>>(3, { i: Int64 => Array<Int64>(3, { j: Int64 => i * 3 + j }) })\n return a[1][2]\n}",
        );
        let lambdas: Vec<_> = p.functions.iter()
            .filter(|f| f.name.starts_with("__lambda_"))
            .collect();
        assert!(lambdas.len() >= 2, "应生成外层与内层两个 λ 合成函数");
        // 内层 λ 需把外层形参 i 作为捕获（env 序言不应为空）。
        let inner_has_prologue = lambdas.iter().any(|f| {
            f.params.len() == 2
                && f.body.stmts.first().map(|s| matches!(s, crate::chir::CHIRStmt::Let { .. })).unwrap_or(false)
        });
        assert!(inner_has_prologue, "内层 λ 应从 __env 载入捕获 i");
    }

    #[test]
    fn test_w67a_generic_struct_iface_instantiation() {
        // D10：泛型 struct 实现接口 → 单态化 `Wrap$Int64.get/size`，且以
        // `Wrap<Int64>` 实参调用的泛型 `apply<T>(c: Container<T>, …)` 推断特化为
        // `apply$Int64`（此前因 `Wrap ≠ Container` 未特化，接口调用退化 Nop）。
        // 与本测试同源的结构体/接口在 lowering 中登记到 struct_impls，供接口
        // 方法调用静态解析（结构体无 RTTI 头，无法运行期 type-id 派发）。
        let src = "interface Container<T> {\n func get(): T\n func size(): Int64\n}\n\
             struct Wrap<T> <: Container<T> {\n var v: T\n init(v: T) { this.v = v }\n public func get(): T { return v }\n public func size(): Int64 { return 1 }\n}\n\
             func apply<T>(c: Container<T>, f: (T) -> Int64): Int64 { return f(c.get()) }\n\
             main(): Int64 {\n let w = Wrap<Int64>(7)\n println(apply(w, { x: Int64 => x * 2 }))\n return 0\n}";
        let tokens: Vec<_> = crate::lexer::Lexer::new(src)
            .collect::<Result<Vec<_>, _>>()
            .expect("词法应成功");
        let mut parser = crate::parser::Parser::new(tokens);
        let mut program = parser.parse_program().expect("语法应成功");
        crate::monomorph::monomorphize_program(&mut program);
        let p = lower_program(&program).expect("降低应成功");
        let names: Vec<&str> = p.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"Wrap$Int64.get"), "泛型 struct 方法应单态化: {names:?}");
        assert!(names.contains(&"Wrap$Int64.size"), "泛型 struct 方法应单态化: {names:?}");
        assert!(names.contains(&"apply$Int64"), "泛型 apply 应推断特化为 apply$Int64: {names:?}");
    }

    #[test]
    fn test_w74d_struct_rtti_names() {
        // w74d：直接实现接口的 struct（含单态化实例名）进入 RTTI 头集合；
        // 未实现接口的 struct 不进入。确定性排序。
        let src = "interface I { func f(): Int64 }\n\
             struct A <: I { let x: Int64\n init(x: Int64) { this.x = x }\n public func f(): Int64 { return x } }\n\
             struct B { let y: Int64\n init(y: Int64) { this.y = y } }\n\
             struct W<T> <: I { let v: T\n init(v: T) { this.v = v }\n public func f(): Int64 { return 1 } }\n\
             main(): Int64 {\n let w = W<Int64>(7)\n println(w.f())\n return 0\n}";
        let tokens: Vec<_> = crate::lexer::Lexer::new(src)
            .collect::<Result<Vec<_>, _>>()
            .expect("词法应成功");
        let mut parser = crate::parser::Parser::new(tokens);
        let mut program = parser.parse_program().expect("语法应成功");
        crate::monomorph::monomorphize_program(&mut program);
        let names = struct_rtti_names(&program.structs);
        assert!(names.contains(&"A".to_string()), "A 应带 RTTI 头: {names:?}");
        assert!(names.contains(&"W$Int64".to_string()), "W$Int64 应带 RTTI 头: {names:?}");
        assert!(!names.contains(&"B".to_string()), "B 未实现接口，不应带 RTTI 头: {names:?}");
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "RTTI 名集合应确定性排序");
    }

    #[test]
    fn test_w105b_enum_default_iface_mixed_dispatch() {
        // w105b：接口同时由 struct（覆写 f）与无载荷 enum（复用默认 f）实现时，
        // 枚举值以内联判别值（i32）表示、struct 实例是堆指针；派发须在 type-id 链
        // 之前以 `receiver < 128` 先分流枚举值到枚举实现（I.f），否则枚举值被当作
        // struct 指针调用覆写者 S.f、读错字段（d03 打印 0）。
        let src = "interface I {\n func f(): Int64 { return 100 }\n}\n\
             enum E <: I {\n | Red\n | Blue\n }\n\
             struct S <: I {\n let s: Int64\n init(s: Int64) { this.s = s }\n public func f(): Int64 { return s }\n }\n\
             main(): Int64 {\n let a: I = E.Red\n let b: I = S(7)\n return a.f() + b.f()\n}";
        let p = parse_and_lower(src);
        const IMPORT_OFFSET: usize = 4;
        let idx_of = |n: &str| {
            p.functions
                .iter()
                .position(|f| f.name == n)
                .map(|i| i + IMPORT_OFFSET)
                .unwrap_or_else(|| panic!("缺少函数 {n}"))
        };
        let if_f = idx_of("I.f");
        let s_f = idx_of("S.f");
        let main = p.functions.iter().find(|f| f.name == "main").expect("main 应存在");
        let dbg = format!("{:?}", main.body);
        assert!(
            dbg.contains(&format!("func_idx: {}", if_f)),
            "枚举实现应派发到接口默认方法 I.f(func_idx={if_f})"
        );
        assert!(
            dbg.contains(&format!("func_idx: {}", s_f)),
            "struct 覆写者候选应保留 S.f(func_idx={s_f})"
        );
        assert!(
            dbg.contains("Lt"),
            "应以 `receiver < 128` 判别无载荷枚举值（首分枚举分支）: {dbg}"
        );
    }

    #[test]
    fn test_w106b_struct_enum_iface_double_dispatch() {
        // w106b：接口同时由 struct 与无载荷 enum 实现且二者都覆写方法时，候选集
        // 须同时保留 S.val 与 E.val，并以 `receiver < 128` 分流枚举值；不得因
        // struct 单一候选把枚举值静态直派到 S.val（b106_d1：误读为 struct 字段）。
        let src = "interface I {\n func val(): Int64\n}\n\
             struct S <: I {\n let n: Int64\n init(n: Int64) { this.n = n }\n public func val(): Int64 { return n }\n }\n\
             enum E <: I {\n | A\n | B\n public func val(): Int64 { match (this) { case A => 10 case B => 20 } }\n }\n\
             main(): Int64 {\n let x: I = E.B\n let y: I = S(7)\n return x.val() + y.val()\n}";
        let p = parse_and_lower(src);
        const IMPORT_OFFSET: usize = 4;
        let idx_of = |n: &str| {
            p.functions
                .iter()
                .position(|f| f.name == n)
                .map(|i| i + IMPORT_OFFSET)
                .unwrap_or_else(|| panic!("缺少函数 {n}"))
        };
        let s_val = idx_of("S.val");
        let e_val = idx_of("E.val");
        let main = p.functions.iter().find(|f| f.name == "main").expect("main 应存在");
        let dbg = format!("{:?}", main.body);
        assert!(
            dbg.contains(&format!("func_idx: {}", e_val)),
            "枚举侧实现 E.val(func_idx={e_val}) 应在派发候选集内: {dbg}"
        );
        assert!(
            dbg.contains(&format!("func_idx: {}", s_val)),
            "struct 侧实现 S.val(func_idx={s_val}) 应在派发候选集内: {dbg}"
        );
        assert!(dbg.contains("Lt"), "应以 `receiver < 128` 分流无载荷枚举值: {dbg}");
    }

    #[test]
    fn test_w106b_payload_enum_iface_mixed_dispatch() {
        // w106b：带载荷枚举值是指向 [判别值@0][载荷@4] 的堆指针，不会落入
        // `receiver < 128`；候选集此前把带载荷枚举整体排除，`distinct` 塌缩为
        // struct 单实现后静态直派到 S.val。修复后按 `load(receiver+0) < 128`
        // 兜底分流到 E.val。
        let src = "interface I {\n func val(): Int64\n}\n\
             struct S <: I {\n let n: Int64\n init(n: Int64) { this.n = n }\n public func val(): Int64 { return n + 1000 }\n }\n\
             enum E <: I {\n | A(Int64)\n | B(Int64)\n public func val(): Int64 { match (this) { case A(v) => v case B(v) => v * 10 } }\n }\n\
             main(): Int64 {\n let x: I = E.B(20)\n let y: I = S(7)\n return x.val() + y.val()\n}";
        let p = parse_and_lower(src);
        const IMPORT_OFFSET: usize = 4;
        let idx_of = |n: &str| {
            p.functions
                .iter()
                .position(|f| f.name == n)
                .map(|i| i + IMPORT_OFFSET)
                .unwrap_or_else(|| panic!("缺少函数 {n}"))
        };
        let s_val = idx_of("S.val");
        let e_val = idx_of("E.val");
        let main = p.functions.iter().find(|f| f.name == "main").expect("main 应存在");
        let dbg = format!("{:?}", main.body);
        assert!(
            dbg.contains(&format!("func_idx: {}", e_val)),
            "带载荷枚举实现 E.val(func_idx={e_val}) 应进入派发候选集: {dbg}"
        );
        assert!(
            dbg.contains(&format!("func_idx: {}", s_val)),
            "struct 侧实现 S.val(func_idx={s_val}) 应保留: {dbg}"
        );
        assert!(dbg.contains("Lt"), "应按 head 判别值 `< 128` 兜底分流带载荷枚举值: {dbg}");
    }

    #[test]
    fn test_w103a_struct_iface_default_candidate() {
        // w103a：接口默认方法 + 多 struct 实现者。未覆写者 Sq 不产生自身方法，
        // 派发候选应回退解析到接口默认体 I.f；与覆写者 Rect.f 一起构成多候选
        // （按运行期 type-id if 链派发）。此前 Sq 无候选，唯一候选 Rect.f 被
        // 降为静态直调，Sq 值按 Rect 字段偏移读取（误派发）。
        let src = "interface I {\n func f(): Int64 { return 100 }\n}\n\
             struct Sq <: I {\n let s: Int64\n init(s: Int64) { this.s = s }\n }\n\
             struct Rect <: I {\n var w: Int64\n init(w: Int64) { this.w = w }\n public func f(): Int64 { return w }\n }\n\
             main(): Int64 {\n let a: I = Sq(7)\n let b: I = Rect(5)\n return a.f() + b.f()\n}";
        let p = parse_and_lower(src);
        // CHIR 的 func_idx 是 wasm 函数索引空间：前 4 个为 WASI 导入
        // （fd_write/proc_exit/clock_time_get/random_get），用户函数从 4 起，
        // 与 lower_program 中 `idx = import_offset + i` 一致。
        const IMPORT_OFFSET: usize = 4;
        let idx_of = |n: &str| {
            p.functions
                .iter()
                .position(|f| f.name == n)
                .map(|i| i + IMPORT_OFFSET)
                .unwrap_or_else(|| panic!("缺少函数 {n}"))
        };
        let if_f = idx_of("I.f");
        let rect_f = idx_of("Rect.f");
        let main = p.functions.iter().find(|f| f.name == "main").expect("main 应存在");
        let dbg = format!("{:?}", main.body);
        assert!(
            dbg.contains(&format!("func_idx: {}", if_f)),
            "Sq 的接口默认方法候选应解析到 I.f(func_idx={if_f})"
        );
        assert!(
            dbg.contains(&format!("func_idx: {}", rect_f)),
            "Rect 覆写者候选应保留 Rect.f(func_idx={rect_f})"
        );
        assert!(
            dbg.contains("If"),
            "多候选应生成 type-id if 链而非静态直调"
        );
    }

    #[test]
    fn test_w74d_struct_iface_field_offset_shift() {
        // w74d：实现接口的 struct 字段偏移整体 +4（RTTI 头）；未实现接口的
        // struct 保持从 0 起。
        let src = "interface I { func f(): Int64 }\n\
             struct A <: I { var x: Int64\n var y: Int64\n init(x: Int64, y: Int64) { this.x = x; this.y = y }\n public func f(): Int64 { return x + y } }\n\
             struct B { var x: Int64\n var y: Int64\n init(x: Int64, y: Int64) { this.x = x; this.y = y }\n public func g(): Int64 { return x + y } }\n\
             main(): Int64 { return A(1, 2).f() + B(3, 4).g() }";
        let p = parse_and_lower(src);
        let fa = p.functions.iter().find(|f| f.name == "A.f").expect("A.f 应存在");
        let dbg = format!("{:?}", fa);
        assert!(dbg.contains("offset: 4"), "A.x 偏移应为 4（RTTI 头）: {dbg}");
        assert!(dbg.contains("offset: 12"), "A.y 偏移应为 12（RTTI 头）: {dbg}");
        let fb = p.functions.iter().find(|f| f.name == "B.g").expect("B.g 应存在");
        let dbg_b = format!("{:?}", fb);
        assert!(dbg_b.contains("offset: 0"), "B.x 偏移应为 0（无 RTTI 头）: {dbg_b}");
        assert!(dbg_b.contains("offset: 8"), "B.y 偏移应为 8（无 RTTI 头）: {dbg_b}");
    }

    #[test]
    fn test_w102a_struct_init_body_synthesized() {
        // w102a：struct 的 init 体必须合成为 `__<S>_init` 构造函数。此前 struct
        // 构造一律落 StructNew（实参按字段声明序映射），init 体内的字面量/计算
        // RHS（`this.x = 42`、`this.r = a * 3`）被整体丢弃 → 字段静默归零。
        let src = "struct C1 { let x: Int64; init() { this.x = 42 } }\n\
             struct C2 { let q: Int64; let r: Int64; init(a: Int64) { this.q = a; this.r = a * 3 } }\n\
             struct C3 { let v: Int64 }\n\
             main(): Int64 { return C1().x + C2(5).r }";
        let p = parse_and_lower(src);
        let names: Vec<&str> = p.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"__C1_init"), "有 init 的 struct 应合成 __C1_init: {names:?}");
        assert!(names.contains(&"__C2_init"), "有 init 的 struct 应合成 __C2_init: {names:?}");
        assert!(
            !names.contains(&"__C3_init"),
            "无 init 且无字段默认值的 struct 不应合成构造: {names:?}"
        );
        let c1 = p.functions.iter().find(|f| f.name == "__C1_init").unwrap();
        let dbg1 = format!("{:?}", c1.body);
        assert!(dbg1.contains("Integer(42)"), "C1 init 体 this.x = 42 应保留: {dbg1}");
        let c2 = p.functions.iter().find(|f| f.name == "__C2_init").unwrap();
        let dbg2 = format!("{:?}", c2.body);
        assert!(dbg2.contains("Mul"), "C2 init 体 this.r = a * 3 应保留: {dbg2}");
        assert_eq!(c1.return_ty, Type::Struct("C1".to_string(), vec![]));
    }

    /// w81b（R4）：确定性回归 —— 泛型递归类 + HashMap 字段的 lowering 结果不得随
    /// HashMap 迭代序变化。同一源码在本进程内多次 lower，规范化 Debug（排序
    /// local_wasm_types）必须逐次一致。此前 get_field_offset 的按名回退会随哈希种子
    /// 在模板类与其单态化实例的字段偏移间漂移（m_lru3 的 prev/next 12/16↔16/20）。
    #[test]
    fn test_w81b_lower_deterministic_generic_recursive() {
        fn canon(p: &crate::chir::CHIRProgram) -> String {
            let mut s = String::new();
            for f in &p.functions {
                s.push_str(&f.name);
                s.push('\n');
                s.push_str(&format!("{:?}", f.body));
                let mut lw: Vec<(u32, String)> = f
                    .local_wasm_types
                    .iter()
                    .map(|(k, v)| (*k, format!("{:?}", v)))
                    .collect();
                lw.sort();
                s.push_str(&format!("{:?}", lw));
            }
            for c in &p.classes {
                s.push_str(&format!("{:?}", c));
            }
            for st in &p.structs {
                s.push_str(&format!("{:?}", st));
            }
            for e in &p.enums {
                s.push_str(&format!("{:?}", e));
            }
            for g in &p.globals {
                s.push_str(&format!("{:?}", g));
            }
            s
        }
        let src = "import std.collection.*\n\
class Node<K, V> {\n let key: K\n var value: V\n \
var prev: Option<Node<K, V>> = None\n var next: Option<Node<K, V>> = None\n \
init(k: K, v: V) { key = k\n value = v } }\n\
class Cache<K, V> where K <: Hashable & Equatable<K> {\n \
let map: HashMap<K, Node<K, V>>\n var head: Option<Node<K, V>> = None\n \
init() { map = HashMap<K, Node<K, V>>() }\n \
func touch(n: Node<K, V>): Unit { head = Some(n) }\n}\n\
main() {\n let c = Cache<String, Int64>()\n let n = Node<String, Int64>(\"a\", 1)\n c.touch(n)\n println(n.value)\n}";
        let base = canon(&parse_and_lower(src));
        for _ in 0..6 {
            let again = canon(&parse_and_lower(src));
            assert_eq!(base, again, "同一源码多次 lower 结果不一致（确定性回归）");
        }
    }

    // ── w93a：this() 委派默认参数 / 命名实参选择 ──

    fn w93a_param(name: &str, ty: Type, default: Option<Expr>) -> Param {
        Param {
            name: name.to_string(),
            ty,
            default,
            variadic: false,
            is_named: false,
            is_inout: false,
        }
    }

    fn w93a_init(params: Vec<Param>, body: Vec<Stmt>) -> crate::ast::InitDef {
        crate::ast::InitDef {
            params,
            body,
            member_param_flags: vec![],
            member_param_vis: vec![],
            member_param_mut: vec![],
            is_const: false,
            visibility: Visibility::Public,
        }
    }

    fn w93a_class(name: &str, inits: Vec<crate::ast::InitDef>) -> ClassDef {
        ClassDef {
            decl_order: 0,
            visibility: Visibility::default(),
            name: name.to_string(),
            type_params: vec![],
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
            methods: vec![],
            inits,
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],
        }
    }

    /// w93a(NF10)：位置实参少于目标形参表，但缺失形参有默认值——应选中该
    /// 目标 init（此前按 arity 精确匹配直接落选，委派落回原始 `this(...)`
    /// 的 Invoke 降低路径 → call_indirect 签名失配 trap）。
    #[test]
    fn test_w93a_select_ctor_init_fills_default_param() {
        let target = w93a_init(
            vec![
                w93a_param("a", Type::Int64, None),
                w93a_param("b", Type::Int64, Some(Expr::Integer(100))),
            ],
            vec![],
        );
        let zero = w93a_init(vec![], vec![]);
        let inits = vec![&target, &zero];
        let picked = select_ctor_init(&inits, &[Expr::Integer(5)], &[], &[])
            .expect("应选中带默认值的 init(a, b = 100)");
        assert!(std::ptr::eq(picked, &target));
    }

    /// w93a(NF10)：`this(s.size)`（s: String）应选中 `init(a: Int64, ...)`，
    /// 而不是 arity 精确但形参类型不匹配的 `init(s: String)`（自递归 trap）。
    #[test]
    fn test_w93a_select_ctor_init_uses_arg_static_type() {
        let int_init = w93a_init(
            vec![
                w93a_param("a", Type::Int64, None),
                w93a_param("b", Type::Int64, Some(Expr::Integer(100))),
            ],
            vec![],
        );
        let str_init = w93a_init(vec![w93a_param("s", Type::String, None)], vec![]);
        let inits = vec![&int_init, &str_init];
        let env = vec![w93a_param("s", Type::String, None)];
        let size_arg = Expr::Field {
            object: Box::new(Expr::Var("s".to_string())),
            field: "size".to_string(),
        };
        let picked = select_ctor_init(&inits, &[size_arg], &[], &env)
            .expect("s.size 为 Int64，应选中 init(a: Int64, b = 100)");
        assert!(std::ptr::eq(picked, &int_init));
    }

    /// w95b(NF16)：`this([10, 20])`（数组字面量实参）不得因「精确 arity」误选
    /// 1 参 `init(s: String)`；数组字面量按形状只匹配 Array/切片/类型参数形参，
    /// 应回落到带默认值的 `init(xs: Array<Int64>, ...)`。
    #[test]
    fn test_w95b_select_ctor_init_array_literal_skips_string_init() {
        let arr_ty = Type::Array(Box::new(Type::Int64));
        let target = w93a_init(
            vec![
                w93a_param("xs", arr_ty, None),
                w93a_param("n", Type::Int64, Some(Expr::Integer(2))),
                w93a_param("tag", Type::String, Some(Expr::String("n2".to_string()))),
            ],
            vec![],
        );
        let str_init = w93a_init(vec![w93a_param("s", Type::String, None)], vec![]);
        let inits = vec![&target, &str_init];
        let arr_arg = Expr::Array(vec![Expr::Integer(10), Expr::Integer(20)]);
        let picked = select_ctor_init(&inits, &[arr_arg], &[], &[])
            .expect("数组字面量实参应选中 init(xs: Array<Int64>, ...)");
        assert!(
            std::ptr::eq(picked, &target),
            "数组字面量不得匹配 init(s: String)"
        );
        // 形状过滤的单点断言：数组字面量对 String 形参不匹配，对 Array 形参匹配。
        assert!(!ctor_arg_might_match(
            &Expr::Array(vec![Expr::Integer(1)]),
            &Type::String,
            &[]
        ));
        assert!(ctor_arg_might_match(
            &Expr::Array(vec![Expr::Integer(1)]),
            &Type::Array(Box::new(Type::Int64)),
            &[]
        ));
    }

    /// w93a(NF10)：命名实参委派 `this(5, b: 200)` 展开为对目标 tail 的直接调用，
    /// 并原样保留命名实参（由调用点补齐/重排）。
    #[test]
    fn test_w93a_ctor_expand_named_delegation() {
        let target = w93a_init(
            vec![
                w93a_param("a", Type::Int64, None),
                w93a_param("b", Type::Int64, Some(Expr::Integer(100))),
            ],
            vec![],
        );
        let delegating = w93a_init(
            vec![],
            vec![Stmt::Expr(Expr::Call {
                name: "this".to_string(),
                type_args: None,
                args: vec![Expr::Integer(5)],
                named_args: vec![("b".to_string(), Expr::Integer(200))],
            })],
        );
        let c = w93a_class("C", vec![target, delegating]);
        let mut by_name: HashMap<&str, &ClassDef> = HashMap::new();
        by_name.insert("C", &c);
        let model: std::collections::HashSet<String> =
            ["C".to_string()].into_iter().collect();
        let out = ctor_expand_body("C", 1, &c.inits[1].body, &by_name, &model)
            .expect("命名实参委派应可展开");

        let expected_key = ctor_variant_key(
            "C",
            "tail",
            0,
            &[ctor_this_param("C"), w93a_param("a", Type::Int64, None),
              w93a_param("b", Type::Int64, Some(Expr::Integer(100)))],
        );
        let found = out.iter().find_map(|s| match s {
            Stmt::Expr(Expr::Call { name, args, named_args, .. }) => {
                Some((name.clone(), args.len(), named_args.clone()))
            }
            _ => None,
        });
        let (name, nargs, named) = found.expect("应生成委派调用语句");
        assert_eq!(name, expected_key, "委派目标应为 init(a,b) 的 __ctor_tail");
        assert_eq!(nargs, 2, "this + 位置实参 5");
        assert_eq!(named.len(), 1, "命名实参 b 应保留");
        assert_eq!(named[0].0, "b");
    }

    /// b137a：struct 的 `this(...)` 委派展开为对目标重载 tail 的直接调用
    /// （此前保留为 `this` 的 Invoke → call_indirect，运行期 trap）。
    #[test]
    fn test_b137a_struct_ctor_expand_direct_tail_call() {
        let target = w93a_init(
            vec![w93a_param("x", Type::Int64, None)],
            vec![Stmt::Assign {
                target: crate::ast::AssignTarget::Field {
                    object: "this".to_string(),
                    field: "a".to_string(),
                },
                value: Expr::Var("x".to_string()),
            }],
        );
        let delegating = w93a_init(
            vec![],
            vec![Stmt::Expr(Expr::Call {
                name: "this".to_string(),
                type_args: None,
                args: vec![Expr::Integer(42)],
                named_args: vec![],
            })],
        );
        let inits = vec![target.clone(), delegating.clone()];
        let (has_deleg, out) = struct_ctor_expand_body("S", 1, &inits[1].body, &inits);
        assert!(has_deleg, "应识别出 this() 委派");
        let expected_key = ctor_variant_key(
            "S",
            "tail",
            0,
            &[ctor_this_param("S"), w93a_param("x", Type::Int64, None)],
        );
        let call = out.iter().find_map(|s| match s {
            Stmt::Expr(Expr::Call { name, args, named_args, .. }) => {
                Some((name.clone(), args.clone(), named_args.clone()))
            }
            _ => None,
        });
        let (name, args, named) = call.expect("委派应改写为直接调用");
        assert_eq!(name, expected_key, "应直接调用目标重载的 __ctor_tail");
        assert_eq!(args.len(), 2, "首参 this + 位置实参");
        assert!(
            matches!(&args[0], Expr::Var(n) if n == "this"),
            "首参应为 this"
        );
        assert!(named.is_empty());
    }

    /// b137a：真实 lowering 中，含委派的 struct 必须合成 `S.__ctor_tail$*`，
    /// 且委派入口体不再出现 `this(...)` 的 Invoke 形态（间接调用），只剩对
    /// tail 的直接 Call。
    #[test]
    fn test_b137a_struct_ctor_delegation_synthesizes_tail() {
        let p = parse_and_lower(
            "struct S {\n let a: Int64\n init(x: Int64) { this.a = x }\n init() { this(42) }\n}\n\
             main() { println(S().a) }",
        );
        assert!(
            p.functions.iter().any(|f| f.name.starts_with("S.__ctor_tail")),
            "应合成 struct 构造 tail 函数"
        );
        let entry = p
            .functions
            .iter()
            .find(|f| f.name == "__S_init" && f.params.is_empty())
            .expect("应存在无参入口 __S_init");
        // 入口体应包含对 tail 的直接 Call（func_idx 非间接调用形态）。
        fn block_has_direct_call(b: &crate::chir::CHIRBlock) -> bool {
            b.stmts.iter().any(|s| match s {
                crate::chir::CHIRStmt::Expr(e) => {
                    matches!(e.kind, crate::chir::CHIRExprKind::Call { .. })
                }
                _ => false,
            })
        }
        assert!(
            block_has_direct_call(&entry.body),
            "入口体应含直接 Call（tail 委派），而非 call_indirect"
        );
    }

    // w117b：局部函数可声明在 if/match/try/普通块等表达式内嵌块中，收集遍历    // 必须下降进这些块（此前仅循环体被下降，块内 func 从未提升）。
    #[test]
    fn test_w117b_nested_block_walk_finds_localfunc() {
        let lf = make_func(
            "inner",
            vec![],
            vec![Stmt::Return(Some(Expr::Integer(1)))],
        );
        let if_expr = Expr::If {
            cond: Box::new(Expr::Bool(true)),
            then_branch: Box::new(Expr::Block(
                vec![Stmt::LocalFunc(lf)],
                None,
            )),
            else_branch: None,
        };
        let stmts = vec![Stmt::Expr(if_expr)];
        let mut found: Vec<&[Stmt]> = Vec::new();
        for s in &stmts {
            for_each_nested_stmt_block(s, &mut |b| found.push(b));
        }
        assert_eq!(found.len(), 1);
        assert!(found[0]
            .iter()
            .any(|s| matches!(s, Stmt::LocalFunc(f) if f.name == "inner")));
    }

    // w117b：`let r = match … { case _ => var off = …; func acc…; acc(1) }` 的
    // 臂内 var 必须计入可变集合，否则局部函数按值捕获，修改不回写。
    #[test]
    fn test_w117b_mut_names_through_let_initializer_match() {
        let acc = make_func(
            "acc",
            vec![make_param("k")],
            vec![Stmt::Return(Some(Expr::Var("k".to_string())))],
        );
        let arm_block = Expr::Block(
            vec![
                Stmt::Var {
                    pattern: crate::ast::Pattern::Binding("off".to_string()),
                    ty: None,
                    value: Expr::Integer(100),
                },
                Stmt::LocalFunc(acc),
                Stmt::Expr(Expr::Call {
                    name: "acc".to_string(),
                    type_args: None,
                    args: vec![Expr::Integer(1)],
                    named_args: vec![],
                }),
            ],
            None,
        );
        let match_expr = Expr::Match {
            expr: Box::new(Expr::Integer(2)),
            arms: vec![crate::ast::MatchArm {
                pattern: crate::ast::Pattern::Wildcard,
                guard: None,
                body: Box::new(arm_block),
            }],
        };
        let body = vec![Stmt::Let {
            pattern: crate::ast::Pattern::Binding("r".to_string()),
            ty: None,
            value: match_expr,
        }];
        let (muts, _decls) = collect_mut_declared_names(&body);
        assert!(muts.contains("off"), "match 臂内 var 应计入可变集合");
    }

    #[test]
    fn w124a_function_overflow_mode_propagation() {
        // w124a：声明级溢出策略进入 CHIRFunction.overflow_mode；extend/struct 成员
        // 按限定名命中；λ 继承外层声明的策略；未标注函数保持 Normal。
        use crate::chir::lower_expr::OverflowMode;
        let src = "@OverflowSaturating\n\
                   func top(a: Int64): Int64 { a + 1 }\n\
                   func plain(a: Int64): Int64 { a + 1 }\n\
                   struct S { func m(a: Int64): Int64 { a + 1 } }\n\
                   extend Int64 { @OverflowWrapping func w(b: Int64): Int64 { this + b } }\n\
                   @OverflowWrapping func withLambda(): Int64 { let f = { a: Int64 => a + 1 }; return f(1) }\n\
                   main() {}\n";
        let program = crate::pipeline::parse_source_ast(src).expect("parse ok");
        let chir = lower_program(&program).expect("lower ok");
        let mode_of = |name: &str| {
            chir.functions
                .iter()
                .find(|f| f.name == name)
                .map(|f| f.overflow_mode)
        };
        assert_eq!(mode_of("top"), Some(OverflowMode::Saturating));
        assert_eq!(mode_of("plain"), Some(OverflowMode::Normal));
        assert_eq!(mode_of("S.m"), Some(OverflowMode::Normal));
        assert_eq!(mode_of("Int64.w"), Some(OverflowMode::Wrapping));
        assert_eq!(mode_of("withLambda"), Some(OverflowMode::Wrapping));
        assert_eq!(mode_of("main"), Some(OverflowMode::Normal));
        let lam = chir
            .functions
            .iter()
            .find(|f| f.name.starts_with("__lambda_"))
            .expect("应生成 __lambda_N 合成函数");
        assert_eq!(
            lam.overflow_mode,
            OverflowMode::Wrapping,
            "λ 合成函数应继承外层 @OverflowWrapping"
        );
    }
}
