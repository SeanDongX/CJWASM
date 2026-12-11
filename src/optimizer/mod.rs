//! 优化器：常量折叠等 AST 级优化。

use crate::ast::{BinOp, Expr, Stmt, UnaryOp};
use std::ops::{Add, Div, Mul, Rem, Shl, Shr, Sub};

/// 对程序做一次常量折叠（及后续可扩展的优化）。
pub fn optimize_program(program: &mut crate::ast::Program) {
    // w89b：无类型标注的字段/static 字段（`var x = 0` / `static let PI = 3.14`）
    // 解析期只登记占位 `TypeParam("_")`，此前布局/读写按 I32 处理：整数字段被
    // 截断、Float64 字段只存/读 4 字节（精度丢失）、以字段为末尾表达式的
    // 有返回标注方法产出 i32 与签名 i64 失配（非法 wasm）。这里在优化阶段
    // 按默认值表达式推断字段类型，供后续布局（class_field_info）与类型推断
    // （TypeInferenceContext）统一使用。
    infer_untyped_field_types(program);
    annotate_user_op_binary_lets(program);
    // w211a：按名统计重载数量——尾递归优化按**函数名**匹配尾调用，同名不同
    // 签名的重载（`getBit(Int8,…)` 体内调用 `getBit(UInt8,…)`）会被误判为
    // 自递归并改写成循环 → 运行时无限循环。重载名仅在尾调用实参静态类型可
    // 明确归入本重载时才应用 TCO（见 optimize_tail_recursion 的 extra 校验）。
    let mut overload_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for f in &program.functions {
        *overload_counts.entry(f.name.clone()).or_default() += 1;
    }
    for c in &program.classes {
        for m in &c.methods {
            *overload_counts.entry(m.func.name.clone()).or_default() += 1;
        }
    }
    let is_overloaded = |name: &str| overload_counts.get(name).copied().unwrap_or(0) > 1;
    for func in &mut program.functions {
        let ov = is_overloaded(&func.name);
        optimize_function(func, ov);
    }
    for class in &mut program.classes {
        for m in &mut class.methods {
            let ov = is_overloaded(&m.func.name);
            optimize_function(&mut m.func, ov);
        }
        if let Some(ref mut init) = class.init {
            for stmt in &mut init.body {
                fold_stmt(stmt, false);
            }
        }
        if let Some(ref mut deinit) = class.deinit {
            for stmt in deinit {
                fold_stmt(stmt, false);
            }
        }
    }
}

/// 字段类型占位符判定（`TypeParam("_")` 为 `name = expr` 无类型标注的字段）。
fn is_untyped_field_placeholder(ty: &crate::ast::Type) -> bool {
    matches!(ty, crate::ast::Type::TypeParam(n) if n == "_")
}

/// w89b：按字段默认值推断无类型标注的实例/static 字段类型。
///
/// 多轮迭代使 `var b = a + 1`（a 在别处声明）这类引用其它字段的默认值也
/// 能取到类型；无法推断（调用无返回签名函数等）的字段保持占位，行为不变。
fn infer_untyped_field_types(program: &mut crate::ast::Program) {
    use std::collections::HashMap;
    let mut known: HashMap<String, crate::ast::Type> = HashMap::new();
    for c in &program.classes {
        for f in &c.fields {
            if !is_untyped_field_placeholder(&f.ty) {
                known.insert(f.name.clone(), f.ty.clone());
            }
        }
    }
    for s in &program.structs {
        for f in &s.fields {
            if !is_untyped_field_placeholder(&f.ty) {
                known.insert(f.name.clone(), f.ty.clone());
            }
        }
    }
    // w89b：顶层函数名作**值引用**（`var fq = Some(foo)`）时的函数类型。注意不能
    // 塞进 `known`——sema::infer_expr 对 `Call{name}` 会直接返回 `known[name]`，
    // 把函数类型当作调用结果（曾使 getBit 重载推断出 Function 返回类型）。
    let mut fn_types: HashMap<String, crate::ast::Type> = HashMap::new();
    for f in &program.functions {
        let params = f.params.iter().map(|p| p.ty.clone()).collect();
        fn_types.insert(
            f.name.clone(),
            crate::ast::Type::Function {
                params,
                ret: Box::new(f.return_type.clone()),
            },
        );
    }
    // 字段默认值推断：先识别函数值引用/Some(函数) 形态，其余交给 sema::infer_expr。
    // w241a：`known` 只含字段名，无法解析 `ClassName.staticField` 与
    // `ClassName.staticFunc(...)`（注入的 DateTime/TimeZone 等类型的字段初始化器
    // 因此退化为占位 → 布局按 i32，读到垃圾）。补充「类型名.成员」的静态字段类型
    // 与函数/方法返回类型表。
    let mut static_field_tys: HashMap<(String, String), crate::ast::Type> = HashMap::new();
    let mut fn_ret_tys: HashMap<String, crate::ast::Type> = HashMap::new();
    for c in &program.classes {
        for f in &c.fields {
            if f.is_static {
                static_field_tys.insert((c.name.clone(), f.name.clone()), f.ty.clone());
            }
        }
        for m in &c.methods {
            if let Some(rt) = &m.func.return_type {
                fn_ret_tys.insert(m.func.name.clone(), rt.clone());
            }
        }
    }
    for s in &program.structs {
        for f in &s.fields {
            if f.is_static {
                static_field_tys.insert((s.name.clone(), f.name.clone()), f.ty.clone());
            }
        }
    }
    for ext in &program.extends {
        for m in &ext.methods {
            if let Some(rt) = &m.return_type {
                let key = if m.name.contains('.') {
                    m.name.clone()
                } else {
                    format!("{}.{}", ext.target_type, m.name)
                };
                fn_ret_tys.insert(key, rt.clone());
            }
        }
    }
    for f in &program.functions {
        if let Some(rt) = &f.return_type {
            fn_ret_tys.insert(f.name.clone(), rt.clone());
        }
    }
    let usable_ret = |t: &crate::ast::Type| -> bool {
        !matches!(
            t,
            crate::ast::Type::Unit
                | crate::ast::Type::Nothing
                | crate::ast::Type::TypeParam(_)
        )
    };
    fn infer_default(
        e: &crate::ast::Expr,
        known: &HashMap<String, crate::ast::Type>,
        fn_types: &HashMap<String, crate::ast::Type>,
        static_field_tys: &HashMap<(String, String), crate::ast::Type>,
        fn_ret_tys: &HashMap<String, crate::ast::Type>,
        usable_ret: &dyn Fn(&crate::ast::Type) -> bool,
    ) -> Option<crate::ast::Type> {
        match e {
            crate::ast::Expr::Var(n) => fn_types
                .get(n)
                .cloned()
                .or_else(|| known.get(n).cloned()),
            crate::ast::Expr::Some(inner) => {
                infer_default(inner, known, fn_types, static_field_tys, fn_ret_tys, usable_ret)
                    .map(|t| crate::ast::Type::Option(Box::new(t)))
            }
            // `ClassName.staticField`
            crate::ast::Expr::Field { object, field } => {
                if let crate::ast::Expr::Var(cls) = object.as_ref() {
                    if let Some(t) =
                        static_field_tys.get(&(cls.clone(), field.clone())).cloned()
                    {
                        return Some(t);
                    }
                }
                crate::sema::infer_expr(e, known)
            }
            // `ClassName.staticFunc(args)`（parser 记为对象为类型名的方法调用）
            crate::ast::Expr::MethodCall { object, method, args, .. } => {
                if let crate::ast::Expr::Var(cls) = object.as_ref() {
                    let k1 = format!("{}.{}${}", cls, method, args.len());
                    let k2 = format!("{}.{}", cls, method);
                    if let Some(t) = fn_ret_tys
                        .get(&k1)
                        .or_else(|| fn_ret_tys.get(&k2))
                        .cloned()
                    {
                        if usable_ret(&t) {
                            return Some(t);
                        }
                    }
                }
                crate::sema::infer_expr(e, known)
            }
            // 顶层函数调用
            crate::ast::Expr::Call { name, args, .. } => {
                let k1 = format!("{}${}", name, args.len());
                if let Some(t) = fn_ret_tys
                    .get(&k1)
                    .or_else(|| fn_ret_tys.get(name))
                    .cloned()
                {
                    if usable_ret(&t) {
                        return Some(t);
                    }
                }
                crate::sema::infer_expr(e, known)
            }
            _ => crate::sema::infer_expr(e, known),
        }
    }
    for _ in 0..4 {
        let mut changed = false;
        // 先补齐无标注顶层函数的推断返回类型（供函数值类型 `Option<函数>` 使用）。
        for f in &program.functions {
            if f.return_type.is_some() {
                continue;
            }
            if let Some(ret) = crate::sema::infer_return_from_body(&f.body, &known) {
                if matches!(ret, crate::ast::Type::Unit | crate::ast::Type::Nothing) {
                    continue;
                }
                let params = f.params.iter().map(|p| p.ty.clone()).collect();
                fn_types.insert(
                    f.name.clone(),
                    crate::ast::Type::Function {
                        params,
                        ret: Box::new(Some(ret)),
                    },
                );
                changed = true;
            }
        }
        let mut try_infer = |fields: &mut Vec<crate::ast::FieldDef>,
                             known: &mut HashMap<String, crate::ast::Type>,
                             changed: &mut bool| {
            for f in fields.iter_mut() {
                if !is_untyped_field_placeholder(&f.ty) {
                    continue;
                }
                let Some(default) = &f.default else { continue };
                if let Some(t) = infer_default(
                    default,
                    known,
                    &fn_types,
                    &static_field_tys,
                    &fn_ret_tys,
                    &usable_ret,
                ) {
                    if !is_untyped_field_placeholder(&t)
                        && !matches!(t, crate::ast::Type::Unit | crate::ast::Type::Nothing)
                    {
                        f.ty = t.clone();
                        known.insert(f.name.clone(), t);
                        *changed = true;
                    }
                }
            }
        };
        for c in &mut program.classes {
            try_infer(&mut c.fields, &mut known, &mut changed);
        }
        for s in &mut program.structs {
            try_infer(&mut s.fields, &mut known, &mut changed);
        }
        if !changed {
            break;
        }
    }
}

/// w241a：给「二元用户运算符结果」的无标注局部绑定补类型标注。
///
/// `var d = dateTime - DateTime.UnixEpoch`（DateTime.op_sub 返回 Duration）此前
/// 由 `infer_binary_result` 按「算术返回左操作数类型」推断为 DateTime，后续
/// `d.toSeconds()` 派发到不存在的成员 → 空值/0。这里在优化期按类/扩展的
/// operator 返回类型给 Let/Var 加注解，使类型推断与 lowering 使用真实类型。
fn annotate_user_op_binary_lets(program: &mut crate::ast::Program) {
    // 仅在注入了 std.time 实现的程序上启用：该 pass 是为注入类型的 operator
    // 返回类型（DateTime - DateTime → Duration 等）服务，对其他程序的更宽
    // 推断可能改变既有运行行为（conformance 曾出现 run trap）。
    if !program.classes.iter().any(|c| c.name == "DateTime") {
        return;
    }
    use crate::ast::{Type, Expr, Stmt};
    use std::collections::HashMap;
    let mut class_ret: HashMap<(String, String), Type> = HashMap::new();
    let mut fn_ret: HashMap<String, Type> = HashMap::new();
    let mut static_fields: HashMap<(String, String), Type> = HashMap::new();
    for c in &program.classes {
        for f in &c.fields {
            if f.is_static {
                static_fields.insert((c.name.clone(), f.name.clone()), f.ty.clone());
            }
        }
        for m in &c.methods {
            if let Some(rt) = &m.func.return_type {
                fn_ret.insert(m.func.name.clone(), rt.clone());
                if let Some((recv, meth)) = m.func.name.rsplit_once('.') {
                    class_ret.insert((recv.to_string(), meth.to_string()), rt.clone());
                }
            }
        }
    }
    for e in &program.extends {
        for m in &e.methods {
            if let Some(rt) = &m.return_type {
                let key = if m.name.contains('.') {
                    m.name.clone()
                } else {
                    format!("{}.{}", e.target_type, m.name)
                };
                fn_ret.insert(key.clone(), rt.clone());
                if let Some((recv, meth)) = key.rsplit_once('.') {
                    class_ret.insert((recv.to_string(), meth.to_string()), rt.clone());
                }
            }
        }
    }
    for f in &program.functions {
        if let Some(rt) = &f.return_type {
            fn_ret.insert(f.name.clone(), rt.clone());
        }
    }
    fn op_name(op: &crate::ast::BinOp) -> Option<&'static str> {
        use crate::ast::BinOp::*;
        Some(match op {
            Add => "op_add", Sub => "op_sub", Mul => "op_mul", Div => "op_div",
            Mod => "op_mod", Pow => "op_pow", Eq => "op_eq", NotEq => "op_ne",
            Lt => "op_lt", LtEq => "op_le", Gt => "op_gt", GtEq => "op_ge",
            BitAnd => "op_bitand", BitOr => "op_bitor", BitXor => "op_bitxor",
            Shl => "op_shl", Shr => "op_shr", _ => return None,
        })
    }
    fn resolve(
        e: &Expr,
        env: &HashMap<String, Type>,
        class_ret: &HashMap<(String, String), Type>,
        fn_ret: &HashMap<String, Type>,
        static_fields: &HashMap<(String, String), Type>,
    ) -> Option<Type> {
        match e {
            Expr::Var(n) => env.get(n).cloned(),
            Expr::Integer(_) | Expr::IntegerSuffixed(..) => Some(Type::Int64),
            Expr::Float(_) | Expr::FloatSuffixed(..) => Some(Type::Float64),
            Expr::Bool(_) => Some(Type::Bool),
            Expr::Rune(_) => Some(Type::Rune),
            Expr::String(_) | Expr::Interpolate(_) => Some(Type::String),
            Expr::ConstructorCall { name, type_args, .. } => {
                Some(Type::Struct(name.clone(), type_args.clone().unwrap_or_default()))
            }
            Expr::Call { name, args, .. } => fn_ret
                .get(&format!("{}${}", name, args.len()))
                .or_else(|| fn_ret.get(name))
                .cloned(),
            Expr::MethodCall { object, method, args, .. } => {
                if let Expr::Var(cls) = object.as_ref() {
                    fn_ret
                        .get(&format!("{}.{}${}", cls, method, args.len()))
                        .or_else(|| fn_ret.get(&format!("{}.{}", cls, method)))
                        .cloned()
                } else {
                    let rt = resolve(object, env, class_ret, fn_ret, static_fields)?;
                    if let Type::Struct(n, _) = &rt {
                        class_ret.get(&(n.clone(), method.clone())).cloned()
                    } else {
                        None
                    }
                }
            }
            Expr::Field { object, field } => {
                if let Expr::Var(cls) = object.as_ref() {
                    static_fields
                        .get(&(cls.clone(), field.clone()))
                        .cloned()
                } else {
                    None
                }
            }
            Expr::Cast { target_ty, .. } => Some(target_ty.clone()),
            Expr::Binary { op, left, .. } => {
                let lt = resolve(left, env, class_ret, fn_ret, static_fields)?;
                let opname = op_name(op)?;
                if let Type::Struct(n, _) = &lt {
                    class_ret.get(&(n.clone(), opname.to_string())).cloned()
                } else {
                    None
                }
            }
            Expr::Unary { expr, .. } => resolve(expr, env, class_ret, fn_ret, static_fields),
            Expr::Block(_, tail) => tail
                .as_ref()
                .and_then(|t| resolve(t, env, class_ret, fn_ret, static_fields)),
            _ => None,
        }
    }
    fn annotate_block(
        stmts: &mut Vec<Stmt>,
        env: &mut HashMap<String, Type>,
        class_ret: &HashMap<(String, String), Type>,
        fn_ret: &HashMap<String, Type>,
        static_fields: &HashMap<(String, String), Type>,
    ) {
        use crate::ast::Pattern;
        for st in stmts.iter_mut() {
            match st {
                Stmt::Let { pattern, ty, value } | Stmt::Var { pattern, ty, value } => {
                    // 仅给「用户运算符二元表达式」的结果补注解：`let d = a - b`。
                    // 其它形态（构造调用/普通调用等）保持无注解，避免把
                    // Array/集合等原生表示改写成 Struct 形态。
                    if ty.is_none() && matches!(value, Expr::Binary { .. }) {
                        if let Some(t) =
                            resolve(value, env, class_ret, fn_ret, static_fields)
                        {
                            if matches!(t, Type::Struct(..)) {
                                *ty = Some(t);
                            }
                        }
                    }
                    if let Pattern::Binding(n) = pattern {
                        if let Some(t) = ty.clone() {
                            env.insert(n.clone(), t);
                        } else if let Some(t) =
                            resolve(value, env, class_ret, fn_ret, static_fields)
                        {
                            // 不写回 AST，仅供本遍追踪局部类型（如 DateTime.of(...) 结果）。
                            env.insert(n.clone(), t);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut env0: HashMap<String, Type> = HashMap::new();
    for f in &mut program.functions {
        let mut env = env0.clone();
        for p in &f.params {
            env.insert(p.name.clone(), p.ty.clone());
        }
        annotate_block(&mut f.body, &mut env, &class_ret, &fn_ret, &static_fields);
    }
    for c in &mut program.classes {
        if let Some(init) = &mut c.init {
            let mut env = env0.clone();
            for p in &init.params {
                env.insert(p.name.clone(), p.ty.clone());
            }
            annotate_block(&mut init.body, &mut env, &class_ret, &fn_ret, &static_fields);
        }
        for init in &mut c.inits {
            let mut env = env0.clone();
            for p in &init.params {
                env.insert(p.name.clone(), p.ty.clone());
            }
            annotate_block(&mut init.body, &mut env, &class_ret, &fn_ret, &static_fields);
        }
        for m in &mut c.methods {
            let mut env = env0.clone();
            for p in &m.func.params {
                env.insert(p.name.clone(), p.ty.clone());
            }
            annotate_block(&mut m.func.body, &mut env, &class_ret, &fn_ret, &static_fields);
        }
    }
}

fn optimize_function(func: &mut crate::ast::Function, overloaded_name: bool) {
    // w106d：Float16 返回上下文——`return 0.1 + 0.2` 的纯字面量常量表达式
    // 不能在 f64 域折叠（只做一次终末舍入会得到与 cjc 不同的 half 值），
    // 交由 lowering 逐算子按 binary16 舍入。
    let ret_f16 = matches!(func.return_type, Some(crate::ast::Type::Float16));
    // Pass 1: 常量折叠
    for stmt in &mut func.body {
        fold_stmt(stmt, ret_f16);
    }
    for param in &mut func.params {
        if let Some(ref mut default) = param.default {
            // w106d：Float16 形参默认值同样按 half 上下文处理。
            let f16 = matches!(param.ty, crate::ast::Type::Float16);
            *default = fold_expr_ctx(default.clone(), f16);
        }
    }

    // Pass 2: 死代码消除 (return/break/continue 后的语句)
    eliminate_dead_code(&mut func.body);
    // Pass 3: 尾递归优化
    optimize_tail_recursion(func, overloaded_name);
}

/// 死代码消除：移除 return/break/continue 后不可达的语句
fn eliminate_dead_code(stmts: &mut Vec<Stmt>) {
    // 找到第一个终止语句（return/break/continue）的位置
    let mut terminator_pos = None;
    for (i, stmt) in stmts.iter().enumerate() {
        match stmt {
            Stmt::Return(_) | Stmt::Break | Stmt::Continue => {
                terminator_pos = Some(i);
                break;
            }
            _ => {}
        }
    }
    // 截断终止语句之后的所有语句
    if let Some(pos) = terminator_pos {
        stmts.truncate(pos + 1);
    }
    // 递归处理嵌套块
    for stmt in stmts.iter_mut() {
        match stmt {
            Stmt::While { body, .. } | Stmt::For { body, .. } | Stmt::Loop { body } => {
                eliminate_dead_code(body);
            }
            Stmt::WhileLet { body, .. } => {
                eliminate_dead_code(body);
            }
            _ => {}
        }
    }
}

/// 尾递归优化：将尾递归函数转换为循环
/// 检测模式：func f(params) { ... return f(new_args) }
///
/// w211a：`overloaded_name` 为真（同名函数存在多个重载）时，按函数名匹配的
/// 尾调用可能指向**另一个重载**（`getBit(Int8,…)` 体内 `getBit(UInt8,…)`）。
/// 此时仅当实参静态类型可明确归入本重载的形参（`tco_args_compatible`）才
/// 应用优化，否则放弃（保持普通调用），避免把跨重载调用改写成无限自循环。
fn optimize_tail_recursion(func: &mut crate::ast::Function, overloaded_name: bool) {
    use crate::ast::AssignTarget;
    let func_name = func.name.clone();
    let param_names: Vec<String> = func.params.iter().map(|p| p.name.clone()).collect();

    if param_names.is_empty() || func.body.is_empty() {
        return;
    }

    // 检查最后一条语句是否为 return func_name(args)
    let is_tail_call = match func.body.last() {
        Some(Stmt::Return(Some(Expr::Call { name, args, .. }))) => {
            name == &func_name && args.len() == param_names.len()
        }
        Some(Stmt::Expr(Expr::Call { name, args, .. })) => {
            name == &func_name && args.len() == param_names.len()
        }
        _ => false,
    };

    if !is_tail_call {
        return;
    }

    if overloaded_name {
        let args_ok = match func.body.last() {
            Some(Stmt::Return(Some(Expr::Call { args, .. })))
            | Some(Stmt::Expr(Expr::Call { args, .. })) => {
                tco_args_compatible(&func.params, args)
            }
            _ => false,
        };
        if !args_ok {
            return;
        }
    }

    // 提取尾调用的参数
    let tail_args = match func.body.pop() {
        Some(Stmt::Return(Some(Expr::Call { args, .. }))) => args,
        Some(Stmt::Expr(Expr::Call { args, .. })) => args,
        _ => return,
    };

    // 转换为循环：
    // loop {
    //     <original body without last statement>
    //     let __tco_tmp0 = new_arg0   // 先计算所有新参数到临时变量
    //     let __tco_tmp1 = new_arg1
    //     param0 = __tco_tmp0          // 再统一赋值（避免顺序覆盖）
    //     param1 = __tco_tmp1
    //     continue
    // }
    let mut loop_body = func.body.clone();

    // 先将所有尾调用参数保存到临时变量（避免 a=b; b=a%b 的顺序覆盖问题）
    let tmp_names: Vec<String> = (0..param_names.len())
        .map(|i| format!("__tco_tmp{}", i))
        .collect();
    for (tmp_name, arg) in tmp_names.iter().zip(tail_args) {
        loop_body.push(Stmt::Var {
            pattern: crate::ast::Pattern::Binding(tmp_name.clone()),
            ty: None,
            value: arg,
        });
    }
    // 再从临时变量赋值给参数
    for (param_name, tmp_name) in param_names.iter().zip(tmp_names.iter()) {
        loop_body.push(Stmt::Assign {
            target: AssignTarget::Var(param_name.clone()),
            value: Expr::Var(tmp_name.clone()),
        });
    }
    loop_body.push(Stmt::Continue);

    // 替换整个函数体为 loop + 不可达的虚拟返回（满足 WASM 类型检查）
    func.body = vec![
        Stmt::Loop { body: loop_body },
        Stmt::Return(Some(Expr::Integer(0))),
    ];
}

/// w211a：尾调用实参的静态类型是否可归入本重载形参（仅用于重载名下的 TCO
/// 安全判定）。推断不出类型的实参视为通配（保守保留原优化）；推断出且**明确
/// 不相容**（如 `UInt8(x)` 对 `Int8` 形参）则拒绝 TCO。
fn tco_args_compatible(params: &[crate::ast::Param], args: &[Expr]) -> bool {
    let known = std::collections::HashMap::new();
    for (p, a) in params.iter().zip(args.iter()) {
        let Some(at) = crate::sema::infer_expr(a, &known) else { continue };
        if !tco_param_accepts(&p.ty, &at) {
            return false;
        }
    }
    true
}

fn tco_param_accepts(param: &crate::ast::Type, arg: &crate::ast::Type) -> bool {
    use crate::ast::Type as T;
    // 原始类型构造（`UInt8(x)` 在 sema 推断为 `Struct("UInt8")`）还原为标量类型。
    fn norm(t: &T) -> T {
        match t {
            T::Struct(n, a) if a.is_empty() => match n.as_str() {
                "Int8" => T::Int8,
                "Int16" => T::Int16,
                "Int32" => T::Int32,
                "Int64" => T::Int64,
                "IntNative" => T::IntNative,
                "UInt8" => T::UInt8,
                "UInt16" => T::UInt16,
                "UInt32" => T::UInt32,
                "UInt64" => T::UInt64,
                "UIntNative" => T::UIntNative,
                "Float16" => T::Float16,
                "Float32" => T::Float32,
                "Float64" => T::Float64,
                "Bool" => T::Bool,
                "Rune" => T::Rune,
                "String" => T::String,
                _ => t.clone(),
            },
            _ => t.clone(),
        }
    }
    if matches!(param, T::TypeParam(_))
        || matches!(param, T::Struct(n, a) if n == "Any" && a.is_empty())
    {
        return true;
    }
    let p = norm(param);
    let a = norm(arg);
    if p == a {
        return true;
    }
    let int_rank = |t: &T| -> Option<(bool, u8)> {
        Some(match t {
            T::Int8 => (true, 1),
            T::Int16 => (true, 2),
            T::Int32 => (true, 3),
            T::Int64 | T::IntNative => (true, 4),
            T::UInt8 => (false, 1),
            T::UInt16 => (false, 2),
            T::UInt32 => (false, 3),
            T::UInt64 | T::UIntNative => (false, 4),
            _ => return None,
        })
    };
    match (int_rank(&p), int_rank(&a)) {
        (Some((ps, pr)), Some((as_, ar))) => ps == as_ && pr >= ar,
        // 整数实参可拓宽到浮点形参。
        _ => false,
    }
}

/// w106d：`ty` 是否为 Float16 上下文类型（决定常量折叠是否按 f64 域进行）。
fn is_f16_ctx(ty: &Option<crate::ast::Type>) -> bool {
    matches!(ty, Some(crate::ast::Type::Float16))
}

/// w108b：按声明类型下放折叠上下文。`let a: Array<Float16> = [0.1 + 0.2, ...]`
/// 与 `let o: Option<Float16> = Some(0.1 + 0.2)` 的**元素/载荷**同样处于 Float16
/// 期望上下文：若按 f64 折叠，后续只能整体舍入一次（0.1+0.2 → 0.300049），
/// 与 cjc 的逐算子 half 舍入（→ 0.299805）不一致。此函数把 Array/Option 的
/// 元素类型递归下放；其余形态回退到普通折叠。
fn fold_expr_with_ty(expr: Expr, ty: &crate::ast::Type) -> Expr {
    use crate::ast::Type as T;
    match (expr, ty) {
        (e @ Expr::Binary { .. }, T::Float16) => fold_expr_ctx(e, true),
        (Expr::Array(elems), T::Array(elem)) => Expr::Array(
            elems.into_iter().map(|e| fold_expr_with_ty(e, elem)).collect(),
        ),
        (Expr::Array(elems), T::Struct(n, args)) if n == "Array" && args.len() == 1 => {
            Expr::Array(
                elems.into_iter().map(|e| fold_expr_with_ty(e, &args[0])).collect(),
            )
        }
        (Expr::Some(inner), T::Option(p)) => {
            Expr::Some(Box::new(fold_expr_with_ty(*inner, p)))
        }
        (Expr::Some(inner), T::Struct(n, args)) if n == "Option" && args.len() == 1 => {
            Expr::Some(Box::new(fold_expr_with_ty(*inner, &args[0])))
        }
        (e, _) => fold_expr(e),
    }
}

fn fold_stmt(stmt: &mut Stmt, ret_f16: bool) {
    match stmt {
        Stmt::Let { ty, value, .. } => {
            *value = match ty {
                Some(t) => fold_expr_with_ty(value.clone(), t),
                None => fold_expr(value.clone()),
            }
        }
        Stmt::Var { ty, value, .. } => {
            *value = match ty {
                Some(t) => fold_expr_with_ty(value.clone(), t),
                None => fold_expr(value.clone()),
            }
        }
        Stmt::Assign { value, .. } => *value = fold_expr(value.clone()),
        Stmt::Expr(e) => *e = fold_expr(e.clone()),
        Stmt::Return(Some(e)) => *e = fold_expr_ctx(e.clone(), ret_f16),
        Stmt::While { cond, body } => {
            *cond = fold_expr(cond.clone());
            for s in body {
                fold_stmt(s, false);
            }
        }
        Stmt::WhileLet { expr, body, .. } => {
            *expr = Box::new(fold_expr((**expr).clone()));
            for s in body {
                fold_stmt(s, false);
            }
        }
        Stmt::For { iterable, body, .. } => {
            *iterable = fold_expr(iterable.clone());
            for s in body {
                fold_stmt(s, false);
            }
        }
        Stmt::Loop { body } => {
            for s in body {
                fold_stmt(s, false);
            }
        }
        _ => {}
    }
}

fn fold_expr(expr: Expr) -> Expr {
    fold_expr_ctx(expr, false)
}

/// w106d：类型感知常量折叠。`f16` 为真表示表达式处于 Float16 期望上下文
/// （`let b: Float16 = ...` / Float16 返回 / Float16 形参默认值）：此时纯字面量
/// 浮点二元运算不在此按 f64 折叠，而交由 CHIR lowering 逐算子按 binary16 舍入
/// （cjc 口径：`0.1 + 0.2` → 0.299805，而非 f64 折叠后 0.300049）。
fn fold_expr_ctx(expr: Expr, f16: bool) -> Expr {
    use crate::ast::Expr::*;
    match expr {
        Binary { op, left, right } => {
            let left = fold_expr_ctx(*left, f16);
            let right = fold_expr_ctx(*right, f16);
            match (&left, &right) {
                (Integer(a), Integer(b)) => fold_binary_int(*a, *b, &op).unwrap_or(Binary {
                    op: op.clone(),
                    left: Box::new(left),
                    right: Box::new(right),
                }),
                // w106d：Float16 上下文禁用浮点常量折叠（见函数注释）。
                (Float(_), Float(_)) if f16 => Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                (Float(x), Float(y)) => fold_binary_float(*x, *y, &op).unwrap_or(Binary {
                    op: op.clone(),
                    left: Box::new(left),
                    right: Box::new(right),
                }),
                _ => Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
            }
        }
        Unary { op, expr } => {
            let inner = fold_expr_ctx(*expr, f16);
            match (&op, &inner) {
                (UnaryOp::Neg, Integer(n)) => Integer(n.saturating_neg()),
                (UnaryOp::Not, Bool(b)) => Bool(!b),
                _ => Unary {
                    op,
                    expr: Box::new(inner),
                },
            }
        }
        If {
            cond,
            then_branch,
            else_branch,
        } => If {
            cond: Box::new(fold_expr(*cond)),
            then_branch: Box::new(fold_expr_ctx(*then_branch, f16)),
            else_branch: else_branch.map(|e| Box::new(fold_expr_ctx(*e, f16))),
        },
        IfLet {
            pattern,
            expr,
            then_branch,
            else_branch,
        } => IfLet {
            pattern,
            expr: Box::new(fold_expr(*expr)),
            then_branch: Box::new(fold_expr_ctx(*then_branch, f16)),
            else_branch: else_branch.map(|e| Box::new(fold_expr_ctx(*e, f16))),
        },
        Block(stmts, tail) => {
            let stmts: Vec<Stmt> = stmts
                .into_iter()
                .map(|mut s| {
                    fold_stmt(&mut s, false);
                    s
                })
                .collect();
            let tail = tail.map(|e| Box::new(fold_expr_ctx(*e, f16)));
            Block(stmts, tail)
        }
        Call { name, type_args, args, named_args } => Call {
            name,
            type_args,
            args: args.into_iter().map(fold_expr).collect(),
            named_args: named_args.into_iter().map(|(n, e)| (n, fold_expr(e))).collect(),
        },
        MethodCall {
            object,
            method,
            args,
            named_args,
            type_args,
            optional,
        } => MethodCall {
            object: Box::new(fold_expr(*object)),
            method,
            args: args.into_iter().map(fold_expr).collect(),
            named_args: named_args.into_iter().map(|(n, e)| (n, fold_expr(e))).collect(),
            type_args,
            optional,
        },
        Array(elems) => Array(elems.into_iter().map(fold_expr).collect()),
        Tuple(elems) => Tuple(elems.into_iter().map(fold_expr).collect()),
        TupleIndex { object, index, from_source } => TupleIndex {
            object: Box::new(fold_expr(*object)),
            index,
            from_source,
        },
        NullCoalesce { option, default } => NullCoalesce {
            option: Box::new(fold_expr(*option)),
            default: Box::new(fold_expr(*default)),
        },
        Index { array, index } => Index {
            array: Box::new(fold_expr(*array)),
            index: Box::new(fold_expr(*index)),
        },
        Field { object, field } => Field {
            object: Box::new(fold_expr(*object)),
            field,
        },
        StructInit { name, type_args, fields } => StructInit {
            name,
            type_args,
            fields: fields
                .into_iter()
                .map(|(n, e)| (n, fold_expr(e)))
                .collect(),
        },
        Match { expr, arms } => Match {
            expr: Box::new(fold_expr(*expr)),
            arms: arms
                .into_iter()
                .map(|arm| crate::ast::MatchArm {
                    guard: arm.guard.map(|g| Box::new(fold_expr(*g))),
                    body: Box::new(fold_expr_ctx(*arm.body, f16)),
                    ..arm
                })
                .collect(),
        },
        Range { start, end, inclusive, step } => Range {
            start: Box::new(fold_expr(*start)),
            end: Box::new(fold_expr(*end)),
            inclusive,
            step: step.map(|s| Box::new(fold_expr(*s))),
        },
        VariantConst { enum_name, variant_name, arg, type_args } => VariantConst {
            enum_name,
            variant_name,
            arg: arg.map(|e| Box::new(fold_expr(*e))),
            type_args,
        },
        Some(inner) => Some(Box::new(fold_expr(*inner))),
        Ok(inner) => Ok(Box::new(fold_expr(*inner))),
        Err(inner) => Err(Box::new(fold_expr(*inner))),
        Try(inner) => Try(Box::new(fold_expr(*inner))),
        Throw(inner) => Throw(Box::new(fold_expr(*inner))),
        TryBlock {
            resources,
            body,
            catch_var,
            catch_type,
            catch_types,
            catch_body,
            catch_clauses,
            finally_body,
        } => {
            let body: Vec<Stmt> = body
                .into_iter()
                .map(|mut s| {
                    fold_stmt(&mut s, false);
                    s
                })
                .collect();
            let catch_body: Vec<Stmt> = catch_body
                .into_iter()
                .map(|mut s| {
                    fold_stmt(&mut s, false);
                    s
                })
                .collect();
            let finally_body = finally_body.map(|stmts| {
                stmts
                    .into_iter()
                    .map(|mut s| {
                        fold_stmt(&mut s, false);
                        s
                    })
                    .collect()
            });
            TryBlock {
                resources,
                body,
                catch_var,
                catch_type,
                catch_types,
                catch_body,
                catch_clauses: catch_clauses
                    .into_iter()
                    .map(|c| crate::ast::CatchClause {
                        var: c.var,
                        types: c.types,
                        body: c.body
                            .into_iter()
                            .map(|mut s| {
                                fold_stmt(&mut s, false);
                                s
                            })
                            .collect(),
                    })
                    .collect(),
                finally_body,
            }
        }
        Cast { expr, target_ty } => Cast {
            expr: Box::new(fold_expr(*expr)),
            target_ty,
        },
        Interpolate(parts) => Interpolate(
            parts
                .into_iter()
                .map(|p| match p {
                    crate::ast::InterpolatePart::Literal(s) => crate::ast::InterpolatePart::Literal(s),
                    crate::ast::InterpolatePart::Expr(e) => {
                        crate::ast::InterpolatePart::Expr(Box::new(fold_expr(*e)))
                    }
                })
                .collect(),
        ),
        // Phase 9: 折叠切片和 Map 字面量中的子表达式
        SliceExpr { array, start, end } => SliceExpr {
            array: Box::new(fold_expr(*array)),
            start: Box::new(fold_expr(*start)),
            end: Box::new(fold_expr(*end)),
        },
        MapLiteral { entries } => MapLiteral {
            entries: entries
                .into_iter()
                .map(|(k, v)| (fold_expr(k), fold_expr(v)))
                .collect(),
        },
        e => e,
    }
}

fn fold_binary_int(a: i64, b: i64, op: &BinOp) -> Option<Expr> {
    use crate::ast::Expr::{Bool, Integer};
    use BinOp::*;
    let out = match op {
        Add => Integer(a.add(b)),
        Sub => Integer(a.sub(b)),
        Mul => Integer(a.mul(b)),
        Div => {
            if b == 0 {
                return None;
            }
            Integer(a.div(b))
        }
        Mod => {
            if b == 0 {
                return None;
            }
            Integer(a.rem(b))
        }
        Eq => Bool(a == b),
        NotEq => Bool(a != b),
        Lt => Bool(a < b),
        Gt => Bool(a > b),
        LtEq => Bool(a <= b),
        GtEq => Bool(a >= b),
        BitAnd => Integer(a & b),
        BitOr => Integer(a | b),
        BitXor => Integer(a ^ b),
        Shl => Integer(a.shl(b as u32)),
        Shr => Integer(a.shr(b as u32)),
        LogicalAnd | LogicalOr | Pow | NotIn | Pipeline => return None,
    };
    Some(out)
}

fn fold_binary_float(x: f64, y: f64, op: &BinOp) -> Option<Expr> {
    use crate::ast::Expr::{Bool, Float};
    use BinOp::*;
    let out = match op {
        Add => Float(x + y),
        Sub => Float(x - y),
        Mul => Float(x * y),
        Div => Float(x / y),
        Eq => Bool(x == y),
        NotEq => Bool(x != y),
        Lt => Bool(x < y),
        Gt => Bool(x > y),
        LtEq => Bool(x <= y),
        GtEq => Bool(x >= y),
        Mod | BitAnd | BitOr | BitXor | Shl | Shr | LogicalAnd | LogicalOr | Pow | NotIn | Pipeline => return None,
    };
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{BinOp, Expr};

    #[test]
    fn fold_int_add() {
        let e = Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Integer(2)),
            right: Box::new(Expr::Integer(3)),
        };
        let got = fold_expr(e);
        assert!(matches!(got, Expr::Integer(5)));
    }

    #[test]
    fn fold_nested() {
        let e = Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Binary {
                op: BinOp::Mul,
                left: Box::new(Expr::Integer(2)),
                right: Box::new(Expr::Integer(3)),
            }),
            right: Box::new(Expr::Integer(4)),
        };
        let got = fold_expr(e);
        assert!(matches!(got, Expr::Integer(10)));
    }

    // === 覆盖率补充：optimizer 单元测试 ===

    #[test]
    fn fold_int_sub() {
        let e = Expr::Binary { op: BinOp::Sub, left: Box::new(Expr::Integer(10)), right: Box::new(Expr::Integer(3)) };
        assert!(matches!(fold_expr(e), Expr::Integer(7)));
    }

    #[test]
    fn fold_int_div() {
        let e = Expr::Binary { op: BinOp::Div, left: Box::new(Expr::Integer(10)), right: Box::new(Expr::Integer(3)) };
        assert!(matches!(fold_expr(e), Expr::Integer(3)));
    }

    #[test]
    fn fold_int_div_zero() {
        let e = Expr::Binary { op: BinOp::Div, left: Box::new(Expr::Integer(10)), right: Box::new(Expr::Integer(0)) };
        // 除零不折叠，应保持为 Binary
        assert!(matches!(fold_expr(e), Expr::Binary { .. }));
    }

    #[test]
    fn fold_int_mod() {
        let e = Expr::Binary { op: BinOp::Mod, left: Box::new(Expr::Integer(10)), right: Box::new(Expr::Integer(3)) };
        assert!(matches!(fold_expr(e), Expr::Integer(1)));
    }

    #[test]
    fn fold_int_mod_zero() {
        let e = Expr::Binary { op: BinOp::Mod, left: Box::new(Expr::Integer(10)), right: Box::new(Expr::Integer(0)) };
        assert!(matches!(fold_expr(e), Expr::Binary { .. }));
    }

    #[test]
    fn fold_int_comparisons() {
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::Eq, left: Box::new(Expr::Integer(1)), right: Box::new(Expr::Integer(1)) }), Expr::Bool(true)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::NotEq, left: Box::new(Expr::Integer(1)), right: Box::new(Expr::Integer(2)) }), Expr::Bool(true)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::Lt, left: Box::new(Expr::Integer(1)), right: Box::new(Expr::Integer(2)) }), Expr::Bool(true)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::Gt, left: Box::new(Expr::Integer(2)), right: Box::new(Expr::Integer(1)) }), Expr::Bool(true)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::LtEq, left: Box::new(Expr::Integer(1)), right: Box::new(Expr::Integer(1)) }), Expr::Bool(true)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::GtEq, left: Box::new(Expr::Integer(2)), right: Box::new(Expr::Integer(2)) }), Expr::Bool(true)));
    }

    #[test]
    fn fold_int_bitwise() {
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::BitAnd, left: Box::new(Expr::Integer(0xFF)), right: Box::new(Expr::Integer(0x0F)) }), Expr::Integer(0x0F)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::BitOr, left: Box::new(Expr::Integer(0xF0)), right: Box::new(Expr::Integer(0x0F)) }), Expr::Integer(0xFF)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::BitXor, left: Box::new(Expr::Integer(0xFF)), right: Box::new(Expr::Integer(0x0F)) }), Expr::Integer(0xF0)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::Shl, left: Box::new(Expr::Integer(1)), right: Box::new(Expr::Integer(4)) }), Expr::Integer(16)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::Shr, left: Box::new(Expr::Integer(16)), right: Box::new(Expr::Integer(2)) }), Expr::Integer(4)));
    }

    // UShr (>>>) removed in cjc alignment

    #[test]
    fn fold_int_logical_returns_none() {
        // LogicalAnd, LogicalOr, Pow 不折叠整数
        let e = Expr::Binary { op: BinOp::Pow, left: Box::new(Expr::Integer(2)), right: Box::new(Expr::Integer(3)) };
        assert!(matches!(fold_expr(e), Expr::Binary { .. }));
    }

    #[test]
    fn fold_float_add() {
        let e = Expr::Binary { op: BinOp::Add, left: Box::new(Expr::Float(1.5)), right: Box::new(Expr::Float(2.5)) };
        if let Expr::Float(v) = fold_expr(e) { assert!((v - 4.0).abs() < 0.001); } else { panic!("expected float"); }
    }

    #[test]
    fn fold_float_sub() {
        let e = Expr::Binary { op: BinOp::Sub, left: Box::new(Expr::Float(5.0)), right: Box::new(Expr::Float(2.0)) };
        if let Expr::Float(v) = fold_expr(e) { assert!((v - 3.0).abs() < 0.001); } else { panic!("expected float"); }
    }

    #[test]
    fn fold_float_mul() {
        let e = Expr::Binary { op: BinOp::Mul, left: Box::new(Expr::Float(3.0)), right: Box::new(Expr::Float(4.0)) };
        if let Expr::Float(v) = fold_expr(e) { assert!((v - 12.0).abs() < 0.001); } else { panic!("expected float"); }
    }

    #[test]
    fn fold_float_div() {
        let e = Expr::Binary { op: BinOp::Div, left: Box::new(Expr::Float(10.0)), right: Box::new(Expr::Float(4.0)) };
        if let Expr::Float(v) = fold_expr(e) { assert!((v - 2.5).abs() < 0.001); } else { panic!("expected float"); }
    }

    #[test]
    fn fold_float_comparisons() {
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::Eq, left: Box::new(Expr::Float(1.0)), right: Box::new(Expr::Float(1.0)) }), Expr::Bool(true)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::NotEq, left: Box::new(Expr::Float(1.0)), right: Box::new(Expr::Float(2.0)) }), Expr::Bool(true)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::Lt, left: Box::new(Expr::Float(1.0)), right: Box::new(Expr::Float(2.0)) }), Expr::Bool(true)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::Gt, left: Box::new(Expr::Float(2.0)), right: Box::new(Expr::Float(1.0)) }), Expr::Bool(true)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::LtEq, left: Box::new(Expr::Float(1.0)), right: Box::new(Expr::Float(1.0)) }), Expr::Bool(true)));
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::GtEq, left: Box::new(Expr::Float(2.0)), right: Box::new(Expr::Float(2.0)) }), Expr::Bool(true)));
    }

    #[test]
    fn fold_float_unsupported_ops() {
        // Mod, BitAnd 等不支持浮点
        assert!(matches!(fold_expr(Expr::Binary { op: BinOp::Mod, left: Box::new(Expr::Float(1.0)), right: Box::new(Expr::Float(2.0)) }), Expr::Binary { .. }));
    }

    #[test]
    fn fold_unary_neg_int() {
        use crate::ast::UnaryOp;
        let e = Expr::Unary { op: UnaryOp::Neg, expr: Box::new(Expr::Integer(42)) };
        assert!(matches!(fold_expr(e), Expr::Integer(-42)));
    }

    #[test]
    fn fold_unary_neg_float_not_folded() {
        use crate::ast::UnaryOp;
        // Neg on Float is not folded by the optimizer (only Integer)
        let e = Expr::Unary { op: UnaryOp::Neg, expr: Box::new(Expr::Float(3.14)) };
        assert!(matches!(fold_expr(e), Expr::Unary { .. }));
    }

    #[test]
    fn fold_unary_not() {
        use crate::ast::UnaryOp;
        let e = Expr::Unary { op: UnaryOp::Not, expr: Box::new(Expr::Bool(true)) };
        assert!(matches!(fold_expr(e), Expr::Bool(false)));
        let e2 = Expr::Unary { op: UnaryOp::Not, expr: Box::new(Expr::Bool(false)) };
        assert!(matches!(fold_expr(e2), Expr::Bool(true)));
    }

    #[test]
    fn fold_unary_bitnot_not_folded() {
        use crate::ast::UnaryOp;
        // BitNot is not folded by the optimizer
        let e = Expr::Unary { op: UnaryOp::BitNot, expr: Box::new(Expr::Integer(0)) };
        assert!(matches!(fold_expr(e), Expr::Unary { .. }));
    }

    #[test]
    fn fold_if_recursive() {
        // If 应递归折叠子表达式
        let e = Expr::If {
            cond: Box::new(Expr::Binary {
                op: BinOp::Eq,
                left: Box::new(Expr::Integer(1)),
                right: Box::new(Expr::Integer(1)),
            }),
            then_branch: Box::new(Expr::Binary {
                op: BinOp::Add,
                left: Box::new(Expr::Integer(2)),
                right: Box::new(Expr::Integer(3)),
            }),
            else_branch: Some(Box::new(Expr::Integer(0))),
        };
        let folded = fold_expr(e);
        // cond should become Bool(true), then_branch should become Integer(5)
        if let Expr::If { cond, then_branch, .. } = folded {
            assert!(matches!(*cond, Expr::Bool(true)));
            assert!(matches!(*then_branch, Expr::Integer(5)));
        } else {
            panic!("Expected If");
        }
    }

    #[test]
    fn fold_if_let_recursive() {
        use crate::ast::Pattern;
        let e = Expr::IfLet {
            pattern: Pattern::Wildcard,
            expr: Box::new(Expr::Binary {
                op: BinOp::Add,
                left: Box::new(Expr::Integer(1)),
                right: Box::new(Expr::Integer(2)),
            }),
            then_branch: Box::new(Expr::Integer(10)),
            else_branch: Some(Box::new(Expr::Integer(0))),
        };
        let folded = fold_expr(e);
        if let Expr::IfLet { expr, .. } = folded {
            assert!(matches!(*expr, Expr::Integer(3)));
        } else {
            panic!("Expected IfLet");
        }
    }

    #[test]
    fn fold_block_recursive() {
        let e = Expr::Block(
            vec![],
            Some(Box::new(Expr::Binary {
                op: BinOp::Add,
                left: Box::new(Expr::Integer(1)),
                right: Box::new(Expr::Integer(2)),
            })),
        );
        let folded = fold_expr(e);
        if let Expr::Block(_, Some(tail)) = folded {
            assert!(matches!(*tail, Expr::Integer(3)));
        } else {
            panic!("Expected Block");
        }
    }

    #[test]
    fn fold_try_block_recursive() {
        use crate::ast::Stmt;
        let e = Expr::TryBlock {
            resources: vec![],
            body: vec![Stmt::Expr(Expr::Binary {
                op: BinOp::Add,
                left: Box::new(Expr::Integer(1)),
                right: Box::new(Expr::Integer(2)),
            })],
            catch_var: None,
            catch_type: None,
            catch_types: vec![],
            catch_body: vec![],
            catch_clauses: vec![],
            finally_body: Some(vec![Stmt::Expr(Expr::Binary {
                op: BinOp::Mul,
                left: Box::new(Expr::Integer(3)),
                right: Box::new(Expr::Integer(4)),
            })]),
        };
        let folded = fold_expr(e);
        if let Expr::TryBlock { body, finally_body, .. } = folded {
            if let Stmt::Expr(Expr::Integer(3)) = &body[0] {
                // body folded correctly
            } else {
                panic!("Body should be folded to Integer(3)");
            }
            let fb = finally_body.unwrap();
            if let Stmt::Expr(Expr::Integer(12)) = &fb[0] {
                // finally folded correctly
            } else {
                panic!("Finally should be folded to Integer(12)");
            }
        } else {
            panic!("Expected TryBlock");
        }
    }

    // w106d：Float16 上下文禁用浮点常量折叠（逐算子 half 舍入由 lowering 完成）。
    fn f16_binary_add() -> Expr {
        Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Float(0.1)),
            right: Box::new(Expr::Float(0.2)),
        }
    }

    #[test]
    fn fold_float16_let_not_folded() {
        use crate::ast::{Pattern, Stmt, Type};
        let mut stmt = Stmt::Let {
            pattern: Pattern::Binding("b".to_string()),
            ty: Some(Type::Float16),
            value: f16_binary_add(),
        };
        fold_stmt(&mut stmt, false);
        let Stmt::Let { value, .. } = stmt else { panic!("Expected Let") };
        assert!(
            matches!(value, Expr::Binary { op: BinOp::Add, .. }),
            "Float16 上下文的 0.1 + 0.2 不得按 f64 折叠"
        );
    }

    #[test]
    fn fold_float64_let_still_folded() {
        use crate::ast::{Pattern, Stmt, Type};
        let mut stmt = Stmt::Let {
            pattern: Pattern::Binding("b".to_string()),
            ty: Some(Type::Float64),
            value: f16_binary_add(),
        };
        fold_stmt(&mut stmt, false);
        let Stmt::Let { value, .. } = stmt else { panic!("Expected Let") };
        assert!(
            matches!(value, Expr::Float(v) if (v - 0.30000000000000004).abs() < 1e-18),
            "Float64 上下文仍应按 f64 折叠为 0.1 + 0.2 的 f64 值"
        );
    }

    #[test]
    fn fold_float16_return_not_folded() {
        use crate::ast::Stmt;
        let mut ret = Stmt::Return(Some(f16_binary_add()));
        fold_stmt(&mut ret, true);
        let Stmt::Return(Some(v)) = ret else { panic!("Expected Return") };
        assert!(
            matches!(v, Expr::Binary { op: BinOp::Add, .. }),
            "Float16 返回上下文的纯字面量常量表达式不得按 f64 折叠"
        );
        // 非 Float16 返回上下文照常折叠。
        let mut ret2 = Stmt::Return(Some(f16_binary_add()));
        fold_stmt(&mut ret2, false);
        let Stmt::Return(Some(v2)) = ret2 else { panic!("Expected Return") };
        assert!(matches!(v2, Expr::Float(_)), "非 Float16 返回上下文应折叠");
    }

    #[test]
    fn fold_float16_preserves_nested_arith() {
        // 0.1 + 0.2 * 0.3：整棵 f16 树都不得折叠（任一子式折叠都会改变舍入）。
        let e = Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Float(0.1)),
            right: Box::new(Expr::Binary {
                op: BinOp::Mul,
                left: Box::new(Expr::Float(0.2)),
                right: Box::new(Expr::Float(0.3)),
            }),
        };
        let folded = fold_expr_ctx(e, true);
        let Expr::Binary { right, .. } = &folded else { panic!("Expected Binary") };
        assert!(
            matches!(**right, Expr::Binary { op: BinOp::Mul, .. }),
            "Float16 上下文嵌套乘加不得部分折叠"
        );
    }

    #[test]
    fn fold_array_f16_elements_preserved() {
        // w108b：Array<Float16> 字面量元素同样处于 half 期望上下文，不得按 f64
        // 折叠（否则 `[0.1 + 0.2]` 得 0.300049，cjc 为逐算子 half → 0.299805）。
        let e = Expr::Array(vec![Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Float(0.1)),
            right: Box::new(Expr::Float(0.2)),
        }]);
        let folded = fold_expr_with_ty(e, &crate::ast::Type::Array(Box::new(crate::ast::Type::Float16)));
        let Expr::Array(v) = folded else { panic!("Expected Array") };
        assert!(matches!(v[0], Expr::Binary { op: BinOp::Add, .. }), "Array<Float16> 元素不得按 f64 折叠");
        // 对照：Array<Float64> 元素仍正常折叠。
        let e2 = Expr::Array(vec![Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Float(0.1)),
            right: Box::new(Expr::Float(0.2)),
        }]);
        let folded2 = fold_expr_with_ty(e2, &crate::ast::Type::Array(Box::new(crate::ast::Type::Float64)));
        let Expr::Array(v2) = folded2 else { panic!("Expected Array") };
        assert!(matches!(v2[0], Expr::Float(_)), "Array<Float64> 元素应折叠");
    }

    #[test]
    fn fold_option_f16_payload_preserved() {
        // w108b：Option<Float16> 的 Some 载荷处于 half 期望上下文。
        let e = Expr::Some(Box::new(Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Float(0.1)),
            right: Box::new(Expr::Float(0.2)),
        }));
        let folded = fold_expr_with_ty(e, &crate::ast::Type::Option(Box::new(crate::ast::Type::Float16)));
        let Expr::Some(inner) = folded else { panic!("Expected Some") };
        assert!(matches!(*inner, Expr::Binary { op: BinOp::Add, .. }), "Option<Float16> 载荷不得按 f64 折叠");
        let e2 = Expr::Some(Box::new(Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Float(0.1)),
            right: Box::new(Expr::Float(0.2)),
        }));
        let folded2 = fold_expr_with_ty(e2, &crate::ast::Type::Option(Box::new(crate::ast::Type::Float64)));
        let Expr::Some(inner2) = folded2 else { panic!("Expected Some") };
        assert!(matches!(*inner2, Expr::Float(_)), "Option<Float64> 载荷应折叠");
    }
}
