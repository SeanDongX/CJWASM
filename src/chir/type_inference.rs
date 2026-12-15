//! 类型推断器 - 遍历 AST 推断表达式类型

use crate::ast::{Expr, Stmt, Type, Function, Program, BinOp, UnaryOp, Pattern};
use std::collections::HashMap;

/// w117b：把一段语句中声明的局部函数（含表达式内嵌块/嵌套局部函数内的）以函数
/// 类型登记进推断作用域。λ 体末尾直接调用体内局部函数时，`infer_expr(Call)`
/// 只查 locals 与顶层签名表；未登记会保守推断为 Int32，与合成函数签名
/// （显式返回 i64）不一致 → call_indirect 类型失配 trap。
pub(crate) fn seed_local_fn_types_in_stmts(stmts: &[Stmt], ctx: &mut TypeInferenceContext) {
    for s in stmts {
        if let Stmt::LocalFunc(f) = s {
            if !ctx.locals.contains_key(f.name.as_str()) {
                let ret = f.return_type.clone().unwrap_or(Type::Unit);
                ctx.add_local(
                    f.name.clone(),
                    Type::Function {
                        params: f.params.iter().map(|p| p.ty.clone()).collect(),
                        ret: Box::new(Some(ret)),
                    },
                );
            }
            seed_local_fn_types_in_stmts(&f.body, ctx);
        } else {
            let mut blocks: Vec<&[Stmt]> = Vec::new();
            crate::chir::lower::for_each_nested_stmt_block(s, &mut |b| blocks.push(b));
            for b in blocks {
                seed_local_fn_types_in_stmts(b, ctx);
            }
        }
    }
}

/// 从函数体推断返回类型：找第一个 Stmt::Return(Some(expr)) 并推断 expr 类型
/// 用于处理没有显式返回类型注解的函数（如 Cangjie 隐式类型推断函数）
pub fn infer_return_type_from_body(body: &[Stmt], ctx: &TypeInferenceContext) -> Option<Type> {
    for stmt in body {
        if let Some(ty) = infer_return_type_from_stmt(stmt, ctx) {
            return Some(ty);
        }
    }
    None
}

fn infer_return_type_from_stmt(stmt: &Stmt, ctx: &TypeInferenceContext) -> Option<Type> {
    match stmt {
        Stmt::Return(Some(expr)) => {
            ctx.infer_expr(expr).ok().filter(|t| !matches!(t, Type::Unit | Type::Nothing))
        }
        Stmt::While { body, .. } | Stmt::Loop { body } | Stmt::For { body, .. } => {
            for s in body {
                if let Some(ty) = infer_return_type_from_stmt(s, ctx) {
                    return Some(ty);
                }
            }
            None
        }
        _ => None,
    }
}

/// 函数签名
#[derive(Debug, Clone)]
pub struct FunctionSignature {
    pub name: String,
    pub params: Vec<Type>,
    pub return_ty: Type,
}

/// 类型推断上下文
#[derive(Clone)]
pub struct TypeInferenceContext {
    /// 局部变量类型表
    pub locals: HashMap<String, Type>,

    /// 函数签名表（单态化后）
    pub functions: HashMap<String, FunctionSignature>,

    /// 结构体字段类型
    pub struct_fields: HashMap<String, HashMap<String, Type>>,

    /// 类字段类型
    pub class_fields: HashMap<String, HashMap<String, Type>>,

    /// w107c：static 字段类型（class/struct，含单态化实例名 → 字段表）。
    /// 仅用于 static 上下文（静态方法/静态初始化块/其内 λ）的裸名类型推断——
    /// `Expr::Var("v")` 在静态作用域内应推断为 static 字段的真实类型而非
    /// 保守 Int32（否则 λ 合成返回类型失配 → call_indirect trap）。
    pub static_fields: HashMap<String, HashMap<String, Type>>,

    /// w107c：静态作用域中 λ 所属的类（镜像 `lambda_owner_class` 的静态版本）。
    /// λ 体内裸引用 static 字段/属性/静态方法时据此推断类型；lowering 端另经
    /// `static_method_class`（λ 名登记）设置 current_static_class 直连全局槽。
    pub lambda_static_class: Option<String>,

    /// 类方法返回类型：class_name → method_name → return_type
    pub class_method_returns: HashMap<String, HashMap<String, Type>>,
    // w154h：类继承父名（供重载精确签名查找沿继承链上溯）与类泛型形参声明序
    //（供返回类型 TypeParam 代换按声明顺序对齐接收者实参）。
    pub class_parents: HashMap<String, String>,
    pub class_type_params: HashMap<String, Vec<String>>,

    /// 当前函数返回类型
    pub current_return_ty: Option<Type>,

    /// 全局变量类型
    pub globals: HashMap<String, Type>,

    /// w165b：多文件显式编译时导入绑定的包标识符（`import p1` 绑定 `p1`，
    /// `import p1 as package1` 绑定 `package1`）。扁平合并无包命名空间，
    /// `pkg.member` 在 CHIR 中按普通字段/方法访问解析会退化为默认值；lowering
    /// 据此把限定访问归一为裸顶层名字引用。
    pub pkg_idents: std::collections::HashSet<String>,

    /// w170a：包标识符 → 声明包全名（`import a.b` 绑定 `b` → `a.b`；
    /// `import p1 as q` 绑定 `q` → `p1`）。供包限定调用 `pkg.f()` 解析到
    /// 合并期生成的包限定别名 `__pkg$<pkg>$f`（跨包同名同元数顶层函数）。
    pub pkg_alias_canon: HashMap<String, String>,

    /// w31a：顶层变量的字面量初值（checked 模式下用于求值全局引用）。
    pub global_consts: HashMap<String, i64>,

    /// w60c：枚举名 → 变体名集合。用于推断 `Enum<T>.Variant[(args)]` 构造
    /// （解析阶段丢弃类型实参后落为 `Var(Enum)` 上的 MethodCall/Field）的
    /// 结果类型，使链式调用 `Enum<T>.Variant(...).method()` 能正确解析。
    pub enum_variants: HashMap<String, std::collections::HashSet<String>>,

    /// w93b(NF11)：枚举名 → 变体名 → 关联值类型（原始形式，可含类型参数）。
    /// match 臂绑定在 `collect_locals_from_expr` 中经此解析真实载荷类型后写入
    /// `locals`，使 λ / 局部函数的捕获分析能看到按正确类型入作用域的臂内绑定。
    /// 此前臂绑定只在 lowering 期写入 `local_ast_types`，捕获分析（基于
    /// `locals`）查不到类型 → 捕获被静默丢弃，λ 体裸引用该名落到错误槽位
    /// （读到闭包指针）。
    pub enum_payloads: HashMap<String, HashMap<String, Type>>,
    /// w93b(NF11)：枚举名 → 泛型类型参数名（载荷类型按实参代入用）。
    pub enum_type_params: HashMap<String, Vec<String>>,

    /// w67a：导入别名 → 真实类型名（`import std.collection.ArrayList as AL`
    /// 记录 `AL → ArrayList`）。解析阶段把别名的使用原样保留到 AST，此处供
    /// 类型推断/降低把别名解析回真实类型，避免容器（ArrayList/HashMap/…）
    /// 别名实例被当作普通泛型结构体、按错误布局访问（D17）。
    pub import_aliases: HashMap<String, String>,

    /// w81c(D18)：类型别名 → 目标类型（`type IntList = ArrayList<Int64>`）。
    /// 解析阶段把别名原样保留到 AST；此处供类型推断/降低把别名展开为真实
    /// 泛型实例（ArrayList<Int64>），使 `IntList()` 构造、方法分派与返回类型
    /// 都走同一单态化路径。
    pub type_aliases: HashMap<String, Type>,

    /// w90b（x05）：泛型扩展的目标类型名 → 其接收者位置类型实参（`extend<T>
    /// ArrayList<T>` → `"ArrayList" → [T]`，占位为 `Struct("T", [])`）。用于在
    /// 调用点把泛型扩展方法返回类型中残留的类型形参按接收者实参代入。
    pub extend_type_args: HashMap<String, Vec<Type>>,

    /// w76b（D4）：接口的泛型类型参数名（`interface I<T>` → ["T"]）。用于按
    /// receiver 的泛型实参代入接口方法声明返回类型（`a: I<Int64>; a.f().value()`
    /// 中 `a.f()` 应推断为 `I<Int64>` 而非保守 Int64）。
    pub type_params_of: HashMap<String, Vec<String>>,

    /// w76b（D4）：接口方法声明签名（接口名 → 方法名 → [(形参类型, 返回类型)]）。
    /// 单独存放（不并入 `functions`），避免泛型接口模板方法污染
    /// `resolve_method_param_ast_tys` 的单态化实例解析（`b.map { s => s.size }`
    /// 必须命中 `GenBox$String.map$Int64` 的 (String)->Int64 而非 `Box.map` 的
    /// 未代入 (T)->U，否则 λ 合成签名失配 trap）。
    pub iface_methods: HashMap<String, HashMap<String, Vec<(Vec<Type>, Type)>>>,

    /// w76b（D2）：构造调用（struct/class init）的候选形参类型列表，按单态化后
    /// 类型名索引。用于 λ 实参收集时注入未标注形参/返回类型——构造 call 不经过
    /// `__X_init` 函数（struct 无 init 函数、class init 在 lowering 期合成），
    /// `functions` 表查不到签名，λ 形参退回默认 Int64，与 `(T)->T` 字段的
    /// call_indirect 签名失配（indirect call type mismatch）。
    pub ctor_param_types: HashMap<String, Vec<Vec<Type>>>,

    /// w76b（D2）：构造调用的字段类型（按字段声明顺序，非 static），作为无
    /// init 参数签名时的回退（`struct S<T> { let f: (T)->T; ... }` 的位置实参
    /// 与字段一一对应）。
    pub ctor_field_types: HashMap<String, Vec<Type>>,

    /// w69a：扫描某个函数（尤其类方法）中的 λ 时，λ 所处的类上下文。用于
    /// λ 合成时捕获 `this`（D5）以及按类字段/方法推断 λ 的返回类型。
    pub lambda_owner_class: Option<String>,

    /// w82f：同名同 arity 的自由函数/静态方法重载表（`name$arity` →
    /// `[(形参 AST 类型, 返回类型, 函数索引)]`，按声明序）。由 `lower_program`
    /// 在分配函数索引后填充；调用点据此按实参静态类型决议，避免 `func_indices`
    /// 的 last-wins 覆盖使同 arity 不同形参类型的重载在运行期一律派发到最后
    /// 一个声明（`f(Int8(1))` 与 `f(UInt8(1))` 都打印后者的值）。
    pub function_overloads: HashMap<String, Vec<(Vec<Type>, Type, u32)>>,

    /// 任务包 #4（2.1b）：`--gc` 模式。为 true 时容器方法的返回类型按 GC 表示
    /// 精确推断（ArrayList<T_ref>.get/remove/first/last → T/Option<T>）；默认路径
    /// 保持历史保守推断（Int64），保证产物逐字节一致。
    pub gc_mode: bool,

    /// b151a：按**函数基名**（不含 `$arity`）汇总的同名重载候选，覆盖不同
    /// arity 的声明（含带默认值形参的重载）。每项为 `(形参表, 返回类型,
    /// 函数索引)`。`function_overloads` 以 `name$arity` 为键，跨 arity 的重载
    /// （如 `f(Int8)` / `f(String, off!: Int64 = 0)`）互不可见，且命名实参缺失
    /// 时无法按声明序补默认值；调用点用本表按实参形状（位置/命名/缺省）做完整
    /// 重载决议，并在静态调用补默认值时直接取形参的默认表达式。
    pub function_overloads_named:
        HashMap<String, Vec<(Vec<crate::ast::Param>, Type, u32)>>,
}

impl TypeInferenceContext {
    /// 创建新的类型推断上下文
    pub fn new() -> Self {
        TypeInferenceContext {
            locals: HashMap::new(),
            functions: HashMap::new(),
            struct_fields: HashMap::new(),
            class_fields: HashMap::new(),
            static_fields: HashMap::new(),
            lambda_static_class: None,
            class_method_returns: HashMap::new(),
            class_parents: HashMap::new(),
            class_type_params: HashMap::new(),
            current_return_ty: None,
            globals: HashMap::new(),
            pkg_idents: std::collections::HashSet::new(),
            pkg_alias_canon: HashMap::new(),
            global_consts: HashMap::new(),
            enum_variants: HashMap::new(),
            enum_payloads: HashMap::new(),
            enum_type_params: HashMap::new(),
            import_aliases: HashMap::new(),
            type_aliases: HashMap::new(),
            extend_type_args: HashMap::new(),
            type_params_of: HashMap::new(),
            iface_methods: HashMap::new(),
            ctor_param_types: HashMap::new(),
            ctor_field_types: HashMap::new(),
            lambda_owner_class: None,
            function_overloads: HashMap::new(),
            gc_mode: crate::chir::gc::gc_mode(),
            function_overloads_named: HashMap::new(),
        }
    }

    /// w76b（D2）：记录构造调用的期望实参类型，供 `collect_call_args_with_ctor_hint`
    /// 给未标注的 λ 形参注入 `(T)->T` 等字段/init 形参类型。
    ///
    /// 记录两份：`ctor_param_types`（init 形参候选，按 arity 选）与
    /// `ctor_field_types`（非 static 字段声明序，作无 init 签名时的回退）。
    fn record_ctor_types(
        ctx: &mut TypeInferenceContext,
        name: &str,
        fields: &[crate::ast::FieldDef],
        init_candidates: Vec<&Vec<crate::ast::Param>>,
        primary: &[crate::ast::Param],
    ) {
        let field_tys: Vec<Type> = fields
            .iter()
            .filter(|f| !f.is_static)
            .map(|f| f.ty.clone())
            .collect();
        ctx.ctor_field_types.insert(name.to_string(), field_tys);
        let mut cands: Vec<Vec<Type>> = init_candidates
            .into_iter()
            .map(|ps| ps.iter().map(|p| p.ty.clone()).collect())
            .collect();
        if cands.is_empty() && !primary.is_empty() {
            cands.push(primary.iter().map(|p| p.ty.clone()).collect());
        }
        if !cands.is_empty() {
            ctx.ctor_param_types.insert(name.to_string(), cands);
        }
    }

    /// w67a：把导入别名解析回真实类型名（无别名则原样返回）。
    pub fn canon_name(&self, name: &str) -> String {
        self.import_aliases.get(name).cloned().unwrap_or_else(|| name.to_string())
    }

    /// w81c(D18)：递归展开类型别名（`Struct("IntList", [])` → `ArrayList<Int64>`）。
    /// `Struct(name, [])` 命中别名表时替换为目标类型并继续展开；其余保持结构、
    /// 仅递归展开类型实参。深度上限避免别名环（sema 已拒绝环，这里只做兜底）。
    pub fn expand_type_alias(&self, t: &Type) -> Type {
        self.expand_type_alias_depth(t, 0)
    }

    fn expand_type_alias_depth(&self, t: &Type, depth: usize) -> Type {
        if depth > 32 {
            return t.clone();
        }
        match t {
            Type::Struct(name, args) if args.is_empty() => {
                if let Some(target) = self.type_aliases.get(name) {
                    return self.expand_type_alias_depth(target, depth + 1);
                }
                Type::Struct(name.clone(), vec![])
            }
            Type::Struct(name, args) => Type::Struct(
                name.clone(),
                args.iter().map(|a| self.expand_type_alias_depth(a, depth + 1)).collect(),
            ),
            Type::Array(e) => Type::Array(Box::new(self.expand_type_alias_depth(e, depth + 1))),
            Type::VArray(e, n) => Type::VArray(Box::new(self.expand_type_alias_depth(e, depth + 1)), *n),
            Type::Option(e) => Type::Option(Box::new(self.expand_type_alias_depth(e, depth + 1))),
            Type::Result(a, b) => Type::Result(
                Box::new(self.expand_type_alias_depth(a, depth + 1)),
                Box::new(self.expand_type_alias_depth(b, depth + 1)),
            ),
            Type::Slice(e) => Type::Slice(Box::new(self.expand_type_alias_depth(e, depth + 1))),
            Type::Map(k, v) => Type::Map(
                Box::new(self.expand_type_alias_depth(k, depth + 1)),
                Box::new(self.expand_type_alias_depth(v, depth + 1)),
            ),
            Type::Tuple(ts) => Type::Tuple(
                ts.iter().map(|x| self.expand_type_alias_depth(x, depth + 1)).collect(),
            ),
            Type::Function { params, ret } => Type::Function {
                params: params.iter().map(|p| self.expand_type_alias_depth(p, depth + 1)).collect(),
                ret: Box::new(ret.as_ref().as_ref().map(|r| self.expand_type_alias_depth(r, depth + 1))),
            },
            other => other.clone(),
        }
    }

    /// 从程序构建上下文
    /// w71c（D10）：整型常量表达式求值（仅 Int64 字面量、已折叠 const 名、
    /// 基本整数运算）；不可折叠返回 None。
    fn fold_const_int(e: &Expr, consts: &HashMap<String, i64>) -> Option<i64> {
        match e {
            Expr::Integer(n) => Some(*n),
            // w81a(D9)：超出 i64 范围的十进制字面量已按回绕位模式存放为 u64。
            Expr::IntegerOverflow(v, _) => Some(*v as i64),
            Expr::Var(name) => consts.get(name.as_str()).copied(),
            Expr::Unary { op, expr } => {
                let v = Self::fold_const_int(expr, consts)?;
                match op {
                    UnaryOp::Neg => Some(v.wrapping_neg()),
                    UnaryOp::BitNot => Some(!v),
                    _ => None,
                }
            }
            Expr::Binary { op, left, right } => {
                let a = Self::fold_const_int(left, consts)?;
                let b = Self::fold_const_int(right, consts)?;
                match op {
                    BinOp::Add => Some(a.wrapping_add(b)),
                    BinOp::Sub => Some(a.wrapping_sub(b)),
                    BinOp::Mul => Some(a.wrapping_mul(b)),
                    BinOp::Div => {
                        if b == 0 { None } else { a.checked_div(b) }
                    }
                    BinOp::Mod => {
                        if b == 0 { None } else { a.checked_rem(b) }
                    }
                    BinOp::Shl => {
                        if !(0..64).contains(&b) { None } else { a.checked_shl(b as u32) }
                    }
                    BinOp::Shr => {
                        if !(0..64).contains(&b) { None } else { a.checked_shr(b as u32) }
                    }
                    BinOp::BitAnd => Some(a & b),
                    BinOp::BitOr => Some(a | b),
                    BinOp::BitXor => Some(a ^ b),
                    BinOp::Pow => {
                        if !(0..63).contains(&b) { None } else { a.checked_pow(b as u32) }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub fn from_program(program: &Program) -> Self {
        // w185a：无返回标注的函数/方法返回类型由 sema 预分析推断（与 lower 的
        // `func_return_types` 同口径）。此前本上下文只读显式标注，使重载运算符
        // （如 `operator func <(other) { C(...) }` 无标注）在 `class_method_returns`
        // 中记为 Unit → 比较链上的字段读取按 Int32 打印对象指针。此处一次
        // 取得推断表，供下方函数/方法签名登记。
        let inferred_rets = crate::sema::analyze(program).inferred_return_types;
        // w165b：收集导入绑定的包标识符（小写开头；大写末段模块绑定的是类型）。
        fn pkg_like(s: &str) -> bool {
            !s.chars().next().map_or(true, |c| c.is_ascii_uppercase())
        }
        let mut pkg_idents: std::collections::HashSet<String> = std::collections::HashSet::new();
        // w170a：包标识符 → 声明包全名（供包限定调用解析到 `__pkg$<pkg>$f` 别名）。
        let mut pkg_alias_canon: HashMap<String, String> = HashMap::new();
        for imp in &program.imports {
            if imp.wildcard {
                continue;
            }
            // w174a：`Import.alias` 仅在独立 `import a.b as q` 时是包别名；
            // 分组项别名编码（含 \u{1}）不能当作包标识符。
            let plain_alias = imp
                .alias
                .as_deref()
                .filter(|a| !a.contains('\u{1}'))
                .map(|s| s.to_string());
            // `import a.b` / `import a.b as q`：绑定末段或别名 → 声明包 `a.b`。
            if !imp.module_path.is_empty() {
                let canon = imp.module_path.join(".");
                // w199a：显式别名（`import pkg as O`）绑定的是包还是类型，取决于被
                // 导入目标的末段——末段小写（pkg_like）为包，大写为类型；别名本身
                // 的字母大小写与绑定类别无关（`import pkg as O` 的 O 仍是包）。
                // 此前按别名自身的 pkg_like 判定，使大写包别名 O 不被登记为包标识符，
                // `O.func()` 退化到未知方法占位/错误解析（05.1.1.1 a01/a02）。
                let target_is_pkg = imp
                    .module_path
                    .last()
                    .map(|l| pkg_like(l))
                    .unwrap_or(false);
                let ident = plain_alias.clone().or_else(|| imp.module_path.last().cloned());
                if let Some(ident) = ident {
                    if pkg_like(&ident) || (plain_alias.is_some() && target_is_pkg) {
                        pkg_idents.insert(ident.clone());
                        pkg_alias_canon.insert(ident, canon);
                    }
                }
            }
            // 分组导入 `import {p1, p2 as q, p3.f as g}`：无点且小写开头的裸项
            // 为包绑定；`p1 as q` 只绑定别名 q（→ 声明包 p1）。
            if imp.module_path.is_empty() {
                if let Some(items) = &imp.items {
                    let pairs = crate::pipeline::grouped_item_alias_pairs(imp.alias.as_deref());
                    let aliased: std::collections::HashSet<&str> = pairs
                        .iter()
                        .flat_map(|(o, a)| [o.as_str(), a.as_str()])
                        .collect();
                    for it in items {
                        if !it.contains('.') && pkg_like(it) && !aliased.contains(it.as_str()) {
                            pkg_idents.insert(it.clone());
                            pkg_alias_canon
                                .entry(it.clone())
                                .or_insert_with(|| it.clone());
                        }
                    }
                    for (orig, alias) in &pairs {
                        if !orig.contains('.') && pkg_like(orig) {
                            pkg_idents.insert(alias.clone());
                            pkg_alias_canon.insert(alias.clone(), orig.clone());
                        }
                    }
                }
            }
        }
        let mut ctx = Self::new();
        ctx.pkg_idents = pkg_idents;
        ctx.pkg_alias_canon = pkg_alias_canon;

        // w67a：收集导入别名映射（`import a.b.Item as X` → X → Item）。
        for imp in &program.imports {
            if let Some(a) = &imp.alias {
                if let Some(last) = imp.items.as_ref()
                    .and_then(|v| v.last())
                    .map(|s| s.rsplit('.').next().unwrap_or(s.as_str()))
                    .or_else(|| imp.module_path.last().map(|s| s.as_str()))
                {
                    ctx.import_aliases.insert(a.clone(), last.to_string());
                }
            }
        }

        // w81c(D18)：收集类型别名映射（`type IntList = ArrayList<Int64>`）。
        for (name, target) in &program.type_aliases {
            ctx.type_aliases.insert(name.clone(), target.clone());
        }

        // w186a：顶层函数签名先行登记。此前常量初始化式在函数签名之前推断，
        // `let foo = someFunc`（函数值）/`var r = f()`（调用返回类型）因查不到
        // 函数签名而被保守推断为整型占位。仅登记无类型参数的顶层函数（与下方
        // 「收集函数签名」同口径），后续同名插入为幂等。
        for func in &program.functions {
            if !func.type_params.is_empty() || func.extern_import.is_some() {
                continue;
            }
            let ret_ty = func.return_type.clone()
                .or_else(|| inferred_rets.get(&func.name).cloned())
                .unwrap_or(Type::Unit);
            let sig = FunctionSignature {
                name: func.name.clone(),
                params: func.params.iter().map(|p| p.ty.clone()).collect(),
                return_ty: ret_ty,
            };
            let mangled = format!("{}${}", func.name, func.params.len());
            ctx.functions.entry(mangled).or_insert_with(|| sig.clone());
            ctx.functions.entry(func.name.clone()).or_insert(sig);
        }

        // w31a：顶层变量（program.constants）——记录类型，字面量初值记入
        // global_consts，供 checked 模式求值全局引用。
        // w62a：仅对不可变绑定（`const`/`let`）记录字面量初值；`var` 顶层
        // 绑定可被运行时赋值，必须走真实全局槽读取（否则内联旧值）。
        // w62a：无类型注解时 parser 以 Int64 占位（"codegen 可依 init 推断"），
        // 此处按初始化表达式的可推断类型修正，使 String/Float/Bool/Array 等
        // 顶层绑定的全局槽获得正确 wasm 类型（按声明序，可引用先前绑定）。
        // w186a：多轮传播——`let copy = other` 的 other 若在合并序中靠后
        // （或位于另一文件），首轮查不到类型；迭代到不动点使拷贝链/元组/
        // 函数调用初始化式都得到真实类型（此前一律 Int64 占位，跨文件
        // `let t2 = t1` 的下标读取按 i64 解释得垃圾值）。
        let mut resolved: Vec<Type> = program.constants.iter().map(|c| c.ty.clone()).collect();
        let passes = program.constants.len().min(64) + 2;
        for _pass in 0..passes {
            let mut changed = false;
            for (i, c) in program.constants.iter().enumerate() {
                if resolved[i] == Type::Int64 {
                    if let Ok(inferred) = ctx.infer_expr(&c.init) {
                        if !matches!(
                            inferred,
                            Type::Int64 | Type::Int32 | Type::Unit | Type::Nothing
                        ) && resolved[i] != inferred
                        {
                            resolved[i] = inferred;
                            changed = true;
                        }
                    }
                }
                // 立即发布，使同轮后续常量与下一轮都能解析引用。
                ctx.globals.insert(c.name.clone(), resolved[i].clone());
            }
            if !changed {
                break;
            }
        }
        for (c, ty) in program.constants.iter().zip(resolved.iter()) {
            ctx.globals.insert(c.name.clone(), ty.clone());
            if !c.is_mut {
                let int_like = matches!(
                    ty,
                    Type::Int8 | Type::Int16 | Type::Int32 | Type::Int64 | Type::IntNative
                        | Type::UInt8 | Type::UInt16 | Type::UInt32 | Type::UInt64 | Type::UIntNative
                );
                if int_like {
                    // w71c（D10）：整型 const/let 链按声明序常量折叠（字面量、已折叠的
                    // 前序 const、整数二元/一元运算），使 `static const X = C + 1` 等
                    // 在静态初始化期（早于 __init_globals）也得到正确值，与 cjc 的
                    // 编译期 const 语义一致。任一操作数不可折叠则不内联（走全局槽）。
                    if let Some(v) = Self::fold_const_int(&c.init, &ctx.global_consts) {
                        ctx.global_consts.insert(c.name.clone(), v);
                    }
                }
            }
        }

        // 收集函数签名（支持重载：用 name$arity 修饰名额外注册一份）
        for func in &program.functions {
            // w185a：无标注时取 sema 推断返回类型（含运算符重载）。
            let ret_ty = func.return_type.clone()
                .or_else(|| inferred_rets.get(&func.name).cloned())
                .unwrap_or(Type::Unit);
            let sig = FunctionSignature {
                name: func.name.clone(),
                params: func.params.iter().map(|p| p.ty.clone()).collect(),
                return_ty: ret_ty.clone(),
            };
            // 修饰名（精确匹配重载版本）
            let mangled = format!("{}${}", func.name, func.params.len());
            ctx.functions.insert(mangled, sig.clone());
            // 原名（保留，供非重载场景使用）
            ctx.functions.entry(func.name.clone()).or_insert(sig);

            // 如果函数名包含 "."，说明是 struct/class 方法（如 "Point.distance"）
            // 注册到 class_method_returns 供 infer_method_return 使用
            if let Some(dot_pos) = func.name.find('.') {
                let type_name = &func.name[..dot_pos];
                let method_name = &func.name[dot_pos + 1..];
                ctx.class_method_returns
                    .entry(type_name.to_string())
                    .or_default()
                    .entry(method_name.to_string())
                    .or_insert(ret_ty);
            }
        }

        // 收集结构体字段
        for struct_def in &program.structs {
            let mut fields = HashMap::new();
            for field in &struct_def.fields {
                fields.insert(field.name.clone(), field.ty.clone());
            }
            ctx.struct_fields.insert(struct_def.name.clone(), fields);
            // w107c：static 字段类型表（struct 静态上下文裸名推断用）。
            let mut sfields = HashMap::new();
            for field in struct_def.fields.iter().filter(|f| f.is_static) {
                sfields.insert(field.name.clone(), field.ty.clone());
            }
            ctx.static_fields.insert(struct_def.name.clone(), sfields);
            // w76b（D2）：构造实参期望类型（字段声明序 + init 形参候选）。
            Self::record_ctor_types(
                &mut ctx,
                &struct_def.name,
                &struct_def.fields,
                struct_def.inits.iter().map(|i| &i.params).collect(),
                &struct_def.primary_ctor_params,
            );
        }

        // w60c：枚举名 → 变体名集合（用于枚举变体构造的类型推断）
        for enum_def in &program.enums {
            let variants: std::collections::HashSet<String> =
                enum_def.variants.iter().map(|v| v.name.clone()).collect();
            ctx.enum_variants.insert(enum_def.name.clone(), variants);
            // w93b(NF11)：记录变体载荷类型与泛型参数，供 match 臂绑定的类型收集。
            let mut payloads: HashMap<String, Type> = HashMap::new();
            for v in &enum_def.variants {
                if let Some(p) = &v.payload {
                    payloads.insert(v.name.clone(), p.clone());
                }
            }
            ctx.enum_payloads.insert(enum_def.name.clone(), payloads);
            ctx.enum_type_params
                .insert(enum_def.name.clone(), enum_def.type_params.clone());
        }

        // Range 虚拟结构体字段（w58c：新增 step / inclusive，与 lower.rs 布局一致）
        {
            let mut range_fields = HashMap::new();
            range_fields.insert("start".to_string(), Type::Int64);
            range_fields.insert("end".to_string(), Type::Int64);
            range_fields.insert("step".to_string(), Type::Int64);
            range_fields.insert("inclusive".to_string(), Type::Int64);
            ctx.struct_fields.insert("Range".to_string(), range_fields);
        }

        // 注册 extend 方法签名
        for ext in &program.extends {
            // w90b（x05）：记录泛型扩展的接收者类型实参（占位形式），供调用点按
            // 接收者实际类型实参代入扩展方法返回类型。
            if !ext.type_args.is_empty() {
                ctx.extend_type_args
                    .insert(ext.target_type.clone(), ext.type_args.clone());
            }
            for method in &ext.methods {
                let ret_ty = method.return_type.clone()
                    .or_else(|| inferred_rets.get(&method.name).cloned())
                    .unwrap_or(Type::Unit);
                let sig = FunctionSignature {
                    name: method.name.clone(),
                    params: method.params.iter().map(|p| p.ty.clone()).collect(),
                    return_ty: ret_ty.clone(),
                };
                let mangled = format!("{}${}", method.name, method.params.len());
                ctx.functions.insert(mangled, sig.clone());
                ctx.functions.entry(method.name.clone()).or_insert(sig);

                if let Some(dot_pos) = method.name.find('.') {
                    let type_name = &method.name[..dot_pos];
                    let method_name = &method.name[dot_pos + 1..];
                    ctx.class_method_returns
                        .entry(type_name.to_string())
                        .or_default()
                        .entry(method_name.to_string())
                        .or_insert(ret_ty);
                }
            }
        }

        // 收集类字段 + 类方法签名
        for class_def in &program.classes {
            let mut fields = HashMap::new();
            for field in &class_def.fields {
                fields.insert(field.name.clone(), field.ty.clone());
            }
            // w88b：类名形式主构造函数（`class C { C(public var x: Int64) {} }`）的
            // 成员变量参数隐式定义实例字段，但 parser 不把它们放入 `cls.fields`
            //（保持 sema 6.1.2.1(16) 的「构造函数外声明」判定）。此处按
            // member_param_flags 合成这些字段，使方法/构造体内的裸引用可推断类型。
            for init in class_def.init.iter().chain(class_def.inits.iter()) {
                for (p, flag) in init.params.iter().zip(init.member_param_flags.iter()) {
                    if *flag {
                        fields.entry(p.name.clone()).or_insert_with(|| p.ty.clone());
                    }
                }
            }
            ctx.class_fields.insert(class_def.name.clone(), fields);
            // w107c：static 字段类型表（静态上下文裸名推断用，见 `static_fields`）。
            let mut sfields = HashMap::new();
            for field in class_def.fields.iter().filter(|f| f.is_static) {
                sfields.insert(field.name.clone(), field.ty.clone());
            }
            ctx.static_fields.insert(class_def.name.clone(), sfields);
            // w76b（D2）：构造实参期望类型（字段声明序 + init 形参候选）。
            Self::record_ctor_types(
                &mut ctx,
                &class_def.name,
                &class_def.fields,
                class_def
                    .init
                    .iter()
                    .map(|i| &i.params)
                    .chain(class_def.inits.iter().map(|i| &i.params))
                    .collect(),
                &class_def.primary_ctor_params,
            );

            // w154h：登记父类名与泛型形参声明序。
            if let Some(pn) = class_def.extends.clone() {
                ctx.class_parents.insert(class_def.name.clone(), pn);
            }
            ctx.class_type_params
                .insert(class_def.name.clone(), class_def.type_params.clone());

            let mut method_returns = HashMap::new();
            for method in &class_def.methods {
                let full_name = &method.func.name; // "ClassName.methodName"
                let short_name = full_name.strip_prefix(&format!("{}.", class_def.name))
                    .unwrap_or(full_name);
                // w185a：无标注的方法（含重载运算符）取 sema 推断返回类型。
                let ret_ty = method.func.return_type.clone()
                    .or_else(|| inferred_rets.get(full_name).cloned())
                    .unwrap_or(Type::Unit);
                method_returns.insert(short_name.to_string(), ret_ty.clone());

                // 注册完整签名到 functions（含 this 参数）
                let sig = FunctionSignature {
                    name: full_name.clone(),
                    params: method.func.params.iter().map(|p| p.ty.clone()).collect(),
                    return_ty: ret_ty.clone(),
                };
                let mangled = format!("{}${}", full_name, method.func.params.len());
                ctx.functions.insert(mangled, sig.clone());
                ctx.functions.entry(full_name.clone()).or_insert(sig);
            }
            ctx.class_method_returns.insert(class_def.name.clone(), method_returns);
        }

        // w76b（D4）：接口方法声明签名 + 泛型类型参数名。接口 receiver 上的链式
        // 调用（`a: I<Int64>; a.f().value()`）此前在 infer_method_return 中无
        // 声明可查，保守返回 Int64，使外层 `.value()` 无法解析（输出 Empty）。
        // 单独存入 iface_methods（不并入 functions）。
        for it in &program.interfaces {
            ctx.type_params_of
                .insert(it.name.clone(), it.type_params.clone());
            let entry = ctx.iface_methods.entry(it.name.clone()).or_default();
            for m in &it.methods {
                if m.is_static {
                    continue;
                }
                entry.entry(m.name.clone()).or_default().push((
                    m.params.iter().map(|p| p.ty.clone()).collect(),
                    m.return_type.clone().unwrap_or(Type::Unit),
                ));
            }
        }

        // 继承合并：将父类字段 + 方法签名传播到子类（多轮直到稳定）
        let class_extends: HashMap<String, Option<String>> = program.classes.iter()
            .map(|c| (c.name.clone(), c.extends.clone()))
            .collect();
        for _ in 0..10 {
            let mut changed = false;
            for class_def in &program.classes {
                let mut parent = class_def.extends.clone();
                while let Some(ref parent_name) = parent {
                    if let Some(parent_fields) = ctx.class_fields.get(parent_name).cloned() {
                        let child_fields = ctx.class_fields.get_mut(&class_def.name).unwrap();
                        for (name, ty) in parent_fields {
                            if !child_fields.contains_key(&name) {
                                child_fields.insert(name, ty);
                                changed = true;
                            }
                        }
                    }
                    if let Some(parent_methods) = ctx.class_method_returns.get(parent_name).cloned() {
                        let child_methods = ctx.class_method_returns.get_mut(&class_def.name).unwrap();
                        for (name, ret_ty) in parent_methods {
                            child_methods.entry(name).or_insert(ret_ty);
                        }
                    }
                    parent = class_extends.get(parent_name).and_then(|p| p.clone());
                }
            }
            if !changed { break; }
        }

        ctx
    }

    /// 添加局部变量
    pub fn add_local(&mut self, name: String, ty: Type) {
        self.locals.insert(name, ty);
    }

    /// 获取局部变量类型
    pub fn get_local(&self, name: &str) -> Option<&Type> {
        self.locals.get(name)
    }

    /// w107c：静态作用域内裸名 `name` 的成员类型——先查 static 字段，再查
    /// static prop getter（`<Cls>.__get_<name>` 的返回类型）。`cls` 为当前
    /// static 上下文类（静态方法或其内 λ）。
    pub fn static_member_ty(&self, cls: &str, name: &str) -> Option<Type> {
        if let Some(ty) = self.static_fields.get(cls).and_then(|m| m.get(name)) {
            return Some(ty.clone());
        }
        self.class_method_returns
            .get(cls)
            .and_then(|m| m.get(format!("__get_{}", name).as_str()))
            .cloned()
    }

    /// w88c（D2）：裸枚举变体名（`A` / `B(5)` 中的 `B`）→ 所属枚举名。
    /// 枚举之间变体名通常唯一；若重名按枚举名排序取首个以保证确定性。
    pub fn enum_name_of_variant(&self, variant: &str) -> Option<String> {
        let mut names: Vec<&String> = self
            .enum_variants
            .iter()
            .filter(|(_, vs)| vs.contains(variant))
            .map(|(k, _)| k)
            .collect();
        names.sort();
        names.first().map(|s| (*s).clone())
    }

    /// 推断表达式类型
    pub fn infer_expr(&self, expr: &Expr) -> Result<Type, String> {
        match expr {
            // 字面量
            Expr::Integer(_) => Ok(Type::Int64),
            // w126b：无符号 64 位后缀按 UInt64 定型（词法对 `18446744073709551615u64`
            // 保留 i64 回绕位模式，此前一律推断 Int64 使插值/toString 打成负数）。
            // 其余后缀保持 Int64（值域内符号性不影响 wasm 表示，历史口径不变）。
            // w165a：带整型后缀的字面量按后缀定型（`3u8` 是 UInt8 而非 Int64）。
            // 此前仅 `u64` 特判、其余一律 Int64，使同 arity 数值重载（`getBit`
            // 的 8 个宽度变体等）按 Int64 实参错配/平手，派发到错误宽度（a11
            // 位运算簇运行期断言失败）。
            Expr::IntegerSuffixed(_, s) => Ok(s.ty()),
            // w81a(D9)：超 i64 范围、以回绕位模式存放的十进制字面量
            //（如 `9223372036854775808` / `-9223372036854775808` 的量值）。
            // 此前未处理落到 `_` 兜底推断为 Int32，导致 lowering 时按 i32 常量
            // 截断（i64::MIN as i32 == 0），使 `-9223372036854775808` 得 0。
            // w126b：带显式后缀时按后缀定型（`9223372036854775808u64` 是 UInt64，
            // 插值/toString 应走无符号十进制；此前恒按 Int64 打成负数）。
            Expr::IntegerOverflow(_, s) => Ok(s.map(|s| s.ty()).unwrap_or(Type::Int64)),
            Expr::Float(_) => Ok(Type::Float64),
            Expr::Float32(_) => Ok(Type::Float32),
            // w65c：带 `f32`/`f64`/`f16` 后缀的浮点字面量此前未处理，落到
            // `_` 兜底推断为 Int64，使 `1.0f64 / 3.0f64` 走整数除法检查
            // （误抛 ArithmeticException）。按后缀给出真实类型。
            Expr::FloatSuffixed(_, s) => Ok(s.ty()),
            Expr::Bool(_) => Ok(Type::Bool),
            Expr::Rune(_) => Ok(Type::Rune),
            Expr::String(_) => Ok(Type::String),
            Expr::Interpolate(_) => Ok(Type::String),

            // 变量
            Expr::Var(name) => {
                // 先查局部变量
                if let Some(ty) = self.locals.get(name) {
                    return Ok(ty.clone());
                }
                // w184a：`import p.x as y` 的变量别名按原名解析（全局槽/类型表
                // 以原名为键）。局部绑定优先，故仅在局部未命中时改写。
                let canon = self.canon_name(name);
                let name: &String = if canon != *name { &canon } else { name };
                // 再查全局变量
                if let Some(ty) = self.globals.get(name) {
                    return Ok(ty.clone());
                }
                // w186a：裸名指向顶层函数（作值引用，`let f = someFunc`）→ 函数
                // 类型。此前落到底部兜底 Int32，使函数值全局绑定/参数的类型与
                // wasm 表示（i32 闭包指针）不一致。
                if let Some(sig) = self.functions.get(name) {
                    return Ok(Type::Function {
                        params: sig.params.clone(),
                        ret: Box::new(Some(sig.return_ty.clone())),
                    });
                }
                // w107c：静态作用域（静态方法/静态初始化块及其 λ）内裸引用
                // static 字段/属性 → 真实声明类型。此前未知名保守推断为 Int32，
                // λ 合成函数返回类型随之失配（indirect call type mismatch）。
                // 实例 λ 也检查所属类的 static 成员（静态成员在实例方法体内
                // 同样裸名可见，lowering 端已按静态全局槽解析）。
                if let Some(cls) = self
                    .lambda_static_class
                    .as_deref()
                    .or(self.lambda_owner_class.as_deref())
                {
                    if let Some(ty) = self.static_member_ty(cls, name) {
                        return Ok(ty);
                    }
                }
                // 数学常量
                if matches!(name.as_str(), "PI" | "E" | "TAU" | "INF" | "INFINITY" | "NEG_INF" | "NEG_INFINITY" | "NAN") {
                    return Ok(Type::Float64);
                }
                // 类/结构体名称 → 类型引用
                if self.struct_fields.contains_key(name.as_str())
                    || self.class_fields.contains_key(name.as_str())
                {
                    return Ok(Type::Struct(name.clone(), vec![]));
                }
                // w88c（D2）：裸枚举变体作接收者（`A.label()`）→ 枚举类型，
                // 使实例方法能按枚举派发（此前保守推断为 Int32 → 静默返回默认值）。
                if let Some(en) = self.enum_name_of_variant(name) {
                    return Ok(Type::Struct(en, vec![]));
                }
                // 未知变量保守推断为对象引用 (I32)，避免 lowering 失败
                Ok(Type::Int32)
            }

            // w178a：管道操作符 `e1 |> e2` ≡ `e2(e1)`，结果类型为 RHS 函数值的
            // 返回类型。按等价调用形态复用既有推断（与 lowering 的分派一致）：
            // 裸名 → Call；方法引用 → MethodCall；其余取 RHS 函数类型 ret。
            Expr::Binary { op: BinOp::Pipeline, left, right } => {
                // p12：std.collection 柯里化自由函数的结果类型与 lowering 对齐。
                // `x |> concat(y)` → Array（元素取 x 的元素类型）；`x |> collectArray`
                // 且 x 为 Array 时为 x 自身类型。
                if let Expr::Call { name, args, named_args, .. } = right.as_ref() {
                    if name == "concat" && args.len() == 1 && named_args.is_empty() {
                        if let Ok(Type::Array(e)) = self.infer_expr(left) {
                            return Ok(Type::Array(e));
                        }
                    }
                }
                if let Expr::Var(n) = right.as_ref() {
                    if n == "collectArray" {
                        let lt = self.infer_expr(left)?;
                        if matches!(lt, Type::Array(_)) {
                            return Ok(lt);
                        }
                    }
                }
                // w179a：其余 std.collection 柯里化自由函数 pipe 形态的结果类型，
                // 与 lowering（try_lower_pipeline_std_free）的分派保持一致：
                //   x |> map(λ)            → Array<λ.ret>
                //   x |> filter(λ)         → Array<x.elem>
                //   x |> forEach(λ)        → Unit
                //   x |> flatMap(λ)        → Array<λ.ret.elem>
                //   x |> count / count()   → Int64
                //   x |> collectHashSet    → HashSet<x.elem>
                //   x |> collectArrayList  → ArrayList<x.elem>
                if let Ok(left_ty) = self.infer_expr(left) {
                    let iter_elem: Option<Type> = match &left_ty {
                        Type::Array(e) => Some((**e).clone()),
                        Type::Struct(n, a)
                            if matches!(
                                n.as_str(),
                                "ArrayList"
                                    | "ArrayStack"
                                    | "LinkedList"
                                    | "HashSet"
                                    | "Set"
                                    | "Collection"
                                    | "ReadOnlySet"
                                    | "ReadOnlyCollection"
                                    | "Iterable"
                                    | "ReadOnlyIterable"
                            ) =>
                        {
                            a.first().cloned()
                        }
                        _ => None,
                    };
                    let lam_ret = |this: &Self, lam: &Expr| -> Option<Type> {
                        match this.infer_expr(lam) {
                            Ok(Type::Function { ret, .. }) => ret.as_ref().as_ref().cloned(),
                            _ => None,
                        }
                    };
                    match right.as_ref() {
                        Expr::Var(n) if n == "count" => return Ok(Type::Int64),
                        // w182a：`x |> first/min/max` → Option<elem>。
                        Expr::Var(n) if matches!(n.as_str(), "first" | "min" | "max" | "last") => {
                            if let Some(e) = &iter_elem {
                                return Ok(Type::Option(Box::new(e.clone())));
                            }
                        }
                        Expr::Var(n) if n == "collectHashSet" => {
                            if let Some(e) = &iter_elem {
                                return Ok(Type::Struct("HashSet".to_string(), vec![e.clone()]));
                            }
                        }
                        Expr::Var(n) if n == "collectArrayList" => {
                            if let Some(e) = &iter_elem {
                                return Ok(Type::Struct("ArrayList".to_string(), vec![e.clone()]));
                            }
                        }
                        Expr::Call { name, args, named_args, type_args } if named_args.is_empty() => {
                            match name.as_str() {
                                "count" if args.is_empty() => return Ok(Type::Int64),
                                // w182a：`x |> fold<T,R>(init, op)` → R。
                                "fold" if args.len() == 2 => {
                                    if let Some(r) = type_args
                                        .as_ref()
                                        .and_then(|ta| ta.last().cloned())
                                        .or_else(|| lam_ret(self, &args[1]))
                                    {
                                        return Ok(r);
                                    }
                                }
                                // w182a：`x |> zip(that)` → Array<(elem, that_elem)>。
                                "zip" if args.len() == 1 => {
                                    if let Some(e) = &iter_elem {
                                        if let Ok(Type::Array(be)) = self.infer_expr(&args[0]) {
                                            return Ok(Type::Array(Box::new(Type::Tuple(vec![
                                                e.clone(),
                                                (*be).clone(),
                                            ]))));
                                        }
                                    }
                                }
                                "map" if args.len() == 1 && iter_elem.is_some() => {
                                    let r = lam_ret(self, &args[0]).unwrap_or(Type::Int64);
                                    return Ok(Type::Array(Box::new(r)));
                                }
                                "filter" if args.len() == 1 => {
                                    if let Some(e) = &iter_elem {
                                        return Ok(Type::Array(Box::new(e.clone())));
                                    }
                                }
                                "forEach" if args.len() == 1 && iter_elem.is_some() => {
                                    return Ok(Type::Unit);
                                }
                                "flatMap" if args.len() == 1 && iter_elem.is_some() => {
                                    if let Some(Type::Array(inner)) = lam_ret(self, &args[0]) {
                                        return Ok(Type::Array(inner));
                                    }
                                }
                                // w222a：柯里化谓词/端点（lowering 见
                                // try_lower_pipeline_std_free 与 lower_array_*）：
                                // contains/all/any/none → Bool；at/reduce → Option<elem>。
                                "contains" | "all" | "any" | "none"
                                    if args.len() == 1 =>
                                {
                                    return Ok(Type::Bool);
                                }
                                "at" | "reduce" if args.len() == 1 => {
                                    if let Some(e) = &iter_elem {
                                        return Ok(Type::Option(Box::new(e.clone())));
                                    }
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
                let equiv = match right.as_ref() {
                    Expr::Var(name) => Some(Expr::Call {
                        name: name.clone(),
                        type_args: None,
                        args: vec![left.as_ref().clone()],
                        named_args: vec![],
                    }),
                    Expr::Field { object, field } => Some(Expr::MethodCall {
                        object: object.clone(),
                        method: field.clone(),
                        args: vec![left.as_ref().clone()],
                        named_args: vec![],
                        type_args: None,
                        optional: false,
                    }),
                    _ => None,
                };
                match equiv {
                    Some(e) => self.infer_expr(&e),
                    None => {
                        let rt = self.infer_expr(right)?;
                        Ok(match rt {
                            Type::Function { ret, .. } => {
                                ret.as_ref().as_ref().cloned().unwrap_or(Type::Unit)
                            }
                            _ => Type::Int64,
                        })
                    }
                }
            }

            // 二元运算
            Expr::Binary { op, left, right } => {
                let left_ty = self.infer_expr(left)?;
                let right_ty = self.infer_expr(right)?;
                // w139c：无后缀浮点字面量按对侧 Float32/Float16 上下文定型。
                // cjc 1.0.5 实测 `let m: Float32 = …; m * 1.5` 以 f32 计算、结果
                // 为 f32（字面量在任意一侧，`1.5 * m` 亦然）；此前字面量默认
                // Float64，使整个表达式按 f64 计算（大数不溢出为 inf、精度口径
                // 与 cjc 不同）。
                if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) {
                    if Self::is_ctx_float_literal(left)
                        && matches!(right_ty, Type::Float32 | Type::Float16)
                    {
                        return Ok(right_ty);
                    }
                    if Self::is_ctx_float_literal(right)
                        && matches!(left_ty, Type::Float32 | Type::Float16)
                    {
                        return Ok(left_ty);
                    }
                }
                self.infer_binary_result(op, &left_ty, &right_ty)
            }

            // 一元运算
            Expr::Unary { op, expr } => {
                let expr_ty = self.infer_expr(expr)?;
                self.infer_unary_result(op, &expr_ty)
            }

            // w53a：自增/自减。cjc 中后缀 `x++`/`x--` 的结果类型为 Unit，
            // 前缀形式返回操作数类型（前缀在 sema 已被拒绝）。此处与 sema 对齐，
            // 使 `let u = x++` 的 u 推断为 Unit（打印为 "()"）。
            Expr::PostfixIncr(_) | Expr::PostfixDecr(_) => Ok(Type::Unit),
            Expr::PrefixIncr(inner) | Expr::PrefixDecr(inner) => self.infer_expr(inner),

            // 函数调用
            Expr::Call { name, args, .. } => {
                // w69a（D3）：函数类型的局部变量/形参被直接调用（`f(x)` 且 f 是
                // 闭包值）。此前只查顶层函数签名表，λ 捕获函数值后返回类型被误判
                // 为 Int32，与合成 λ 的 i64 返回失配（call_indirect trap）。
                if let Some(Type::Function { ret, .. }) = self.locals.get(name) {
                    return Ok(ret.as_ref().as_ref().cloned().unwrap_or(Type::Int64));
                }
                // 优先按 name$arity 修饰名查找（支持重载函数精确匹配）
                // w74c（D9）：`import pkg.mod.fn as alias` —— 调用点把别名解析回真实
                // 符号名后再查签名；否则别名调用被推断为 Int32，而真实函数返回
                // I64（如 Int64 返回），导致调用结果按 i32 存取 → 非法 wasm。
                let canon = self.canon_name(name);
                let mangled = format!("{}${}", canon, args.len());
                if let Some(sig) = self.functions.get(mangled.as_str())
                    .or_else(|| self.functions.get(canon.as_str()))
                {
                    return Ok(sig.return_ty.clone());
                }
                // w240a：extend 实例方法体内的无前缀同类型成员方法调用——
                // `extend String { func toUpper() { toCaseInternal(Upper) } }` 中
                // toCaseInternal 实为 `String.toCaseInternal`。裸名在顶层函数表查不到
                // 时，按局部 `this` 的静态类型补前缀解析返回类型。此前推断为默认
                // Int64，使 `let arr = getUInt32Arr(...)` 的元素宽度按 8 字节读取，
                // 迭代出 228|(垃圾<<32) 之类非法码点（Rune 构造抛 OverflowException）。
                if let Some(t) = self.locals.get("this") {
                    if let Some(owner) = Self::receiver_owner_type_name(t) {
                        let k = format!("{}.{}${}", owner, canon, args.len() + 1);
                        let kb = format!("{}.{}", owner, canon);
                        if let Some(sig) = self.functions.get(&k).or_else(|| self.functions.get(&kb)) {
                            return Ok(sig.return_ty.clone());
                        }
                    }
                }
                // w58c：隐式泛型调用（无 type_args，原泛型定义已被单态化移除）。
                // 按实参类型匹配 `name$Type$arity` 特化签名，取其返回类型。
                if let Some(ret) = self.infer_specialized_call_return(&canon, args) {
                    return Ok(ret);
                }
                // w88c（D2）：裸枚举变体构造（`B(5)`）→ 枚举类型，使
                // `B(5).label()` 的接收者按枚举解析（此前未知调用保守为 Int32）。
                if let Some(en) = self.enum_name_of_variant(name) {
                    return Ok(Type::Struct(en, vec![]));
                }
                // 内置函数
                match name.as_str() {
                    "println" | "print" | "eprintln" | "eprint" => Ok(Type::Unit),
                    "readln" => Ok(Type::String),
                    // w157b：`refEq(a, b)` 是 Object 引用相等内建，返回 Bool。
                    // 此前落入未知调用兜底 Int32，使内联链 `refEq(a, b).toString()`
                    // 的接收者被推为整型 → 打印 1/0 而非 cjc 的 true/false。
                    "refEq" if args.len() == 2 => Ok(Type::Bool),
                    "exit" => Ok(Type::Nothing),
                    // w182a：std.collection 端操作直接形态 `first(coll)` /
                    // `min(coll)` / `max(coll)`（单参、容器实参）→ Option<elem>。
                    "first" | "min" | "max" | "last" if args.len() == 1 => {
                        let elem = match self.infer_expr(&args[0]) {
                            Ok(Type::Array(e)) => Some(*e),
                            Ok(Type::Struct(n, a))
                                if matches!(
                                    n.as_str(),
                                    "ArrayList"
                                        | "ArrayStack"
                                        | "LinkedList"
                                        | "HashSet"
                                        | "Set"
                                        | "Collection"
                                        | "ReadOnlySet"
                                        | "ReadOnlyCollection"
                                        | "Iterable"
                                        | "ReadOnlyIterable"
                                ) =>
                            {
                                a.first().cloned()
                            }
                            _ => None,
                        };
                        match elem {
                            Some(e) => Ok(Type::Option(Box::new(e))),
                            None => Ok(Type::Int32),
                        }
                    }
                    "abs" | "min" | "max" if !args.is_empty() => {
                        self.infer_expr(&args[0])
                    }
                    "sqrt" | "floor" | "ceil" | "trunc" | "nearest" | "round"
                    | "sin" | "cos" | "tan" | "exp" | "log" | "pow" => Ok(Type::Float64),
                    // 整数类型转换构造函数 → 对应整数类型
                    "Int8" | "Int16" | "Int32" | "UInt8" | "UInt16" | "UInt32" => Ok(Type::Int32),
                    "Int64" | "IntNative" => Ok(Type::Int64),
                    // w84a（D-U64-2）：`UInt64(x)`/`UIntNative(x)` 构造结果的静态
                    // 类型必须保留无符号性，否则其参与的 `* / %` 按有符号处理——
                    // `UInt64(4294967295) * UInt64(4294967295)` 的合法积被按
                    // 有符号上限误判溢出（抛 OverflowException）。
                    "UInt64" => Ok(Type::UInt64),
                    "UIntNative" => Ok(Type::UIntNative),
                    // w228a：core `Box<T>(v)`（用户未声明 Box 时）——透明包装，
                    // 静态类型取载荷类型，使 ==/compare/hashCode/toString 复用载荷实现。
                    "Box" if args.len() == 1
                        && !self.class_fields.contains_key("Box")
                        && !self.struct_fields.contains_key("Box")
                        && !self.enum_variants.contains_key("Box") =>
                    {
                        self.infer_expr(&args[0])
                    }
                    // w69c：`Rune(Int64)` 构造 → Rune（此前落入未知返回 Int32，
                    // 使 `Rune(98).toString()` 按整数打印 98 而非字符 'b'）。
                    "Rune" if args.len() == 1 => Ok(Type::Rune),
                    // 浮点类型转换构造函数
                    "Float16" | "Float32" => Ok(Type::Float32),
                    "Float64" => Ok(Type::Float64),
                    // 字符串相关
                    "toString" | "format" => Ok(Type::String),
                    // WASI 运行时函数
                    "now" | "randomInt64" => Ok(Type::Int64),
                    "randomFloat64" => Ok(Type::Float64),
                    _ => {
                        // w69a（D5）：类方法内 λ 的无前缀方法调用（`{ => inc() }`）。
                        // λ 扫描上下文记录了所处类，按该类方法返回类型推断。
                        // w107c：静态方法内 λ（`lambda_static_class`）同形——
                        // `{ x => inc(x) }` 的裸静态方法调用按所属类的方法返回
                        // 类型推断（class_method_returns 已含静态方法签名）。
                        if let Some(cls) = self
                            .lambda_static_class
                            .as_deref()
                            .or(self.lambda_owner_class.as_deref())
                        {
                            if let Some(ret) = self
                                .class_method_returns
                                .get(cls)
                                .and_then(|m| m.get(name))
                            {
                                return Ok(ret.clone());
                            }
                        }
                        // 检查是否为结构体/类构造函数 → 对象引用 (I32)
                        if self.struct_fields.contains_key(name.as_str())
                            || self.class_fields.contains_key(name.as_str())
                        {
                            Ok(Type::Struct(name.clone(), vec![]))
                        } else {
                            // 未知函数保守推断为 I32（对象引用比裸 I64 更常见）
                            Ok(Type::Int32)
                        }
                    }
                }
            }

            // 方法调用
            Expr::MethodCall { object, method, args, optional, .. } => {
                // w73b（项 3）：`Gen<Int64>.of(7)` 这类「泛型类前缀静态方法」的
                // 返回类型——解析到单态化方法签名（含按实参推断的方法级类型实参
                // `of$String`），使链式 `.get()` 的 receiver 类型正确。
                if let Expr::Call {
                    name,
                    type_args: Some(tas),
                    args: ca,
                    named_args: cn,
                    ..
                } = object.as_ref()
                {
                    if ca.is_empty() && cn.is_empty() && !tas.is_empty() {
                        if let Some(t) =
                            self.infer_static_prefix_method_return(name, tas, method, args)
                        {
                            return Ok(t);
                        }
                    }
                }
                // w84b(D5)：`Option<T>.Some(v)` / `Option<T>.None` 静态构造的
                // 返回类型。parser 把 `Option<T>.Some(v)` 折叠为
                // MethodCall{object: Var("Option"), method: "Some"}；此前按未知名
                // 方法回落 Int64，使 λ 体 `{ x => Option<Int64>.Some(x+1) }` 的
                // 合成函数被声明为 i64 返回（实际返回 Option 指针 → call_indirect
                // 签名失配），且链式 Option 方法 receiver 类型丢失。
                if let Expr::Var(n) = object.as_ref() {
                    if n == "Option" {
                        if method == "Some" && args.len() == 1 {
                            let inner = self.infer_expr(&args[0])?;
                            return Ok(Type::Option(Box::new(inner)));
                        }
                        if method == "None" && args.is_empty() {
                            return Ok(Type::Option(Box::new(Type::Nothing)));
                        }
                    }
                }
                // w228a：`Option<T>.Some(v)` / `.None` —— parser 现保留类型实参为
                // `Call{name:"Option", type_args:[T], args:[]}` 作 object，载荷固定为
                // 显式 T（而非按实参推断），与 `Option<T>` 的 map/None 比较口径一致。
                if let Expr::Call {
                    name,
                    type_args: Some(tas),
                    args: ca,
                    named_args: cn,
                    ..
                } = object.as_ref()
                {
                    if name == "Option" && ca.is_empty() && cn.is_empty() && !tas.is_empty() {
                        let inner = tas.first().cloned().unwrap_or(Type::Nothing);
                        if method == "Some" && args.len() == 1 {
                            return Ok(Type::Option(Box::new(inner)));
                        }
                        if method == "None" && args.is_empty() {
                            return Ok(Type::Option(Box::new(inner)));
                        }
                    }
                }
                // w60c：`Enum<T>.Variant(args)` 枚举变体构造 → 结果类型为该枚举，
                // 使链式 `Enum<T>.Variant(...).method()` 能解析到枚举方法。
                if let Expr::Var(en) = object.as_ref() {
                    if self
                        .enum_variants
                        .get(en)
                        .map_or(false, |vs| vs.contains(method))
                    {
                        return Ok(Type::Struct(en.clone(), vec![]));
                    }
                }
                // w240a：`Rune.fromUtf8(Array<UInt8>, index): (Rune, Int64)` ——
                // 内建静态解码助手（无声明签名）。按元组类型返回，使解构绑定
                // `let (r, n) = Rune.fromUtf8(..)` 的 r 静态类型为 Rune（println
                // 按字符输出），n 为 Int64。此前推断 Int64 → r 打印码点数字。
                if let Expr::Var(n) = object.as_ref() {
                    if n == "Rune" && method == "fromUtf8" && args.len() == 2 {
                        return Ok(Type::Tuple(vec![Type::Rune, Type::Int64]));
                    }
                }
                // w71b(D7)：静态方法链式调用 `Type.method(...)`（如
                // `E.make(0).describe()`）的返回类型。解析器把 `Type.method`
                // 记为 MethodCall{Var(Type)}，此前仅枚举变体与内建 parse 特判，
                // 其余静态方法按 receiver 推断失败（Int32），使外层方法无法解析
                // 到枚举/类方法而静默返回 0（描述串为空）。
                if let Expr::Var(n) = object.as_ref() {
                    let key_arity = format!("{}.{}${}", n, method, args.len());
                    let key = format!("{}.{}", n, method);
                    if let Some(sig) = self.functions.get(&key_arity).or_else(|| self.functions.get(&key)) {
                        return Ok(sig.return_ty.clone());
                    }
                    // w120b：静态泛型方法单态实例（接口静态泛型 `I.id(7)` /
                    // 显式 `I.id<Int64>(7)` 改名后的 `I.id$Int64`）——在签名表中
                    // 按 owner/method/实参类型唯一匹配 `I.id$Int64$1`，否则
                    // `let x = I.id(7)` 的局部类型退化为 Int64/未知。
                    if let Some(t) = self.infer_static_specialized_return(n, method, args) {
                        return Ok(t);
                    }
                }
                // w200a：`Assert`/`Expect`（utils.assert）断言方法的返回类型为 Unit。
                // 这些方法在 lowering 端特判为「不相等则 trap / 空操作」，但类型推断
                // 不认识该 API，落到通用 fallback 返回 Int64 —— 使以断言调用结尾的 λ
                // 体被推断为返回 Int64，合成函数按 i64 生成，而调用点按声明类型
                // `() -> Unit` 生成 → indirect call type mismatch（a05_01 `g(A.b)`）。
                if let Expr::Var(n) = object.as_ref() {
                    if n == "Assert" || n == "Expect" {
                        match method.as_str() {
                            "equals" | "notEquals" | "approxEquals" | "isTrue" | "isFalse"
                            | "isSome" | "isNone" | "fail" | "pass" | "returns" | "throws" => {
                                return Ok(Type::Unit);
                            }
                            "isNan" | "bothAreNans" => return Ok(Type::Bool),
                            _ => {}
                        }
                    }
                }
                // w62c：std.convert 的 `Int64.parse` / `Float64.parse` 静态调用。
                // 接收者是类型名（被推断为对象引用），需在此特判返回类型，使
                // `let b = Float64.parse(..)` 的局部类型为 Float64（否则按 Int64 打印）。
                // w127c：覆盖其余数值类型的 parse / tryParse（Int8..UInt64、
                // Float16/Float32）；tryParse 返回 `Option<T>`。
                if let Expr::Var(tn) = object.as_ref() {
                    if args.len() == 1 && (method == "parse" || method == "tryParse") {
                        let numeric = match tn.as_str() {
                            "Int8" => Some(Type::Int8),
                            "Int16" => Some(Type::Int16),
                            "Int32" => Some(Type::Int32),
                            "Int64" => Some(Type::Int64),
                            "UInt8" => Some(Type::UInt8),
                            "UInt16" => Some(Type::UInt16),
                            "UInt32" => Some(Type::UInt32),
                            "UInt64" => Some(Type::UInt64),
                            "Float16" => Some(Type::Float16),
                            "Float32" => Some(Type::Float32),
                            "Float64" => Some(Type::Float64),
                            _ => None,
                        };
                        if let Some(t) = numeric {
                            if method == "parse" {
                                return Ok(t);
                            }
                            return Ok(Type::Option(Box::new(t)));
                        }
                    }
                }
                // w123c：`String.join(arr[, delimiter: sep])` → String
                if let Expr::Var(n) = object.as_ref() {
                    if n == "String" && method == "join" && args.len() == 1 {
                        return Ok(Type::String);
                    }
                }
                // w139c：core 浮点类型的静态 `Float64.max/min(a, b, ...)` → 同类型。
                // cjc 1.0.5 实测：首参 + 变长尾参（≥2 个实参），NaN 参与时结果为 NaN。
                if let Expr::Var(n) = object.as_ref() {
                    if args.len() >= 2 && (method == "max" || method == "min") {
                        match n.as_str() {
                            "Float16" => return Ok(Type::Float16),
                            "Float32" => return Ok(Type::Float32),
                            "Float64" => return Ok(Type::Float64),
                            _ => {}
                        }
                    }
                }
                // w127a：以可选链为接收者的普通方法调用是链续段——在链的当前值
                // 类型上派发方法，结果仍在末尾包一层 Option（`w?.a.m()` → Option<R>）。
                if !*optional && Self::is_chain_expr(object) {
                    let recv = self.chain_cur_ty(object)?;
                    let ret = self.infer_method_return(&recv, method, args)?;
                    return Ok(Type::Option(Box::new(ret)));
                }
                let obj_ty = self.infer_expr(object)?;
                self.infer_method_return(&obj_ty, method, args)
            }
            // w127a：可选链脊（cjc 1.0.5 spine 语义）——每段 `?.` 解一层 Option、
            // 普通 `.` 段在当前值类型续接，整条链只在末尾包一层 Option。
            // 此前无本臂，落 `_ => Int32`，使链的第二段起把 Option 箱当类体读。
            Expr::OptionalChain { object, field, .. } => {
                let base = if Self::is_chain_expr(object) {
                    self.chain_cur_ty(object)?
                } else {
                    self.infer_expr(object)?
                };
                let recv = Self::strip_one_option_ast(base);
                let fty = self.infer_field_type(&recv, field)?;
                Ok(Type::Option(Box::new(fty)))
            }

            // 字段访问
            Expr::Field { object, field } => {
                // w225a：限定访问 `Option<T>.None` 的静态类型。parser 把
                // `Option<T>.None` 表示为 Field{object: Call/GenericFunctionRef("Option"),
                // field:"None"}；此前该形态按未知字段推断退化为标量，使
                // `g: Option<String> == Option<String>.None` 走「标量隐式包 Some」路径
                // （把 None 盒当 String 载荷）恒判不等（test_HashMap.get/remove 等）。
                if field == "None" {
                    let inner = match object.as_ref() {
                        Expr::Call { name, type_args, args, named_args }
                            if name == "Option" && args.is_empty() && named_args.is_empty() =>
                        {
                            Some(type_args.as_ref().and_then(|t| t.first().cloned()))
                        }
                        Expr::GenericFunctionRef { name, type_args } if name == "Option" => {
                            Some(type_args.first().cloned())
                        }
                        _ => None,
                    };
                    if let Some(inner) = inner {
                        return Ok(Type::Option(Box::new(
                            inner.unwrap_or(Type::Nothing),
                        )));
                    }
                }
                // w54c: 整数类型静态常量 Int64.Max/Min（cjc 编译期常量）
                if let Expr::Var(name) = object.as_ref() {
                    if let Some(ty) = Self::int_static_const_type(name, field) {
                        return Ok(ty);
                    }
                }
                // w60c：`Enum<T>.Variant`（无载荷/无括号）枚举变体构造 → 枚举类型。
                if let Expr::Var(en) = object.as_ref() {
                    if self
                        .enum_variants
                        .get(en)
                        .map_or(false, |vs| vs.contains(field))
                    {
                        return Ok(Type::Struct(en.clone(), vec![]));
                    }
                }
                // w127a：以可选链为接收者的普通字段是链续段——在链的当前值类型
                // 上取字段，结果仍在末尾包一层 Option。
                if Self::is_chain_expr(object) {
                    let recv = self.chain_cur_ty(object)?;
                    let fty = self.infer_field_type(&recv, field)?;
                    return Ok(Type::Option(Box::new(fty)));
                }
                let obj_ty = self.infer_expr(object)?;
                self.infer_field_type(&obj_ty, field)
            }

            // 数组
            Expr::Array(elems) => {
                if elems.is_empty() {
                    Ok(Type::Array(Box::new(Type::Int64)))
                } else {
                    let elem_ty = self.infer_expr(&elems[0])?;
                    Ok(Type::Array(Box::new(elem_ty)))
                }
            }

            // w54b: 切片表达式 `s[start..end]` → String（String 接收者）
            Expr::SliceExpr { array, .. } => {
                let arr_ty = self.infer_expr(array)?;
                match arr_ty {
                    Type::String => Ok(Type::String),
                    Type::Array(elem) => Ok(Type::Array(elem)),
                    _ => Ok(Type::Int32),
                }
            }

            // 数组索引
            Expr::Index { array, index } => {
                let arr_ty = self.infer_expr(array)?;
                match arr_ty {
                    Type::Array(elem_ty) => {
                        // w134c：`a[r]`（r 为 Range 值/变量）是区间切片，结果仍为
                        // Array<elem>（cjc 1.0.5：`let r = 1..5; a[r].size == 4`）。
                        // 此前一律按单元素下标推断为 elem，使 `a[r].size` 走普通
                        // 字段偏移（读到视图头 len|0x80000000），`a[r][0]` 也因
                        // 接收者被当作标量而无法继续下标。
                        let idx_is_range = matches!(index.as_ref(), Expr::Range { .. })
                            || matches!(self.infer_expr(index), Ok(Type::Range))
                            || matches!(
                                self.infer_expr(index),
                                Ok(Type::Struct(ref n, _)) if n == "Range"
                            );
                        if idx_is_range {
                            Ok(Type::Array(elem_ty))
                        } else {
                            Ok(*elem_ty)
                        }
                    }
                    // w54b: String 下标 —— 区间切片返回新 String（UTF-8 字节切片），
                    // 单下标返回 UInt8（cjc 语义：`"abc"[0]` → 97）。
                    Type::String => {
                        if matches!(index.as_ref(), Expr::Range { .. }) {
                            Ok(Type::String)
                        } else {
                            Ok(Type::UInt8)
                        }
                    }
                    Type::Tuple(types) => {
                        // w74c（D8）：元组下标按实际字面量下标取元素类型（此前一律返回
                        // 首元素类型，使嵌套元组 `t[1][0]` 的外层下标把内层元组（指针）
                        // 当作首元素类型推断，落到数组路径按 4 字节头读长度而越界/读垃圾）。
                        let idx = match index.as_ref() {
                            Expr::Integer(n) => *n as usize,
                            _ => 0,
                        };
                        Ok(types.get(idx).cloned().unwrap_or(Type::Int64))
                    }
                    // w58c：HashMap 下标返回值类型。此前落到 `_ => Int64`，使
                    // `m["a"][1]` 的内层下标把 ArrayList 指针当作 Int64 数组基址
                    // （按 8 字节步长读 header，得到垃圾）。值类型为 ArrayList 时
                    // 内层下标才能走 __arraylist_get。
                    Type::Map(_, v) => Ok((*v).clone()),
                    Type::Struct(n, args) if n == "HashMap" && args.len() == 2 => {
                        Ok(args[1].clone())
                    }
                    // w154u：`Map<K,V>` 接口注解形态（Struct("Map")）下标读值类型
                    // 同 HashMap。缺失时落 `_ => Int64`，内联算术/toString 链
                    // （`(m[k] * 2.0).toString()`）按整型路径截断浮点值。
                    Type::Struct(n, args) if n == "Map" && args.len() == 2 => {
                        Ok(args[1].clone())
                    }
                    // w67c（D8）：ArrayList/LinkedList/ArrayStack 下标返回元素类型。
                    // 此前落到 `_ => Int64`，使 `xs[j] < xs[j-1]` 的接收者被判为
                    // Int64 而走整数比较（比较对象指针），不派发 `operator <`，
                    // 插入排序等按泛型元素比较的场景得到错误的布尔结果。
                    Type::Struct(n, args)
                        if matches!(n.as_str(), "ArrayList" | "LinkedList" | "ArrayStack")
                            && args.len() == 1 =>
                    {
                        Ok(args[0].clone())
                    }
                    _ => Ok(Type::Int64),
                }
            }

            // 元组索引 pair[0]
            Expr::TupleIndex { object, index, .. } => {
                let obj_ty = self.infer_expr(object)?;
                match obj_ty {
                    Type::Tuple(types) => {
                        Ok(types.get(*index as usize).cloned().unwrap_or(Type::Int64))
                    }
                    _ => Ok(Type::Int64),
                }
            }

            // 元组
            Expr::Tuple(elems) => {
                let types: Result<Vec<_>, _> = elems.iter().map(|e| self.infer_expr(e)).collect();
                Ok(Type::Tuple(types?))
            }

            // w186a：Range 字面量 `a..b` / `a..=b:step`。此前无 arm 落到兜底 Int32，
            // 顶层 `let r = 0..11:3` 的全局槽按 Int64 占位，读取 `.start/.end/.step`
            // 字段偏移全按 0（全打印 start 值）。
            Expr::Range { .. } => Ok(Type::Range),

            // Option：Some(v) → Option<Tv>；None 无载荷类型信息（Option<Nothing>）
            Expr::Some(inner) => Ok(Type::Option(Box::new(self.infer_expr(inner)?))),
            Expr::None { .. } => Ok(Type::Option(Box::new(Type::Nothing))),

            // w54b: Ordering 变体（Ordering.LT 等）→ Ordering 类型，使插值/toString
            // 走枚举字符串转换；其余枚举保持旧行为（I32 判别值）。
            Expr::VariantConst { enum_name, .. } if enum_name == "Ordering" => {
                Ok(Type::Struct("Ordering".to_string(), vec![]))
            }
            // w56c: 用户枚举变体构造的类型记为该枚举（Struct），使 match 主体能按
            // 枚举解析裸变体名/载荷变体模式；WASM 表示仍为 i32。
            Expr::VariantConst { enum_name, .. } => {
                Ok(Type::Struct(enum_name.clone(), vec![]))
            }

            // 结构体初始化
            Expr::StructInit { name, .. } => {
                Ok(Type::Struct(self.canon_name(name).to_string(), vec![]))
            }

            // 构造函数调用
            Expr::ConstructorCall { name, args, type_args, .. } => {
                // w67a：导入别名解析回真实类型名（`AL<Int64>()` → ArrayList）。
                let name = self.canon_name(name).to_string();
                match name.as_str() {
                    // 类型转换构造函数
                    "Float32" => return Ok(Type::Float32),
                    "Float64" => return Ok(Type::Float64),
                    // w55a: 窄整数构造（Int8/Int16/UInt8/UInt16）按 32 位存放，
                    // 结果类型记为 Int32，与 Expr::Call 分支约定一致；此前落入
                    // `_ => Struct("UInt8")`，使 `UInt8(UInt32(r'f'))` 结果被当指针。
                    "Int8" | "Int16" | "Int32" | "UInt8" | "UInt16" | "UInt32" => return Ok(Type::Int32),
                    "Int64" => return Ok(Type::Int64),
                    // w84a（D-U64-2）：同 Expr::Call 分支——保留 UInt64/UIntNative
                    // 的无符号静态类型，供溢出判定与无符号 div/rem 分派使用。
                    "UInt64" => return Ok(Type::UInt64),
                    "UIntNative" => return Ok(Type::UIntNative),
                    "Array" => {
                        let elem_ty = type_args.as_ref()
                            .and_then(|ta| ta.first().cloned())
                            .unwrap_or(Type::Int64);
                        Ok(Type::Array(Box::new(elem_ty)))
                    }
                    // w219a：内联构造的 ArrayList/LinkedList（未赋给局部变量）此前
                    // 被推断为 `Array(elem)`，而 lowering 产物实际是
                    // `Struct("ArrayList", [elem])`（len@0/cap@4/data_ptr@8 的集合
                    // 布局）。接收者经 type_ctx 解析的内联方法调用/下标/for-in 因此
                    // 按原生数组（4 字节头 + 8 字节步长）读取集合头与元素槽 → 垃圾。
                    // 与 HashMap/HashSet 一致，返回容器 Struct 表示，使下游分派到
                    // ArrayList 运行时 get/iterator。
                    "ArrayList" | "LinkedList" => {
                        let elem_ty = type_args.as_ref()
                            .and_then(|ta| ta.first().cloned())
                            .unwrap_or(Type::Int64);
                        Ok(Type::Struct(name.clone(), vec![elem_ty]))
                    }
                    // w228a：core `Box<T>(v)`（parser 记 ConstructorCall）——透明包装，
                    // 静态类型取载荷类型（用户未声明 Box 时）。
                    "Box" if args.len() == 1
                        && !self.class_fields.contains_key("Box")
                        && !self.struct_fields.contains_key("Box")
                        && !self.enum_variants.contains_key("Box") =>
                    {
                        self.infer_expr(&args[0])
                    }
                    _ => {
                        // w132b：parser 把首字母大写的 `Name(args)` 记为 ConstructorCall
                        // （用于类/结构体构造与枚举变体构造）。但 cjc 允许同名顶层函数
                        // 使用大写首字母；此时调用目标是该函数，结果类型必须取函数
                        // 返回类型。此前一律回落 Struct(name)（i32 引用），使返回
                        // Int64 等标量的 `Foo(x)` 被按 i32 存取 → 生成非法 wasm
                        //（i32.store 收到 i64）。lowering 的 ConstructorCall 分支已按
                        // func_indices 命中同名函数直接发 Call，这里与其口径对齐。
                        let mangled = format!("{}${}", name, args.len());
                        if let Some(sig) = self
                            .functions
                            .get(mangled.as_str())
                            .or_else(|| self.functions.get(name.as_str()))
                        {
                            return Ok(sig.return_ty.clone());
                        }
                        // w88c（D2）：首字母大写的裸枚举变体构造 `B(5)` 被 parser 记为
                        // ConstructorCall；结果类型应为所属枚举（此前 Struct("B")，
                        // 使 `B(5).label()` 的接收者解析不到枚举方法）。
                        if let Some(en) = self.enum_name_of_variant(&name) {
                            return Ok(Type::Struct(en, vec![]));
                        }
                        Ok(Type::Struct(name.clone(), type_args.clone().unwrap_or_default()))
                    }
                }
            }

            // If 表达式
            Expr::If { then_branch, else_branch, .. } => {
                if let Some(else_expr) = else_branch {
                    let _else_ty = self.infer_expr(else_expr)?;
                    // 简化：返回 then 分支类型（多语句分支需剥开 Block 取结果类型）
                    self.infer_block_result_ty(then_branch)
                } else {
                    Ok(Type::Unit)
                }
            }

            // Match 表达式
            //
            // w54d：分支体在 parser 中总是被包装成 `Expr::Block(stmts, result)`
            // （见 parse_match_arms），即使单表达式分支也是 `Block([], Some(e))`。
            // 原先直接 `infer_expr(&arms[0].body)` 会命中 Block 的兜底分支得到
            // Int32，使 `let y = match (...) { case _ => "big" }` 的 y 被当作
            // i32 指针打印（S9：输出 136 而非 "big"）。此处剥开块取结果表达式
            // 的类型；守卫（where）不影响类型，只是运行期分支选择。
            Expr::Match { arms, .. } => {
                if arms.is_empty() {
                    Ok(Type::Unit)
                } else {
                    self.infer_block_result_ty(&arms[0].body)
                }
            }

            // try 块表达式：值 = catch 块末表达式（捕获后）或 try 块末表达式，
            // 取第一个非 Unit/Nothing 的类型；否则 Unit。
            // （w54d：此前落入兜底 Int32，`let t = try{…}catch{ "caught" }` 被当整数打印指针。）
            Expr::TryBlock { body, catch_body, .. } => {
                let block_tail_ty = |stmts: &[Stmt]| -> Option<Type> {
                    if let Some(Stmt::Expr(e)) = stmts.last() {
                        if let Ok(t) = self.infer_expr(e) {
                            if !matches!(t, Type::Unit | Type::Nothing) {
                                return Some(t);
                            }
                        }
                    }
                    None
                };
                Ok(block_tail_ty(catch_body)
                    .or_else(|| block_tail_ty(body))
                    .unwrap_or(Type::Unit))
            }

            // Lambda 表达式：按 (params) -> ret 推断函数类型，
            // 使 `let f = { v: Int64 => ... }` 得到 Type::Function，
            // 后续 `f(x)` 能走 call_indirect 而非退化为未知函数零值。
            // 推断 body 时必须把形参加入作用域，否则 `v * 3` 会把 v 当未知
            // 变量推断为 Int32，导致返回类型与 lambda 函数实际签名不一致。
            Expr::Lambda { params, return_type, body, .. } => {
                let param_tys: Vec<Type> = params.iter().map(|(_, t)| t.clone()).collect();
                let ret = return_type.clone().or_else(|| {
                    let mut sub = self.clone();
                    for (pname, pty) in params {
                        sub.add_local(pname.clone(), pty.clone());
                    }
                    // w58b：块体 λ 体内 let/var 入作用域，避免 `{ => let k=2; k*10 }`
                    // 被推断为 Int32（与合成函数 i64 签名不一致 → call_indirect 失配）。
                    if let Expr::Block(stmts, _) = body.as_ref() {
                        sub.collect_locals_from_stmts(stmts);
                        // w117b：体内局部函数（显式返回类型）参与调用点推断，
                        // 与 emit_lambda_function 的合成签名保持一致。
                        seed_local_fn_types_in_stmts(stmts, &mut sub);
                    }
                    sub.infer_expr(body).ok()
                }).or(Some(Type::Int64));
                Ok(Type::Function { params: param_tys, ret: Box::new(ret) })
            }

            // 15.1.1(5)：`spawn { body }` 类型为 `Future<T>`，T 为线程函数体的
            // 结果类型。单线程顺序模拟把 body 视作零参闭包，结果口径与
            // `Expr::Block(body, None)` 一致（块尾表达式 / 末尾 `return e`）。
            // 该推断与 lower.rs 的合成函数返回类型、lower_expr 的 CallIndirect
            // 结果类型必须完全同源，否则间接调用签名失配。
            Expr::Spawn { body } => {
                let ret = self
                    .infer_block_result_ty(&Expr::Block(body.clone(), None))
                    .unwrap_or(Type::Unit);
                Ok(Type::Struct("Future".to_string(), vec![ret]))
            }

            // 函数值调用：返回被调用者函数类型的返回值类型
            Expr::Invoke { callee, args, named_args } => {
                // w67c（D14）：柯里化 `zip(b)(a)`（a,b 均为原生 Array）→
                // `Array<(T, R)>`，供 for-in 解构/长度等按元组元素类型处理。
                if named_args.is_empty() && args.len() == 1 {
                    if let Expr::Call { name, args: bargs, named_args: bn, .. } = callee.as_ref() {
                        if name == "zip" && bargs.len() == 1 && bn.is_empty() {
                            let ta = self.infer_expr(&args[0])?;
                            let tb = self.infer_expr(&bargs[0])?;
                            if let (Type::Array(ae), Type::Array(be)) = (&ta, &tb) {
                                return Ok(Type::Array(Box::new(Type::Tuple(vec![
                                    (**ae).clone(), (**be).clone(),
                                ]))));
                            }
                        }
                    }
                }
                match self.infer_expr(callee) {
                    // w76a（D1）：函数类型未标注返回值（ret = None）表示 Unit，而非
                    // Int64。此前回退 Int64 使 `f: (T) -> Unit; f(x)` 的结果被当作
                    // 有值：语句级 lowering 在 call_indirect 后追加 `drop`，而间接
                    // 调用类型实为无返回值 → 生成不可 validate 的 wasm
                    // （type mismatch in drop / nothing on stack）。
                    Ok(Type::Function { ret, .. }) => {
                        Ok(ret.as_ref().as_ref().cloned().unwrap_or(Type::Unit))
                    }
                    _ => Ok(Type::Int64),
                }
            }

            // 块表达式 `{ stmts...; result }`：结果类型取 result 或末条表达式语句。
            // 此前落入兜底 Int32，使块体 lambda（`{ x => let y = x+1; y*2 }`）
            // 的返回类型被推断为 Int32 而实际计算为 Int64（D8）。
            Expr::Block(..) => self.infer_block_result_ty(expr),

            // w76b（D6）：`e as T`——lowering（lower_as_cast / lower_static_builtin_as）
            // 把它建模为 Option<T>（类型判别失败为 None）。此前兜底 Int32，使
            // `(a as Int64).getOrThrow()` 的 receiver 不被识别为 Option，按标量
            // 兜底生成 → 载荷恒 0。w204a：用户类型目标（类/结构体/接口/枚举）
            // 不论源类型都返回 Option<T>；Any 源的内建标量目标同前；其余保守 Int32。
            Expr::Cast { expr: inner, target_ty } => {
                // w152b：源为完全静态的值语义类型、目标为内建标量时，`as` 恒为
                // Option<T>（同型 Some、异型 None，见 lower_static_builtin_as）。
                if let Some(target_norm) =
                    crate::chir::types::normalize_builtin_scalar_ty(target_ty)
                {
                    if let Ok(src) = self.infer_expr(inner) {
                        let src_norm = crate::chir::types::normalize_builtin_scalar_ty(&src)
                            .unwrap_or(src);
                        if crate::chir::types::is_static_value_ty(&src_norm) {
                            return Ok(Type::Option(Box::new(target_norm)));
                        }
                    }
                }
                let any_src = matches!(
                    self.infer_expr(inner),
                    Ok(Type::Struct(ref n, ref a)) if n == "Any" && a.is_empty()
                );
                let builtin_target = matches!(
                    target_ty,
                    Type::Int8 | Type::Int16 | Type::Int32 | Type::Int64 | Type::IntNative
                        | Type::UInt8 | Type::UInt16 | Type::UInt32 | Type::UInt64
                        | Type::UIntNative | Type::Float32 | Type::Float64 | Type::Bool
                        | Type::Rune | Type::String
                );
                // w204a：`as` 的 lowering 对用户类型目标（类/结构体/接口/枚举）
                // 恒产 Option<T> 盒（见 lower_as_cast，与源类型无关）；唯有
                // Any 源才会把内建标量目标也装箱。此前这里要求 `any_src`，
                // 于是「静态已知父类/接口 → 子类」的 cast（如
                // `(e as LitConstExpr).getOrThrow()`）被保守推断为 Int32，
                // 绑定该结果的局部与链式后续 receiver 静态类型一并退化为标量，
                // 使外层方法误派发到数值 toString（把结构体指针当整数打印）。
                let user_type = match target_ty {
                    Type::Struct(n, _) if n != "Any" => {
                        self.class_fields.contains_key(n)
                            || self.struct_fields.contains_key(n)
                            || self.type_params_of.contains_key(n)
                            || self.enum_variants.contains_key(n)
                    }
                    Type::Qualified(parts) => parts.last().map_or(false, |n| {
                        self.class_fields.contains_key(n)
                            || self.struct_fields.contains_key(n)
                            || self.type_params_of.contains_key(n)
                            || self.enum_variants.contains_key(n)
                    }),
                    _ => false,
                };
                if user_type || (any_src && builtin_target) {
                    Ok(Type::Option(Box::new(target_ty.clone())))
                } else {
                    Ok(Type::Int32)
                }
            }

            // w97a（NFB4）：`opt ?? default` 的结果类型为 Option 载荷 T
            //（与 lower_expr 的 NullCoalesce result_ty 计算一致）。此前落入
            // 兜底 Int32，使以 `??` 结果为接收者的方法派发把 String 当标量：
            // `(m.get(k) ?? "").toRuneArray()` / `.toAsciiUpper()` / `.contains()`
            // 无法分派，产出垃圾（size 恰好走通用长度路径而侥幸通过）。
            Expr::NullCoalesce { option, default } => {
                let payload = match self.infer_expr(option) {
                    Ok(Type::Option(inner)) => Some(*inner),
                    Ok(Type::Struct(n, a)) if n == "Option" && a.len() == 1 => {
                        Some(a[0].clone())
                    }
                    _ => None,
                };
                match payload {
                    Some(t) => Ok(t),
                    None => self.infer_expr(default),
                }
            }

            // 其他表达式：保守推断为对象引用 (I32)
            _ => Ok(Type::Int32),
        }
    }

    /// 推断“块式表达式”的结果类型。
    ///
    /// parser 对 match/if 多语句分支统一产出 `Expr::Block(stmts, result)`；
    /// 单语句分支是 `Block([], Some(e))`。直接对 Block 调用 infer_expr 会落
    /// 兜底分支得到 Int32（错误地按指针处理字符串等结果）。剥开块取 result
    /// （或最后一条 `Stmt::Expr`）的类型；无结果则为 Unit。
    fn infer_block_result_ty(&self, expr: &Expr) -> Result<Type, String> {
        match expr {
            Expr::Block(stmts, result) => {
                if let Some(r) = result {
                    self.infer_expr(r)
                } else if let Some(Stmt::Expr(e)) = stmts.last() {
                    self.infer_expr(e)
                } else if let Some(Stmt::Return(Some(e))) = stmts.last() {
                    // w69a（D7）：块体 λ 以 `return e` 结尾（`{ n => ...; return n }`）
                    // 时，结果类型取 e 的类型，而非兜底 Unit。否则 λ 被当作
                    // `() -> Unit`，调用点按无返回值生成，函数体却 return i64 →
                    // 非法 wasm（D7）。
                    self.infer_expr(e)
                } else {
                    Ok(Type::Unit)
                }
            }
            _ => self.infer_expr(expr),
        }
    }

    /// w139c：无后缀浮点字面量（`1.5`，含前置负号 `-1.5`）。其具体浮点类型由
    /// 上下文决定——cjc 1.0.5 允许被对侧 Float32/Float16 操作数定型为对应类型
    /// （显式后缀 `1.5f64` 不在此列，与 Float32 混用会被两者共同拒收）。
    fn is_ctx_float_literal(e: &Expr) -> bool {
        match e {
            Expr::Float(_) => true,
            Expr::Unary { op: UnaryOp::Neg, expr } => matches!(**expr, Expr::Float(_)),
            _ => false,
        }
    }

    /// 推断二元运算结果类型
    fn infer_binary_result(&self, op: &BinOp, left: &Type, right: &Type) -> Result<Type, String> {
        match op {
            // 比较运算符默认返回 Bool；w185a：类/结构体重载了对应比较运算符时，
            // 结果类型是该重载的返回类型（cjc 允许 `operator func <(other): C`）。
            // 此前一律 Bool，使 `(c<c)&c` 的外层字段读取把接收者推断为 Bool →
            // 按 Int32 打印对象指针（期望字符串）。
            BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq => {
                let opname = match op {
                    BinOp::Eq => "op_eq",
                    BinOp::NotEq => "op_ne",
                    BinOp::Lt => "op_lt",
                    BinOp::LtEq => "op_le",
                    BinOp::Gt => "op_gt",
                    _ => "op_ge",
                };
                if let Type::Struct(n, args) = left {
                    for name in Self::resolve_type_names(n, args) {
                        if let Some(methods) = self.class_method_returns.get(&name) {
                            if let Some(ret) = methods.get(opname) {
                                return Ok(ret.clone());
                            }
                        }
                    }
                }
                Ok(Type::Bool)
            }
            // 逻辑运算符返回 Bool
            BinOp::LogicalAnd | BinOp::LogicalOr => Ok(Type::Bool),
            // String * 整数：字符串重复重载，结果仍为 String
            BinOp::Mul
                if matches!(left, Type::String) || matches!(right, Type::String) =>
            {
                Ok(Type::String)
            }
            // 算术运算符返回操作数类型
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                // 简化：返回左操作数类型
                Ok(left.clone())
            }
            // w65c：`operator func **(other)` 可返回与接收者不同的类型
            // （如 class Counter 的 `**` 返回 Int64）。按左操作数类型查已注册的
            // op_pow 签名，取其返回类型；未重载时回退为左操作数类型。
            BinOp::Pow => {
                if let Type::Struct(name, _) = left {
                    if let Some(sig) = self.functions.get(&format!("{}.op_pow$2", name)) {
                        return Ok(sig.return_ty.clone());
                    }
                }
                Ok(left.clone())
            }
            // 位运算返回整数类型
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                Ok(left.clone())
            }
            _ => Ok(left.clone()),
        }
    }

    /// 推断一元运算结果类型
    fn infer_unary_result(&self, op: &UnaryOp, expr_ty: &Type) -> Result<Type, String> {
        // w69c：类/结构体上的一元运算符重载（`operator func !()` 等）的结果类型
        // 应是该重载的返回类型（如 Flag），而非默认布尔/操作数类型。此前对
        // `(!Flag(true)).get()` 的接收者推断为 Bool，方法分派失败 → 打印空。
        // parser 把一元 `-` 与二元 `-` 都命名 op_sub，故这里只用于一元语义。
        if let Type::Struct(n, args) = expr_ty {
            let opname = match op {
                UnaryOp::Neg => Some("op_sub"),
                UnaryOp::Not => Some("op_not"),
                UnaryOp::BitNot => Some("op_bitnot"),
            };
            if let Some(opname) = opname {
                for name in Self::resolve_type_names(n, args) {
                    if let Some(methods) = self.class_method_returns.get(&name) {
                        if let Some(ret) = methods.get(opname) {
                            return Ok(ret.clone());
                        }
                    }
                }
            }
        }
        match op {
            // w131c：整数上的 `!` 是按位取反（4.18(2)），结果类型为操作数类型；
            // 仅 Bool（及无法确定类型）按逻辑非返回 Bool。此前一律 Bool，导致
            // 整数按位取反被当逻辑非处理（打印 false/true）。
            UnaryOp::Not => Ok(match expr_ty {
                Type::Int8
                | Type::Int16
                | Type::Int32
                | Type::Int64
                | Type::IntNative
                | Type::UInt8
                | Type::UInt16
                | Type::UInt32
                | Type::UInt64
                | Type::UIntNative => expr_ty.clone(),
                _ => Type::Bool,
            }),
            UnaryOp::Neg | UnaryOp::BitNot => Ok(expr_ty.clone()),
        }
    }

    /// w90b（x05）：方法返回类型仍含类型形参（泛型扩展/泛型模板方法）时，按接收者
    /// 静态类型实参代入。以返回类型 + 方法签名（非 this 形参）中出现的类型形参名，
    /// 按出现顺序与接收者实参一一对应；仅当个数相符时代入（方法级泛型等个数不符
    /// 时保守保持原样）。例：`extend<T> ArrayList<T> { func secondOr(): T }`，
    /// `ArrayList<String>.secondOr()` → String（此前返回未代入 T → println 打印指针）。
    fn subst_ret_with_receiver(
        &self,
        ret: Type,
        obj_ty: &Type,
        base: &str,
        method: &str,
        arity: usize,
    ) -> Type {
        // w205a：`This`（接收者自身类型）→ 接收者的静态类型。`This` 只能作为
        // 类实例方法的返回类型（6.1.4），语义上等于「当前接收者实例的类型」。
        // 此前该类型原样流入局部变量/链式 receiver，`infer_method_return` 只认
        // `Struct(name)`，对 `This` 无派发信息 → 后续方法调用落到未知方法占位
        // （打印 0/空串）；显式标注局部类型后绕过推断才正确。此处按接收者
        // 的 `Struct(name, args)` 代入（父类方法里的 `This` 在子类 receiver 上
        // 即为子类类型，符合 self-type 语义）。字段/lowering 侧共用同一入口。
        let ret = subst_this_type(&ret, obj_ty);
        if !ty_has_type_param(&ret) {
            return ret;
        }
        let oargs: &[Type] = match obj_ty {
            Type::Struct(_, a) if !a.is_empty() => a.as_slice(),
            _ => return ret,
        };
        let mut names: Vec<String> = Vec::new();
        let key = format!("{}.{}", base, method);
        let key_arity = format!("{}.{}${}", base, method, arity);
        let mut sig_params_tps: Vec<String> = Vec::new();
        if let Some(sig) = self
            .functions
            .get(&key)
            .or_else(|| self.functions.get(&key_arity))
        {
            for p in sig.params.iter().skip(1) {
                collect_tp_names_infer(p, &mut sig_params_tps);
            }
        }
        collect_tp_names_infer(&ret, &mut names);
        // w154h：多形参类的返回类型代换须按声明顺序（如 AbstractBaseGraph<V, E> 的
        // addEdge 返回 ?E —— ret 侧先收集到 [E]、params 侧收集到 [V]，直接 zip 会
        // 把 E↔String、V↔DefaultWeightedEdge<String> 错位）。有类声明序表时按声明
        // 顺序重排；无表（extend 接收者等）保持旧序。
        if let Some(decl) = self.class_type_params.get(base) {
            if !decl.is_empty() {
                names = decl
                    .iter()
                    .filter(|d| {
                        names.iter().any(|x| x == *d) || sig_params_tps.iter().any(|x| x == *d)
                    })
                    .cloned()
                    .collect();
            }
        }
        if names.len() != oargs.len() {
            return ret;
        }
        let mut subst: HashMap<String, Type> = HashMap::new();
        for (n, a) in names.into_iter().zip(oargs.iter().cloned()) {
            subst.insert(n, a);
        }
        crate::monomorph::substitute_type(&ret, &subst)
    }

    /// w205a：`This`（接收者自身类型）返回按接收者静态类型代入后返回。
    ///
    /// 6.1.4(1)：`This` 只能用作类实例成员函数的返回类型，语义上等于「接收者
    /// 实例的静态类型」。此前 `infer_method_return` 把裸 `This` 原样返回，
    /// 使 `let y = x.self()` 的局部类型为 `This`（无类派发信息）→ 后续
    /// `y.method()` 落未知方法占位（打印 0/空串）。统一在出口代入，覆盖类方法
    /// /接口/隐式泛型等所有返回类型来源（见 [`subst_this_type`]）。
    pub(crate) fn infer_method_return(
        &self,
        obj_ty: &Type,
        method: &str,
        args: &[Expr],
    ) -> Result<Type, String> {
        let ret = self.infer_method_return_impl(obj_ty, method, args)?;
        Ok(subst_this_type(&ret, obj_ty))
    }

    /// 推断方法返回类型
    fn infer_method_return_impl(&self, obj_ty: &Type, method: &str, _args: &[Expr]) -> Result<Type, String> {
        // w231a：TreeMap/TreeSet 方法返回类型（链式调用类型解析所需）。
        if let Type::Struct(n, a) = obj_ty {
            if n == "TreeMap" && a.len() >= 2 {
                let k = a[0].clone();
                let v = a[1].clone();
                let r = match method {
                    "get" | "remove" | "add" => Some(Type::Option(Box::new(v))),
                    "contains" | "containsKey" | "isEmpty" => Some(Type::Bool),
                    "size" => Some(Type::Int64),
                    "keys" => Some(Type::Array(Box::new(k))),
                    "values" => Some(Type::Array(Box::new(v))),
                    "toArray" => Some(Type::Array(Box::new(Type::Tuple(vec![k, v])))),
                    "clone" => Some(obj_ty.clone()),
                    "removeFirst" | "removeLast" => {
                        Some(Type::Option(Box::new(Type::Tuple(vec![k, v]))))
                    }
                    "toString" => Some(Type::String),
                    _ => None,
                };
                if let Some(t) = r {
                    return Ok(t);
                }
            }
            if n == "TreeSet" && !a.is_empty() {
                let e = a[0].clone();
                let r = match method {
                    "add" | "remove" | "contains" | "isEmpty" | "subsetOf" => Some(Type::Bool),
                    "size" => Some(Type::Int64),
                    "toArray" => Some(Type::Array(Box::new(e.clone()))),
                    "clone" => Some(obj_ty.clone()),
                    "removeFirst" | "removeLast" => Some(Type::Option(Box::new(e))),
                    "toString" => Some(Type::String),
                    _ => None,
                };
                if let Some(t) = r {
                    return Ok(t);
                }
            }
        }
        // w54c: Option<T> 内建方法（兼容 Type::Option 与 Struct("Option",[T])）
        if let Some(inner) = Self::option_payload_type(obj_ty) {
            match method {
                "isSome" | "isNone" => return Ok(Type::Bool),
                "map" => {
                    // w88d(D1)：返回类型按 λ body 推断（未注解形参注入载荷类型），
                    // 与 lower_expr / emit_lambda_function 一致。此前缺省取首个形参
                    // 类型，使 `{ p: P => p.name }` 误推为 Option<P>（`getOrThrow()`
                    // 得 P，插值打印垃圾）。String/Int64 元素因返回与形参同宽未暴露。
                    if let Some(Expr::Lambda { params, param_annotated, return_type, body, .. }) =
                        _args.first()
                    {
                        let r = if let Some(rt) = return_type {
                            rt.clone()
                        } else {
                            let mut sub = self.clone();
                            for (i, (n, t)) in params.iter().enumerate() {
                                let et = if param_annotated.get(i).copied().unwrap_or(false) {
                                    t.clone()
                                } else {
                                    inner.clone()
                                };
                                sub.add_local(n.clone(), et);
                            }
                            if let Expr::Block(stmts, _) = body.as_ref() {
                                sub.collect_locals_from_stmts(stmts);
                                seed_local_fn_types_in_stmts(stmts, &mut sub);
                            }
                            match sub.infer_expr(body) {
                                Ok(t) => t,
                                Err(_) => params
                                    .first()
                                    .map(|(_, t)| t.clone())
                                    .unwrap_or_else(|| inner.clone()),
                            }
                        };
                        return Ok(Type::Option(Box::new(r)));
                    }
                    return Ok(Type::Option(Box::new(inner)));
                }
                "getOrThrow" | "getOrElse" => return Ok(inner),
                // w228a：Option<Option<T>>.flatten() → Option<T>（此前无推断，结果
                // 静态类型丢失，与 Option<T>.None 比较按载荷类型不一致恒不等）。
                "flatten" => {
                    if let Some(p2) = Self::option_payload_type(&inner) {
                        return Ok(Type::Option(Box::new(p2)));
                    }
                    return Ok(Type::Option(Box::new(inner)));
                }
                // w60b：flatMap 返回 λ 的 Option 结果类型（λ 未标注时取推断结果）。
                "flatMap" => {
                    let lam_ret = match _args.first() {
                        Some(e) => match self.infer_expr(e) {
                            Ok(Type::Function { ret, .. }) => ret.as_ref().clone(),
                            _ => None,
                        },
                        None => None,
                    };
                    if let Some(Type::Option(u)) = lam_ret.clone() {
                        return Ok(Type::Option(u));
                    }
                    if matches!(&lam_ret, Some(Type::Struct(n, _)) if n == "Option") {
                        return Ok(lam_ret.unwrap());
                    }
                    return Ok(Type::Option(Box::new(inner)));
                }
                _ => {}
            }
        }
        // w84b(D3/D4)：集合的 Option 返回方法——ArrayStack.peek/remove、LinkedList
        // .removeFirst/removeLast。此前按未知方法回落 Int64，使链式
        // `st.peek().getOrThrow()` / `st.remove().isNone()` 的 receiver 类型错误、
        // Option 内建方法无法派发（静默 0）。
        if _args.is_empty() {
            if let Type::Struct(n, a) = obj_ty {
                let elem = a.first().cloned().unwrap_or(Type::Int64);
                let is_opt_ret = (n == "ArrayStack"
                    && matches!(method, "peek" | "remove" | "pop"))
                    || (n == "LinkedList"
                        && matches!(method, "removeFirst" | "removeLast"))
                    // w229a：ArrayDeque 双端弹出 / ArrayQueue 队首弹出与读取。
                    || (n == "ArrayDeque"
                        && matches!(method, "removeFirst" | "removeLast"))
                    || (n == "ArrayQueue"
                        && matches!(method, "remove" | "peek"));
                if is_opt_ret {
                    return Ok(Type::Option(Box::new(elem)));
                }
            }
        }
        // w81a(D8)：std.overflow 的 checked 运算（checkedAdd/Sub/Mul/Div/Mod/Pow）
        // 返回 Option<T>（T 为接收者整型），使链式 `.isSome()/isNone()/getOrThrow()`
        // 能派发到 Option 内建方法。
        if matches!(
            obj_ty,
            Type::Int8 | Type::Int16 | Type::Int32 | Type::Int64 | Type::IntNative
                | Type::UInt8 | Type::UInt16 | Type::UInt32 | Type::UInt64 | Type::UIntNative
        ) && matches!(
            method,
            "checkedAdd" | "checkedSub" | "checkedMul" | "checkedDiv" | "checkedMod"
                | "checkedPow"
        ) {
            return Ok(Type::Option(Box::new(obj_ty.clone())));
        }
        // w54b: 数值/Bool 接收者的 toString 返回 String（含 for-in 的 UInt8 字节变量）
        if matches!(
            obj_ty,
            Type::Int8 | Type::Int16 | Type::Int32 | Type::Int64
                | Type::IntNative | Type::UInt8 | Type::UInt16 | Type::UInt32
                | Type::UInt64 | Type::UIntNative
                | Type::Float32 | Type::Float64 | Type::Bool
        ) && matches!(method, "toString" | "format")
        {
            return Ok(Type::String);
        }
        // w81c(R7)：数值接收者的 Comparable<T>.compare 返回 Ordering 枚举（i32 编码）。
        // w154y：浮点与 Rune 接收者的 Comparable<T>.compare 同样返回 Ordering
        // 枚举（i32 编码 0=LT/1=EQ/2=GT），与 lower_expr 的
        // lower_float_compare / lower_numeric_compare 一致。此前浮点/Rune 不在
        // 列表中，落到通用 fallback 推断为 Int64 —— λ 返回类型按 Int64 合成，
        // 体内 compare 结果被 i32→i64 扩展；而 sortBy 的 call_indirect 按
        // (T,T)->Ordering 期望 i32 → 运行期 indirect call type mismatch。
        if matches!(
            obj_ty,
            Type::Int8 | Type::Int16 | Type::Int32 | Type::Int64
                | Type::IntNative | Type::UInt8 | Type::UInt16 | Type::UInt32
                | Type::UInt64 | Type::UIntNative
                | Type::Float16 | Type::Float32 | Type::Float64
                | Type::Rune
        ) && method == "compare"
            && _args.len() == 1
        {
            return Ok(Type::Struct("Ordering".to_string(), vec![]));
        }
        // 否则会落入通用 fallback 返回 Int64，导致 `let s = x.trim()` /
        // `let r = x.replace(..)` 等局部变量被错误推断为 Int64（wasm_ty=I64），
        // println 时打印出字符串指针的低位整数而非内容。
        if matches!(obj_ty, Type::String) {
            match method {
                "trim" | "replace" | "toString" => return Ok(Type::String),
                // w54b: String API 余项
                "trimAscii" | "toAsciiLower" | "toAsciiUpper"
                | "padStart" | "padEnd" => return Ok(Type::String),
                // w140c: trim 家族的方向变体与 removePrefix/removeSuffix 均返回 String
                "trimStart" | "trimEnd" | "trimAsciiStart" | "trimAsciiEnd"
                | "removePrefix" | "removeSuffix" => return Ok(Type::String),
                "split" => return Ok(Type::Array(Box::new(Type::String))),
                // w143b：cjc 1.0.5 的 lines()/runes()/iterator() 返回 Iterator<…>，
                // 不再视为裸数组（lower_expr 同步以迭代器三元组包装，见三条分支）。
                "lines" => {
                    return Ok(Type::Struct(
                        "Iterator".to_string(),
                        vec![Type::String],
                    ))
                }
                "runes" => {
                    return Ok(Type::Struct("Iterator".to_string(), vec![Type::Rune]))
                }
                "iterator" => {
                    return Ok(Type::Struct("Iterator".to_string(), vec![Type::UInt8]))
                }
                // w75b（项 4）：String.size() 返回 Int64（此前缺项落 Int32 兜底，
                // 使 `s => s.size` 的 λ 返回类型被误判，方法级类型实参推断失败）。
                "size" | "count" => return Ok(Type::Int64),
                // compare 返回 Ordering 枚举（LT/EQ/GT），与 cjc 一致
                "compare" => return Ok(Type::Struct("Ordering".to_string(), vec![])),
                "toInt64" => return Ok(Type::Int64),
                // w51a: cjc 的 String.indexOf 返回 Option<Int64>（命中 Some(字节偏移)，未命中 None），
                // 与 cjc 对齐，不再用 i64 -1 哨兵。
                // w52b: lastIndexOf 同返回 Option<Int64>（UInt8/String 重载均如此）。
                "indexOf" | "lastIndexOf" => return Ok(Type::Option(Box::new(Type::Int64))),
                // b136c：String.get(i) 返回 Option<UInt8>（越界/负下标 → None）。
                "get" => return Ok(Type::Option(Box::new(Type::UInt8))),
                "isEmpty" | "isBlank" | "contains" | "startsWith" | "endsWith" => {
                    return Ok(Type::Bool)
                }
                // cjc：`toArray(): Array<UInt8>`（与 __str_to_array 的 4 字节元素槽一致）
                "toArray" => return Ok(Type::Array(Box::new(Type::UInt8))),
                // w69d：String.toRuneArray() → Array<Rune>
                "toRuneArray" => return Ok(Type::Array(Box::new(Type::Rune))),
                _ => {}
            }
        }

        // w54a: Array<T> 内建方法的返回类型（镜像 lower_expr 的 Array 分支）。
        // 否则 `a.indexOf(x).isSome()` 的接收者会被推断为 Int64，无法分派 Option 谓词；
        // slice/concat 后的局部变量元素类型也会丢失，导致下标读取步长错误。
        if let Type::Array(elem) = obj_ty {
            match method {
                "indexOf" | "lastIndexOf" => return Ok(Type::Option(Box::new(Type::Int64))),
                // w134b：cjc 1.0.5 的 Array.get 返回 Option<T>（动态越界 → None）。
                "get" => return Ok(Type::Option(elem.clone())),
                "contains" => return Ok(Type::Bool),
                "reverse" | "fill" | "swap" | "copyTo" => return Ok(Type::Unit),
                "slice" | "concat" | "clone" => return Ok(Type::Array(elem.clone())),
                "toArray" => return Ok(Type::Array(elem.clone())),
                "size" | "count" => return Ok(Type::Int64),
                "isEmpty" => return Ok(Type::Bool),
                // w65d：`a.iterator()` 以数组自身为迭代器（count() 即元素数）。
                // w73b（项 2）：迭代器值改为带游标的独立对象 `Iterator<T>`
                // （可作值保存、多次 `next()` 或再次 for-in）。
                "iterator" => {
                    return Ok(Type::Struct("Iterator".to_string(), vec![(**elem).clone()]))
                }
                "first" | "last" => return Ok(Type::Option(elem.clone())),
                _ => {}
            }
        }
        // w56d: HashMap keys()/values() → 原生数组（Map 表示）
        if let Type::Map(k, v) = obj_ty {
            match method {
                "keys" => return Ok(Type::Array(k.clone())),
                "values" => return Ok(Type::Array(v.clone())),
                // w222a：HashMap.iterator() → Iterator<(K, V)>（toArray 快照包装）。
                // 此前落通用 fallback（Int64），`map.iterator().next()` 的 Option
                // 装箱类型错位 → 闭包调用 indirect call type mismatch trap。
                "iterator" => {
                    return Ok(Type::Struct(
                        "Iterator".to_string(),
                        vec![Type::Tuple(vec![(**k).clone(), (**v).clone()])],
                    ))
                }
                // w65d：cjc 的 HashMap.get 返回 Option<V>（此前按裸 V 推断，标签丢失）。
                "get" => return Ok(Type::Option(v.clone())),
                // w73b（项 1）：cjc 的 HashMap.remove 同样返回 Option<V>。
                "remove" => return Ok(Type::Option(v.clone())),
                // w109c：cjc 的 HashMap.addIfAbsent 返回 Option<V>（已存在→Some，插入→None）。
                "addIfAbsent" => return Ok(Type::Option(v.clone())),
                // w225a：cjc 的 HashMap.add / replace 返回 Option<V>（旧值）。
                "add" | "replace" => return Ok(Type::Option(v.clone())),
                "clone" => return Ok(obj_ty.clone()),
                "toArray" => return Ok(Type::Array(v.clone())),
                _ => {}
            }
        }
        // w154：接口注解形态 Struct("Map",[K,V]) / Struct("Set",[E]) 与 Type::Map /
        // Struct("HashSet") 同义（声明/字段/形参注解走解析器 Struct 表示）。此前该
        // 形态无方法返回匹配 → getOrThrow 等链式外层按默认标量推断 → 链断裂。
        if let Type::Struct(n, a) = obj_ty {
            if n == "Map" && a.len() == 2 {
                match method {
                    "keys" => return Ok(Type::Array(Box::new(a[0].clone()))),
                    "values" => return Ok(Type::Array(Box::new(a[1].clone()))),
                    "get" | "remove" | "addIfAbsent" => {
                        return Ok(Type::Option(Box::new(a[1].clone())))
                    }
                    // w225a：add / replace 返回旧值 Option<V>。
                    "add" | "replace" => return Ok(Type::Option(Box::new(a[1].clone()))),
                    "contains" | "containsKey" | "isEmpty" => return Ok(Type::Bool),
                    "size" => return Ok(Type::Int64),
                    "put" | "clear" => return Ok(Type::Unit),
                    "clone" => return Ok(obj_ty.clone()),
                    "toArray" => return Ok(Type::Array(Box::new(a[1].clone()))),
                    _ => {}
                }
            }
            if n == "Set" && a.len() == 1 {
                match method {
                    "contains" | "isEmpty" => return Ok(Type::Bool),
                    "size" => return Ok(Type::Int64),
                    "add" | "clear" | "remove" => return Ok(Type::Unit),
                    "clone" => return Ok(obj_ty.clone()),
                    "toArray" => return Ok(Type::Array(Box::new(a[0].clone()))),
                    _ => {}
                }
            }
        }
        // w56d: Struct("HashMap",[K,V]) 形态（type_ctx 对构造函数的默认推断）
        if let Type::Struct(n, a) = obj_ty {
            if n == "HashMap" && a.len() >= 2 {
                match method {
                    "keys" => return Ok(Type::Array(Box::new(a[0].clone()))),
                    "values" => return Ok(Type::Array(Box::new(a[1].clone()))),
                    "iterator" => {
                        return Ok(Type::Struct(
                            "Iterator".to_string(),
                            vec![Type::Tuple(vec![a[0].clone(), a[1].clone()])],
                        ))
                    }
                    // w65d：get → Option<V>，clone → 同型 HashMap。
                    "get" => return Ok(Type::Option(Box::new(a[1].clone()))),
                    // w73b（项 1）：remove → Option<V>。
                    "remove" => return Ok(Type::Option(Box::new(a[1].clone()))),
                    // w109c：addIfAbsent → Option<V>（cjc 1.0.5）。
                    "addIfAbsent" => return Ok(Type::Option(Box::new(a[1].clone()))),
                    // w225a：add / replace → Option<V>（旧值）。
                    "add" | "replace" => return Ok(Type::Option(Box::new(a[1].clone()))),
                    // w131c：contains/containsKey/isEmpty 返回 Bool；此前落到
                    // 通用 fallback 的 Int64，使 `!m.contains(k)` 的整数化推断
                    // 与 `!` 的按位语义串扰（生成类型不符的 wasm）。
                    "contains" | "containsKey" | "isEmpty" => return Ok(Type::Bool),
                    "clone" => return Ok(obj_ty.clone()),
                    _ => {}
                }
            }
            // w65d：ArrayList / HashSet / StringBuilder 容器方法返回类型。
            match n.as_str() {
                // w158c：LinkedList/ArrayStack 与 ArrayList 同一运行时布局，迭代器
                // 返回类型同步（此前独立 `list.iterator()` 落通用 fallback → Int64，
                // for-in/局部 `let it = x.iterator()` 按标量读，迭代产出垃圾 0 元素）。
                "ArrayList" | "LinkedList" | "ArrayStack" | "ArrayDeque" | "ArrayQueue"
                    if a.len() == 1 => match method {
                    "clone" | "slice" => return Ok(obj_ty.clone()),
                    // w134b：cjc 1.0.5 的 ArrayList.get 返回 Option<T>。
                    "get" => return Ok(Type::Option(Box::new(a[0].clone()))),
                    "toArray" => return Ok(Type::Array(Box::new(a[0].clone()))),
                    "contains" | "isEmpty" => return Ok(Type::Bool),
                    "removeIf" | "sort" => return Ok(Type::Unit),
                    // w229a：顺序容器结构修改/容量方法返回 Unit。
                    "add" | "addLast" | "addFirst" | "append" | "prepend"
                        | "push" | "clear" | "reserve" => return Ok(Type::Unit),
                    // 任务包 #4 阶段 3：`list.map(λ)` → ArrayList<U>（U 为 λ 返回类型）。
                    // 未标注时以上下文元素类型作为 λ 形参推断 λ 体返回类型。
                    "map" => {
                        let u = match _args.first() {
                            Some(Expr::Lambda { params, param_annotated, return_type, body, .. }) => {
                                if let Some(rt) = return_type {
                                    rt.clone()
                                } else {
                                    let p = params
                                        .first()
                                        .zip(param_annotated.first())
                                        .and_then(|((_, t), ann)| if *ann { Some(t.clone()) } else { None })
                                        .unwrap_or_else(|| a[0].clone());
                                    let mut sub = self.clone();
                                    for (n, _) in params {
                                        sub.add_local(n.clone(), p.clone());
                                    }
                                    sub.infer_expr(body).unwrap_or(p)
                                }
                            }
                            Some(e) => match self.infer_expr(e) {
                                Ok(Type::Function { ret, .. }) => {
                                    ret.as_ref().clone().unwrap_or_else(|| a[0].clone())
                                }
                                _ => a[0].clone(),
                            },
                            None => a[0].clone(),
                        };
                        return Ok(Type::Struct("ArrayList".to_string(), vec![u]));
                    }
                    // w158b：独立 `x.iterator()` → 迭代器值对象 `Iterator<T>`。
                    "iterator" => {
                        return Ok(Type::Struct(
                            "Iterator".to_string(),
                            vec![a[0].clone()],
                        ))
                    }
                    // 任务包 #4（2.1b）：--gc 下这些方法返回真实元素类型。
                    "get" | "remove" if self.gc_mode => return Ok(a[0].clone()),
                    "first" | "last" if self.gc_mode => {
                        return Ok(Type::Option(Box::new(a[0].clone())))
                    }
                    _ => {}
                },
                "HashSet" if a.len() == 1 => match method {
                    "clone" => return Ok(obj_ty.clone()),
                    "toArray" => return Ok(Type::Array(Box::new(a[0].clone()))),
                    "subsetOf" | "isEmpty" => return Ok(Type::Bool),
                    // w109c：cjc 的 HashSet.remove 返回 Bool（是否移除成功）。
                    "remove" => return Ok(Type::Bool),
                    // w131c：HashSet.contains 返回 Bool（此前 fallback Int64）。
                    "contains" => return Ok(Type::Bool),
                    // w225a：HashSet.add 返回 Bool（是否新增，cjc 1.0.5）；reserve → Unit。
                    "add" => return Ok(Type::Bool),
                    "reserve" => return Ok(Type::Unit),
                    "removeIf" | "retain" => return Ok(Type::Unit),
                    // w158b：独立 `set.iterator()` → 迭代器值对象 `Iterator<T>`
                    // （此前 fallback Int64，局部迭代器 next() 恒空）。
                    "iterator" => {
                        return Ok(Type::Struct(
                            "Iterator".to_string(),
                            vec![a[0].clone()],
                        ))
                    }
                    _ => {}
                },
                "StringBuilder" => match method {
                    "append" => return Ok(Type::Unit),
                    "toString" => return Ok(Type::String),
                    _ => {}
                },
                // w73b（项 2）：迭代器值对象 `Iterator<T>`。
                "Iterator" if a.len() == 1 => match method {
                    "next" => return Ok(Type::Option(Box::new(a[0].clone()))),
                    "enumerate" => {
                        return Ok(Type::Struct(
                            "Enumerator".to_string(),
                            vec![Type::Tuple(vec![Type::Int64, a[0].clone()])],
                        ))
                    }
                    "count" => return Ok(Type::Int64),
                    "iterator" => return Ok(obj_ty.clone()),
                    _ => {}
                },
                // w73b（项 2）：枚举迭代器值 `Enumerator<(Int64,T)>`。
                "Enumerator" if a.len() == 1 => match method {
                    "next" => return Ok(Type::Option(Box::new(a[0].clone()))),
                    "count" => return Ok(Type::Int64),
                    "iterator" => return Ok(obj_ty.clone()),
                    _ => {}
                },
                _ => {}
            }
        }
        // w228a：core CString 常用接口返回类型（见 lower_expr 的
        // try_lower_cstring_method）。
        if matches!(obj_ty, Type::Struct(n, _) if n == "CString") {
            match method {
                "isNull" | "isEmpty" | "isNotEmpty" | "equals" | "equalsLower"
                | "startsWith" | "endsWith" => return Ok(Type::Bool),
                "size" | "compare" => return Ok(Type::Int64),
                "toString" => return Ok(Type::String),
                "subCString" => {
                    return Ok(Type::Struct("CString".to_string(), vec![]))
                }
                _ => {}
            }
        }
        // w54b: Rune.toString() → String（按字符）
        // w126a：std.unicode 的 Rune 扩展方法静态返回类型（ASCII 子集内建，
        // 与 lower_expr 的 try_lower_rune_unicode_method 对应）。
        if matches!(obj_ty, Type::Rune) {
            match method {
                "toString" | "format" => return Ok(Type::String),
                "isAscii" | "isAsciiLetter" | "isAsciiLowerCase" | "isAsciiUpperCase"
                | "isAsciiNumber" | "isAsciiWhiteSpace" | "isAsciiHex" | "isAsciiOct"
                | "isAsciiPunctuation" | "isAsciiGraphic" | "isAsciiControl"
                | "isAsciiNumberOrLetter" | "isLetter" | "isLowerCase"
                | "isUpperCase" | "isNumber" | "isWhiteSpace" => return Ok(Type::Bool),
                "toUpperCase" | "toLowerCase" | "toAsciiUpperCase" | "toAsciiLowerCase" => {
                    return Ok(Type::Rune)
                }
                _ => {}
            }
        }
        // w228a：Byte（UInt8 别名，解析层 Struct("Byte")）的扩展方法返回类型。
        if matches!(
            obj_ty,
            Type::Int8 | Type::Int16 | Type::Int32 | Type::Int64 | Type::IntNative
                | Type::UInt8 | Type::UInt16 | Type::UInt32 | Type::UInt64 | Type::UIntNative
        ) || matches!(obj_ty, Type::Struct(n, a) if n == "Byte" && a.is_empty())
        {
            match method {
                "isAscii" | "isAsciiLetter" | "isAsciiLowerCase" | "isAsciiUpperCase"
                | "isAsciiNumber" | "isAsciiWhiteSpace" | "isAsciiHex" | "isAsciiOct"
                | "isAsciiPunctuation" | "isAsciiGraphic" | "isAsciiControl"
                | "isAsciiNumberOrLetter" => return Ok(Type::Bool),
                "toAsciiUpperCase" | "toAsciiLowerCase" => return Ok(Type::Rune),
                _ => {}
            }
        }

        // w54b: Ordering 枚举的 toString → "Ordering.LT"/"Ordering.EQ"/"Ordering.GT"
        if matches!(obj_ty, Type::Struct(n, _) if n == "Ordering") && method == "toString" {
            return Ok(Type::String);
        }

        // 优先按对象类型分派
        let obj_type_name = match obj_ty {
            Type::Struct(n, _) => n.as_str(),
            Type::Array(_) => "Array",
            _ => "",
        };

        // w67c（D15）：`Array<Array<T>>.flatten()` → `Array<T>`。
        if method == "flatten" {
            if let Type::Array(elem) = &obj_ty {
                if let Type::Array(inner) = elem.as_ref() {
                    return Ok(Type::Array(inner.clone()));
                }
            }
        }

        // w67c（D9）：Array<T>/VArray<T> 上的泛型 extend 方法返回类型——优先按
        // 单态化名 `Array$T.method` 查（monomorph 已生成），回退 `Array.method`。
        // 必须先于 class_method_returns 的泛型模板查询：否则 `xs.sumWhere()`
        // 会命中泛型 `Array.sumWhere` 的返回 `Struct("T")`，使链式 `.v` 按
        // offset 0 读取（得到对象头 type-id）。
        if let Type::Array(elem) | Type::VArray(elem, _) = &obj_ty {
            let mangled = crate::monomorph::mangle_name(
                "Array",
                std::slice::from_ref(elem.as_ref()),
            );
            for key in [format!("{}.{}", mangled, method), format!("Array.{}", method)] {
                if let Some(sig) = self.functions.get(&key) {
                    return Ok(sig.return_ty.clone());
                }
            }
        }

        // w76a（D1/D5）：隐式方法级泛型实例的返回类型
        //（`Wrap<Int64>.map { x => "s" }` → 特化方法 `Wrap$Int64.map$String`，
        // 返回 `Wrap<String>`）。方法级泛化的实例名带 `$U` 后缀，class_method_returns
        // 的 `map` 只是含 TypeParam 的模板返回（`Wrap<U>`）——若直接返回它，
        // `let ws = w.map { ... }` / 链式 `w.map{...}.each{...}` 的静态类型丢失
        // 具体 U，后续 λ 形参按 Int64 生成（i64），与调用点 String 期望（i32）
        // 失配 → call_indirect trap / 值损坏。故在模板查询之前先尝试具体实例。
        if let Type::Struct(n, a) = obj_ty {
            let r = self.infer_implicit_generic_method_return(n, a, method, _args);
            if let Some(ret) = r {
                return Ok(ret);
            }
        }

        // w76b（D4）：接口 receiver 上的方法返回类型（优先于通用函数表查询——
        // 否则会命中接口声明的未代入 TypeParam 返回）。按 receiver 的泛型实参
        // 代入；`a.f().value()`（a: I<Int64>）的中间 receiver 由此推断为 I<Int64>。
        if let Type::Struct(n, args) = obj_ty {
            if let Some(tps) = self.type_params_of.get(n) {
                if let Some(methods) = self.iface_methods.get(n) {
                    if let Some(cands) = methods.get(method) {
                        let picked = cands
                            .iter()
                            .find(|(ps, _)| ps.len() == _args.len())
                            .or_else(|| cands.first());
                        if let Some((ps, decl_ret)) = picked {
                            let ret = Self::subst_named_params(decl_ret, tps, args);
                            // w77a：类级实参代入后仍含方法级 TypeParam（如
                            // `map<U>: Box<U>`）时，按 λ 实参推断 U 并代入，
                            // 使链式 `b.map{...}.map{...}` 的外层 receiver 类型正确。
                            if ty_has_type_param(&ret) {
                                if let Some(r) = self.infer_iface_method_ret(
                                    ps, decl_ret, tps, args, _args,
                                ) {
                                    return Ok(r);
                                }
                            }
                            return Ok(ret);
                        }
                    }
                }
            }
        }

        // 优先查找用户定义的类方法真实返回类型
        if !obj_type_name.is_empty() {
            // w62b：泛型类 receiver（如 `Box<String>`）优先按单态化名
            // `Box$String` 查方法返回类型；否则会命中泛型模板 `Box.get` 的
            // TypeParam 返回，使链式 `get().get()` 第二跳退化为未知类型
            // （打印指针/空白，D7）。
            let names = match obj_ty {
                Type::Struct(n, args) => Self::resolve_type_names(n, args),
                _ => vec![obj_type_name.to_string()],
            };
            for n in &names {
                // w154h：重载方法按「实参个数+1（含接收者）」沿继承链查 functions
                // 精确签名。class_method_returns 每方法名只存一条（类方法收集中
                // insert 后者覆盖前者），重载时 2 参版本返回类型被 3 参版本覆盖
                //（AbstractBaseGraph.addEdge(V,V):?E 被 addEdge(V,V,E):Bool 覆盖）
                // → `g.addEdge(s,t).getOrThrow()` 的 receiver 类型误判为 Bool，
                // getOrThrow 的 Option 内建臂不命中 → 内层调用被静默丢弃（cjgrapht
                // driver 六次 addEdge 全部消失）。
                let mut ancestor: Option<&String> = Some(n);
                while let Some(cur) = ancestor {
                    let exact_key = format!("{}.{}${}", cur, method, _args.len() + 1);
                    if let Some(sig) = self.functions.get(&exact_key) {
                        return Ok(self.subst_ret_with_receiver(
                            sig.return_ty.clone(), obj_ty, cur, method, _args.len(),
                        ));
                    }
                    ancestor = self.class_parents.get(cur);
                }
                if let Some(methods) = self.class_method_returns.get(n) {
                    if let Some(ret_ty) = methods.get(method) {
                        return Ok(self.subst_ret_with_receiver(
                            ret_ty.clone(), obj_ty, n, method, _args.len(),
                        ));
                    }
                }
            }
            // w74a（D3）：泛型类上的 extend<T> 实例方法（单态化为 `Box$Int64.replace`
            // 并作为顶级函数登记，见 monomorph 的 extended-method 特化）不在
            // class_method_returns（该表仅收类自身方法）中。此前链式调用
            // `x.replace(...).first` 的 receiver 类型退化为通用 fallback 的 Int64，
            // 使后续 `.first`（prop getter）绕过类派发、按标量字段偏移读取对象头
            // 得到垃圾整数。按单态化名/原名在 functions 中补查真实返回类型。
            for n in &names {
                for key in [
                    format!("{}.{}", n, method),
                    format!("{}.{}${}", n, method, _args.len()),
                ] {
                    if let Some(sig) = self.functions.get(&key) {
                        return Ok(self.subst_ret_with_receiver(
                            sig.return_ty.clone(), obj_ty, n, method, _args.len(),
                        ));
                    }
                }
            }
        }

        match (obj_type_name, method) {
            // ArrayList
            ("ArrayList", "append" | "add" | "set" | "clear") => return Ok(Type::Unit),
            // w134b：无类型实参的 `ArrayList()` 退回到此；get 仍为 Option<Int64>。
            ("ArrayList", "get") => return Ok(Type::Option(Box::new(Type::Int64))),
            ("ArrayList", "remove" | "size") => return Ok(Type::Int64),
            ("ArrayList", "isEmpty") => return Ok(Type::Bool),
            // HashMap
            ("HashMap", "put" | "clear") => return Ok(Type::Unit),
            ("HashMap", "get" | "remove" | "size") => return Ok(Type::Int64),
            ("HashMap", "contains" | "containsKey" | "isEmpty") => return Ok(Type::Bool),
            // HashSet
            ("HashSet", "add") => return Ok(Type::Bool),
            ("HashSet", "clear" | "reserve") => return Ok(Type::Unit),
            ("HashSet", "size") => return Ok(Type::Int64),
            ("HashSet", "contains" | "isEmpty") => return Ok(Type::Bool),
            // Array
            ("Array", "toString") => return Ok(Type::String),
            ("Array", "push" | "append" | "set" | "clear") => return Ok(Type::Unit),
            ("Array", "get") => return Ok(Type::Option(Box::new(Type::Int64))),
            ("Array", "size" | "length") => return Ok(Type::Int64),
            ("Array", "isEmpty") => return Ok(Type::Bool),
            _ => {}
        }
        // 通用方法名推断（fallback）
        // 原则：宁可返回 Int64（emit 一个零值），也不能错误地返回 Unit（导致 empty-stack）
        // 只有确定对任何对象类型都是 void 的方法才返回 Unit
        match method {
            "toString" => Ok(Type::String),
            // 默认返回 Int64（保守推断，避免 empty-stack 错误）
            _ => Ok(Type::Int64),
        }
    }

    /// w76a：按「接收者类名 + 方法短名 + 实参个数 + λ 体返回类型」在已生成的
    /// 单态化方法实例（`Cls$Args.method$Inst`）中唯一匹配，取其真实返回类型。
    /// 仅当返回类型不含类型参数、非 Unit、且所有匹配实例返回类型一致时采用，
    /// 避免误配到不同类型的同名方法。
    fn infer_implicit_generic_method_return(
        &self,
        base: &str,
        type_args: &[Type],
        method: &str,
        args_expr: &[Expr],
    ) -> Option<Type> {
        if method.contains('$') {
            return None;
        }
        // 接收者类名可能已是单态化名（`Wrap$Int64`），也可能是基名+实参
        // （`Wrap`+[String]，来自函数签名返回类型）。两种都接受。
        let mut accepted: Vec<String> = vec![base.to_string()];
        if !base.contains('$') && !type_args.is_empty() {
            accepted.push(crate::monomorph::mangle_name(base, type_args));
        }
        let mut cands: Vec<(String, Type)> = Vec::new();
        for (k, sig) in self.functions.iter() {
            let Some(dot) = k.find('.') else { continue };
            if k[dot + 1..].contains('.') {
                continue;
            }
            let cls = &k[..dot];
            let mpart = &k[dot + 1..];
            let short = mpart.split('$').next().unwrap_or(mpart);
            if short != method
                || !accepted.iter().any(|c| c == cls)
                || sig.params.len() != args_expr.len() + 1
            {
                continue;
            }
            if ty_has_type_param(&sig.return_ty)
                || matches!(sig.return_ty, Type::Unit | Type::Nothing)
            {
                continue;
            }
            // 逐实参校验：λ 体推断类型须等于形参函数类型的返回类型；其余按
            // 形参类型与推断类型一致（推断失败则不校验该实参）。
            let mut ok = true;
            for (i, e) in args_expr.iter().enumerate() {
                let Some(pt) = sig.params.get(i + 1) else {
                    ok = false;
                    break;
                };
                match (pt, e) {
                    (
                        Type::Function { params: fps, ret },
                        Expr::Lambda { params: lps, body, .. },
                    ) => {
                        let mut sub = self.clone();
                        for ((pname, _), ft) in lps.iter().zip(fps.iter()) {
                            sub.add_local(pname.clone(), ft.clone());
                        }
                        let want = match ret.as_ref().as_ref() {
                            Some(t) => t.clone(),
                            None => Type::Unit,
                        };
                        match sub.infer_expr(body) {
                            Ok(bt) if bt == want => {}
                            _ => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    _ => {
                        if let Ok(at) = self.infer_expr(e) {
                            if !ty_has_type_param(&at) && !Self::types_compatible_infer(pt, &at) {
                                ok = false;
                                break;
                            }
                        }
                    }
                }
            }
            if ok {
                cands.push((k.clone(), sig.return_ty.clone()));
            }
        }
        cands.sort_by(|a, b| a.0.cmp(&b.0));
        let first = cands.first()?.1.clone();
        if cands.iter().all(|(_, r)| *r == first) {
            Some(first)
        } else {
            None
        }
    }

    /// 宽松类型兼容：相等、整型族互兼容、或形参为 TypeParam（未知）。
    fn types_compatible_infer(param: &Type, arg: &Type) -> bool {
        if param == arg {
            return true;
        }
        if matches!(param, Type::TypeParam(_)) || matches!(arg, Type::TypeParam(_)) {
            return true;
        }
        let is_int = |t: &Type| {
            matches!(
                t,
                Type::Int8 | Type::Int16 | Type::Int32 | Type::Int64 | Type::IntNative
                    | Type::UInt8 | Type::UInt16 | Type::UInt32 | Type::UInt64 | Type::UIntNative
                    | Type::Rune
            )
        };
        is_int(param) && is_int(arg)
    }

    /// w77a：收集类型中出现的类型参数名（首次出现顺序，去重）。用于接口方法级
    /// 泛型返回（`func map<U>(f: (T) -> U): Box<U>`）的类型实参推断。
    /// w240a：接收者静态类型 → 扩展目标类型名（用于 extend 实例方法体内裸名
    /// 成员调用的返回类型解析）。内建值型按 `TypeName`，struct/class 取类型名。
    fn receiver_owner_type_name(t: &Type) -> Option<String> {
        Some(match t {
            Type::Struct(n, _) => n.clone(),
            Type::Int8 => "Int8".to_string(),
            Type::Int16 => "Int16".to_string(),
            Type::Int32 => "Int32".to_string(),
            Type::Int64 => "Int64".to_string(),
            Type::IntNative => "IntNative".to_string(),
            Type::UInt8 => "UInt8".to_string(),
            Type::UInt16 => "UInt16".to_string(),
            Type::UInt32 => "UInt32".to_string(),
            Type::UInt64 => "UInt64".to_string(),
            Type::UIntNative => "UIntNative".to_string(),
            Type::Float16 => "Float16".to_string(),
            Type::Float32 => "Float32".to_string(),
            Type::Float64 => "Float64".to_string(),
            Type::Rune => "Rune".to_string(),
            Type::Bool => "Bool".to_string(),
            Type::String => "String".to_string(),
            _ => return None,
        })
    }

    fn collect_type_param_names_into(ty: &Type, out: &mut Vec<String>) {
        match ty {
            Type::TypeParam(n) => {
                if !out.iter().any(|x| x == n) {
                    out.push(n.clone());
                }
            }
            Type::Array(t) | Type::VArray(t, _) | Type::Option(t) | Type::Slice(t) => {
                Self::collect_type_param_names_into(t, out)
            }
            Type::Result(a, b) | Type::Map(a, b) => {
                Self::collect_type_param_names_into(a, out);
                Self::collect_type_param_names_into(b, out);
            }
            Type::Struct(_, a) | Type::Tuple(a) => {
                for t in a {
                    Self::collect_type_param_names_into(t, out);
                }
            }
            Type::Function { params, ret } => {
                for p in params {
                    Self::collect_type_param_names_into(p, out);
                }
                if let Some(r) = ret.as_ref().as_ref() {
                    Self::collect_type_param_names_into(r, out);
                }
            }
            _ => {}
        }
    }

    /// w77a：接口方法级泛型返回的类型实参推断。
    ///
    /// `b.map { s => s.size }`（`b: Box<String>`）的接口声明返回 `Box<U>`
    /// （U 为方法级类型参数）。此前 iface_methods 只代入接收者的类级实参
    /// （T=String），返回仍含未绑定 `U`；当该结果再作为链式调用的 receiver
    /// （`b.map{...}.map{...}`）时，外层方法按 `Box<U>` 解析失败，静默返回空。
    /// 这里按 λ 实参的返回类型推断并代入方法级 U，得到 `Box<Int64>`。
    fn infer_iface_method_ret(
        &self,
        decl_params: &[Type],
        decl_ret: &Type,
        class_names: &[String],
        class_vals: &[Type],
        args_expr: &[Expr],
    ) -> Option<Type> {
        let sig_params: Vec<Type> = decl_params
            .iter()
            .map(|p| Self::subst_named_params(p, class_names, class_vals))
            .collect();
        let ret_sub = Self::subst_named_params(decl_ret, class_names, class_vals);
        let mut order: Vec<String> = Vec::new();
        for p in &sig_params {
            Self::collect_type_param_names_into(p, &mut order);
        }
        Self::collect_type_param_names_into(&ret_sub, &mut order);
        if order.is_empty() {
            return None;
        }
        let mut mb: HashMap<String, Type> = HashMap::new();
        for (i, e) in args_expr.iter().enumerate() {
            let Some(pt) = sig_params.get(i) else { break };
            if let (
                Type::Function { params: fps, ret: fret },
                Expr::Lambda { params: lps, body, .. },
            ) = (pt, e)
            {
                let mut sub = self.clone();
                for ((pname, _), ft) in lps.iter().zip(fps.iter()) {
                    sub.add_local(pname.clone(), ft.clone());
                }
                if let Ok(bt) = sub.infer_expr(body) {
                    if let Some(Type::TypeParam(m)) = fret.as_ref().as_ref() {
                        if !ty_has_type_param(&bt)
                            && !matches!(bt, Type::Unit | Type::Nothing)
                        {
                            mb.insert(m.clone(), bt);
                        }
                    }
                }
            }
        }
        if !order.iter().all(|m| mb.contains_key(m)) {
            return None;
        }
        let vals: Vec<Type> = order.iter().map(|m| mb[m].clone()).collect();
        let ret = Self::subst_named_params(&ret_sub, &order, &vals);
        if ty_has_type_param(&ret) {
            return None;
        }
        Some(ret)
    }

    /// w76b（D4）：按名字把类型形参替换为给定实参（递归进容器/函数类型）。
    pub(crate) fn subst_named_params(ty: &Type, names: &[String], vals: &[Type]) -> Type {
        if names.is_empty() {
            return ty.clone();
        }
        match ty {
            Type::TypeParam(n) => names
                .iter()
                .position(|x| x == n)
                .and_then(|i| vals.get(i).cloned())
                .unwrap_or_else(|| ty.clone()),
            // 部分 AST 路径把泛型参数解析为无实参的 `Struct("T")` 而非
            // TypeParam("T")（与 monomorph::substitute_type 同规则）。
            Type::Struct(n, a) if a.is_empty() && names.iter().any(|x| x == n) => names
                .iter()
                .position(|x| x == n)
                .and_then(|i| vals.get(i).cloned())
                .unwrap_or_else(|| ty.clone()),
            Type::Array(t) => Type::Array(Box::new(Self::subst_named_params(t, names, vals))),
            Type::VArray(t, n) => Type::VArray(Box::new(Self::subst_named_params(t, names, vals)), *n),
            Type::Option(t) => Type::Option(Box::new(Self::subst_named_params(t, names, vals))),
            Type::Slice(t) => Type::Slice(Box::new(Self::subst_named_params(t, names, vals))),
            Type::Result(a, b) => Type::Result(
                Box::new(Self::subst_named_params(a, names, vals)),
                Box::new(Self::subst_named_params(b, names, vals)),
            ),
            Type::Map(k, v) => Type::Map(
                Box::new(Self::subst_named_params(k, names, vals)),
                Box::new(Self::subst_named_params(v, names, vals)),
            ),
            Type::Struct(n, a) => Type::Struct(
                n.clone(),
                a.iter().map(|t| Self::subst_named_params(t, names, vals)).collect(),
            ),
            Type::Tuple(a) => Type::Tuple(
                a.iter().map(|t| Self::subst_named_params(t, names, vals)).collect(),
            ),
            Type::Function { params, ret } => Type::Function {
                params: params
                    .iter()
                    .map(|t| Self::subst_named_params(t, names, vals))
                    .collect(),
                ret: Box::new(
                    ret.as_ref()
                        .as_ref()
                        .map(|t| Self::subst_named_params(t, names, vals)),
                ),
            },
            _ => ty.clone(),
        }
    }

    /// w54c: Option 载荷类型（兼容 Type::Option 与 Struct("Option",[T])）。
    fn option_payload_type(ty: &Type) -> Option<Type> {
        match ty {
            Type::Option(inner) => Some((**inner).clone()),
            Type::Struct(name, args) if name == "Option" && args.len() == 1 => {
                Some(args[0].clone())
            }
            _ => None,
        }
    }

    /// w54c: 整数类型静态常量 Max/Min 的类型。
    fn int_static_const_type(type_name: &str, field: &str) -> Option<Type> {
        // w62a：Float64.NaN / Float32.NaN 常量（cjc 编译期常量，IEEE NaN）。
        // w228a：Float16 静态常量（NaN/Inf/Max/Min）——此前未登记，泛型实参
        // `testNaN(Float16.Max, Float16.NaN)` 的 T 被推为 Int32，f32 常量按
        // 整数转换降级 → wasm `invalid conversion to integer` trap，整个测试
        // 文件没有用例输出。
        if field == "NaN" {
            return match type_name {
                "Float16" => Some(Type::Float16),
                "Float64" => Some(Type::Float64),
                "Float32" => Some(Type::Float32),
                _ => None,
            };
        }
        // w81a(D4)：Float64.Inf / Float32.Inf 常量（±∞）。
        if field == "Inf" {
            return match type_name {
                "Float16" => Some(Type::Float16),
                "Float64" => Some(Type::Float64),
                "Float32" => Some(Type::Float32),
                _ => None,
            };
        }
        if field != "Max" && field != "Min" {
            return None;
        }
        match type_name {
            "Int8" => Some(Type::Int8),
            "Int16" => Some(Type::Int16),
            "Int32" => Some(Type::Int32),
            "Int64" => Some(Type::Int64),
            "IntNative" => Some(Type::IntNative),
            "UInt8" => Some(Type::UInt8),
            "UInt16" => Some(Type::UInt16),
            "UInt32" => Some(Type::UInt32),
            "UInt64" => Some(Type::UInt64),
            "UIntNative" => Some(Type::UIntNative),
            // w60b：浮点类型静态常量 Float64.Max/Min、Float32.Max/Min。
            "Float64" => Some(Type::Float64),
            "Float32" => Some(Type::Float32),
            "Float16" => Some(Type::Float16),
            _ => None,
        }
    }

    /// w120b：`Owner.method(args)` 静态方法调用在签名表中按 owner/method/实参
    /// 静态类型唯一匹配单态实例 `Owner.method$T1$T2$arity` 的返回类型。
    /// 供接口静态泛型方法（`I.id(7)`）及显式实例改名后的调用点（`I.id$Int64`）
    /// 推断返回类型，避免 `let x = I.id(7)` 的局部类型退化。
    fn infer_static_specialized_return(
        &self,
        owner: &str,
        method: &str,
        args: &[Expr],
    ) -> Option<Type> {
        let prefix = format!("{}.{}$", owner, method);
        let args_len = args.len();
        let arg_tys: Vec<Option<Type>> = args.iter().map(|a| self.infer_expr(a).ok()).collect();
        let mut found: Option<&FunctionSignature> = None;
        let mut count = 0usize;
        for (key, sig) in &self.functions {
            if !key.starts_with(&prefix) {
                continue;
            }
            // 只认带 `$arity` 后缀的精确签名（排除无后缀的重复注册项）。
            if key
                .rsplit('$')
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                != Some(args_len)
            {
                continue;
            }
            if sig.params.len() != args_len {
                continue;
            }
            let ok = sig.params.iter().zip(arg_tys.iter()).all(|(p, a)| {
                let Some(a) = a else { return false };
                match (p, a) {
                    (Type::Struct(pn, _), Type::Struct(an, _)) => pn == an,
                    (Type::Struct(_, _), _) | (_, Type::Struct(_, _)) => false,
                    (Type::TypeParam(_), _) => false,
                    _ => p == a,
                }
            });
            if ok {
                count += 1;
                found = Some(sig);
            }
        }
        if count == 1 {
            found.map(|s| s.return_ty.clone())
        } else {
            None
        }
    }

    /// w73b（项 3）：`Type<Args>.method(args)` 静态前缀调用的返回类型。
    /// 先查精确名（`Gen$Int64.of`），再按实参类型在方法级特化签名
    /// （`Gen$Int64.of$String`）中唯一匹配（按返回类型去重）。
    fn infer_static_prefix_method_return(
        &self,
        cls: &str,
        tas: &[Type],
        method: &str,
        args: &[Expr],
    ) -> Option<Type> {
        let mc = crate::monomorph::mangle_name(cls, tas);
        let exact = format!("{}.{}", mc, method);
        let exact_arity = format!("{}${}", exact, args.len());
        for k in [&exact_arity, &exact] {
            if let Some(sig) = self.functions.get(k.as_str()) {
                if !sig.params.iter().any(|p| matches!(p, Type::TypeParam(_)))
                    && !ty_has_type_param(&sig.return_ty)
                {
                    return Some(sig.return_ty.clone());
                }
            }
        }
        let prefix = format!("{}.{}$", mc, method);
        let arg_tys: Vec<Option<Type>> = args.iter().map(|a| self.infer_expr(a).ok()).collect();
        let mut matched: Vec<Type> = Vec::new();
        for (k, sig) in &self.functions {
            if !k.starts_with(&prefix) {
                continue;
            }
            if sig.params.len() != args.len() {
                continue;
            }
            if sig.params.iter().any(|p| matches!(p, Type::TypeParam(_))) {
                continue;
            }
            let ok = sig.params.iter().zip(arg_tys.iter()).all(|(p, a)| match a {
                Some(a) => p == a,
                None => true,
            });
            if ok {
                matched.push(sig.return_ty.clone());
            }
        }
        matched.dedup_by(|a, b| *a == *b);
        if matched.len() == 1 {
            matched.pop()
        } else {
            None
        }
    }

    /// 推断字段类型（查 struct_fields + class_fields，未知保守推断为 I32）
    /// w127a：是否为「可选链脊」表达式——`OptionalChain` 本身，或以其为接收者的
    /// 普通 `Field` / `MethodCall`（如 `w?.a.b`、`w?.a.m()` 的外层节点）。
    fn is_chain_expr(e: &Expr) -> bool {
        match e {
            Expr::OptionalChain { .. } => true,
            Expr::Field { object, .. } | Expr::MethodCall { object, .. } => {
                Self::is_chain_expr(object)
            }
            _ => false,
        }
    }

    /// w127a：去掉一层 Option（兼容 `Type::Option` 与显式 `Struct("Option",[T])`）。
    fn strip_one_option_ast(ty: Type) -> Type {
        match ty {
            Type::Option(inner) => *inner,
            Type::Struct(n, mut a) if n == "Option" && a.len() == 1 => a.remove(0),
            other => other,
        }
    }

    /// w127a：可选链脊「当前值」的静态 AST 类型（每段 `?.` 解一层 Option，普通 `.`
    /// 段在当前值类型续接；不含链尾整体 Option 包装）。无法解析时报错。
    fn chain_cur_ty(&self, e: &Expr) -> Result<Type, String> {
        match e {
            Expr::OptionalChain { object, field, .. } => {
                let base = if Self::is_chain_expr(object) {
                    self.chain_cur_ty(object)?
                } else {
                    self.infer_expr(object)?
                };
                let recv = Self::strip_one_option_ast(base);
                self.infer_field_type(&recv, field)
            }
            Expr::Field { object, field } if Self::is_chain_expr(object) => {
                let recv = self.chain_cur_ty(object)?;
                self.infer_field_type(&recv, field)
            }
            Expr::MethodCall { object, method, args, optional: false, .. }
                if Self::is_chain_expr(object) =>
            {
                let recv = self.chain_cur_ty(object)?;
                self.infer_method_return(&recv, method, args)
            }
            _ => Err("not an optional-chain spine".to_string()),
        }
    }

    pub fn infer_field_type(&self, obj_ty: &Type, field: &str) -> Result<Type, String> {
        // w73b（项 4）：内建伪字段（如 `String.size`）——λ 返回类型推断须得 Int64，
        // 否则合成函数返回 i32，与调用点 `(T)->Int64` 的间接调用签名失配。
        // 仅限 String：Array/Map 等容器的 `size` 字段 lowering 自带宽度处理，
        // 在此改推为 Int64 会让字段读取按 i64 宽度解码（读到高位垃圾）。
        if let Type::String = obj_ty {
            if field == "size" || field == "length" {
                return Ok(Type::Int64);
            }
        }
        // w229a：顺序容器的伪字段静态类型：first/last → Option<elem>；
        // size/capacity → Int64。此前落到 struct_fields 查不到 → Int32，使
        // `list.first.getOrThrow()` 等内联链的接收者按标量读取（静默空值）。
        if let Type::Struct(n, a) = obj_ty {
            if matches!(
                n.as_str(),
                "ArrayList" | "LinkedList" | "ArrayStack" | "ArrayDeque" | "ArrayQueue"
            ) && a.len() == 1
            {
                match field {
                    "first" | "last" => return Ok(Type::Option(Box::new(a[0].clone()))),
                    "size" | "capacity" => return Ok(Type::Int64),
                    _ => {}
                }
            }
        }
        match obj_ty {
            Type::Struct(name, type_args) => {
                let names = Self::resolve_type_names(name, type_args);
                for n in &names {
                    if let Some(fields) = self.struct_fields.get(n.as_str()) {
                        if let Some(ty) = fields.get(field) {
                            return Ok(ty.clone());
                        }
                    }
                    if let Some(fields) = self.class_fields.get(n.as_str()) {
                        if let Some(ty) = fields.get(field) {
                            return Ok(ty.clone());
                        }
                    }
                }
                Ok(Type::Int32)
            }
            _ => Ok(Type::Int32),
        }
    }

    /// w58c：隐式泛型调用的返回类型推断（见 Expr::Call 分支的说明）。
    fn infer_specialized_call_return(&self, name: &str, args: &[Expr]) -> Option<Type> {
        let prefix = format!("{}$", name);
        let arg_tys: Vec<Type> = args.iter()
            .map(|a| self.infer_expr(a).unwrap_or(Type::Int32))
            .collect();
        let mut strict: Vec<Type> = Vec::new();
        let mut all: Vec<Type> = Vec::new();
        for (key, sig) in self.functions.iter() {
            if !key.starts_with(&prefix) || key.split('$').count() < 3 {
                continue;
            }
            if sig.params.len() != args.len() {
                continue;
            }
            all.push(sig.return_ty.clone());
            // w178a：形参/实参匹配必须递归比较结构体类型实参。此前 `Struct(pn,_)`
            // 只看外层名（`Option` 对 `Option`），使 `unwrap1$Int64`（形参
            // Option<Int64>）与 `unwrap1$Option_Int64`（形参 Option<Option<Int64>>）
            // 对实参 Option<Option<Int64>> 同时“匹配”，strict 候选数 2 → 返回
            // None → 嵌套泛型调用结果被推断为 Int32，外层 `unwrap1(unwrap1(o))`
            // 无法解析实例（opt06）。
            let ok = sig
                .params
                .iter()
                .zip(arg_tys.iter())
                .all(|(p, a)| Self::specialized_sig_compatible(p, a));
            if ok {
                strict.push(sig.return_ty.clone());
            }
        }
        strict.dedup_by(|a, b| *a == *b);
        if strict.len() == 1 {
            return strict.pop();
        }
        all.dedup_by(|a, b| *a == *b);
        // 只有一个特化时直接采用（实参类型可能因缺少局部类型信息而推断不出）。
        if all.len() == 1 {
            return all.pop();
        }
        None
    }

    /// w178a：单态化签名形参与实参静态类型的递归兼容判定（用于
    /// `infer_specialized_call_return` 的 strict 候选筛选）。结构体按名字 +
    /// 逐类型实参递归比较；`Option<T>` 糖形态与 `Struct("Option",[T])` 同义；
    /// TypeParam 不视为匹配（未知不参与判定）。
    fn specialized_sig_compatible(p: &Type, a: &Type) -> bool {
        match (p, a) {
            (Type::TypeParam(_), _) => false,
            (Type::Struct(pn, pa), Type::Struct(an, aa)) => {
                pn == an
                    && pa.len() == aa.len()
                    && pa.iter().zip(aa.iter())
                        .all(|(x, y)| Self::specialized_sig_compatible(x, y))
            }
            (Type::Option(x), Type::Struct(an, aa)) if an == "Option" && aa.len() == 1 => {
                Self::specialized_sig_compatible(x, &aa[0])
            }
            (Type::Struct(pn, pa), Type::Option(y)) if pn == "Option" && pa.len() == 1 => {
                Self::specialized_sig_compatible(&pa[0], y)
            }
            (Type::Option(x), Type::Option(y)) => Self::specialized_sig_compatible(x, y),
            (Type::Array(x), Type::Array(y)) => Self::specialized_sig_compatible(x, y),
            (Type::Tuple(xs), Type::Tuple(ys)) => {
                xs.len() == ys.len()
                    && xs.iter().zip(ys.iter())
                        .all(|(x, y)| Self::specialized_sig_compatible(x, y))
            }
            _ => p == a,
        }
    }

    fn resolve_type_names(name: &str, type_args: &[Type]) -> Vec<String> {
        let mut names = Vec::new();
        if !type_args.is_empty() {
            names.push(crate::monomorph::mangle_name(name, type_args));
        }
        names.push(name.to_string());
        names
    }

    /// 收集函数中的局部变量类型
    pub fn collect_locals_from_function(&mut self, func: &Function) {
        // 添加参数
        for param in &func.params {
            self.add_local(param.name.clone(), param.ty.clone());
        }

        // 遍历函数体收集 let/var 声明
        for stmt in &func.body {
            self.collect_locals_from_stmt(stmt);
        }
    }

    /// 从语句序列收集局部变量类型（供 λ 块体推断其体内 let/var 类型）。
    pub fn collect_locals_from_stmts(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            self.collect_locals_from_stmt(s);
        }
    }

    /// 从语句中收集局部变量
    fn collect_locals_from_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let { pattern, ty, value } | Stmt::Var { pattern, ty, value } => {
                let var_ty = if let Some(t) = ty {
                    t.clone()
                } else if let Ok(inferred) = self.infer_expr(value) {
                    inferred
                } else {
                    Type::Int32 // 保守推断为对象引用
                };
                self.collect_pattern_bindings(pattern, &var_ty);
                // w117b：初始化式内嵌块（`let r = match … { case _ => var x=…; func… }`、
                // `let x = if … { var y=… }`、try 块）中的局部声明/局部函数同属本
                // 函数作用域。此前未下降，块内变量不在捕获分析作用域 → 局部函数
                // 捕获被静默丢弃（读取未初始化槽的垃圾）。
                self.collect_locals_from_expr(value);
            }
            Stmt::Assign { value, .. } => {
                self.collect_locals_from_expr(value);
            }
            // w231a：局部 `const Name = v` 也是可被 λ 捕获的局部绑定——此前只
            // 收集初始化式而漏登记名字，λ 捕获分析（lambda_captures 过滤
            // type_ctx.locals）看不到该名字 → 捕获列表为空，合成函数体内按全局
            // 兜底（Global(name) 落到 heap_ptr）读取垃圾。
            Stmt::Const { name, ty, value } => {
                self.collect_locals_from_expr(value);
                let cty = ty
                    .clone()
                    .or_else(|| self.infer_expr(value).ok())
                    .unwrap_or(Type::Int64);
                self.add_local(name.clone(), cty);
            }
            // 递归处理嵌套语句
            Stmt::While { cond: _, body } | Stmt::Loop { body } => {
                for s in body {
                    self.collect_locals_from_stmt(s);
                }
            }
            Stmt::For { var, iterable, body } => {
                // w54b：循环变量按可迭代对象元素类型推断，避免一律 Int32：
                //   String → 逐字节 UInt8；Array<T> → T；Range → Int64。
                // 插值依赖该类型（否则 String 元素会被当作整数指针打印）。
                // w69a：`0..3` 字面量 Range 的 infer_expr 不可用（Expr::Range 无
                // 类型推断分支），此前落到兜底 Int32，使捕获循环变量的 λ 与
                // 创建点（Int64）类型不一致 → call_indirect 失配（D4）。
                let elem_ty = if matches!(iterable, crate::ast::Expr::Range { .. }) {
                    Type::Int64
                } else {
                    match self.infer_expr(iterable) {
                        Ok(Type::Array(e)) => (*e).clone(),
                        Ok(Type::String) => Type::UInt8,
                        Ok(Type::Range) => Type::Int64,
                        // w56d：HashMap 迭代变量是 (K, V) 元组；HashSet/ArrayList 是元素类型
                        Ok(Type::Map(k, v)) => Type::Tuple(vec![(*k).clone(), (*v).clone()]),
                        Ok(Type::Struct(n, a)) if n == "HashMap" && a.len() >= 2 => {
                            Type::Tuple(vec![a[0].clone(), a[1].clone()])
                        }
                        Ok(Type::Struct(n, a)) if n == "HashSet" || n == "ArrayList" => {
                            a.first().cloned().unwrap_or(Type::Int64)
                        }
                        _ => Type::Int32,
                    }
                };
                self.add_local(var.clone(), elem_ty);
                for s in body {
                    self.collect_locals_from_stmt(s);
                }
            }
            Stmt::WhileLet { pattern, expr, body } => {
                // w91a(g16)：while-let 的绑定名此前一律按 Int32 只登记顶层 Binding，
                // `while (let Some(v) <- x)` 的 v 嵌在 Variant 载荷里从未入作用域——
                // 外层局部函数/λ 捕获 v 时查不到类型，捕获被静默丢弃，λ 体内 v 落到
                // 错误槽位（读到闭包指针）。载荷类型按被迭代 Option<T> 的 T 推断，
                // 与 lowering 的 payload_ty 规则一致。
                let payload_ty = match self.infer_expr(expr) {
                    Ok(Type::Option(inner)) => (*inner).clone(),
                    Ok(Type::Struct(n, a)) if n == "Option" && a.len() == 1 => a[0].clone(),
                    _ => Type::Int64,
                };
                match pattern {
                    Pattern::Variant { payload: Some(p), .. } => {
                        self.collect_pattern_bindings(p, &payload_ty);
                    }
                    _ => self.collect_pattern_bindings(pattern, &payload_ty),
                }
                for s in body {
                    self.collect_locals_from_stmt(s);
                }
            }
            Stmt::DoWhile { body, .. } => {
                for s in body {
                    self.collect_locals_from_stmt(s);
                }
            }
            Stmt::Expr(expr) => {
                self.collect_locals_from_expr(expr);
            }
            Stmt::Return(Some(expr)) => {
                self.collect_locals_from_expr(expr);
            }
            _ => {}
        }
    }

    /// 从模式中收集绑定变量
    fn collect_pattern_bindings(&mut self, pattern: &Pattern, ty: &Type) {
        match pattern {
            Pattern::Binding(name) => {
                self.add_local(name.clone(), ty.clone());
            }
            Pattern::Tuple(pats) | Pattern::Or(pats) => {
                for p in pats {
                    self.collect_pattern_bindings(p, ty);
                }
            }
            // w91a(g16)：while-let 载荷（`Some(v)`）/结构体解构/类型测试里的绑定名
            // 同样入作用域（此前 Variant 载荷绑定缺失，局部函数/λ 无法捕获）。
            Pattern::Variant { payload: Some(p), .. } => {
                self.collect_pattern_bindings(p, ty);
            }
            Pattern::Struct { fields, .. } => {
                for (_, p) in fields {
                    self.collect_pattern_bindings(p, ty);
                }
            }
            Pattern::TypeTest { binding, ty: bind_ty } => {
                // w109b：类型模式 `case x: T` 的绑定类型取模式自身声明的 T，而非
                // 匹配主体静态类型。此前传的是 subject_ty（`match (anyv)` 时为 Any），
                // 使 λ/局部函数捕获按 Any(i32) 处理 Float16/Float32 绑定，读到 f32
                // 槽的位型垃圾。与 lowering 的 `local_ast_types[binding] = T` 对齐。
                if binding != "_" {
                    self.add_local(binding.clone(), bind_ty.clone());
                }
            }
            _ => {}
        }
    }

    /// w93b(NF11)：按 match 主体类型收集当前臂的绑定名与类型。
    ///
    /// 与 lowering 的 `specialize_payload_type` 对齐：优先按主体静态类型的枚举名
    /// 解析变体载荷，再按枚举泛型实参代入；无法定位时回退到按变体名查找。
    fn collect_match_bindings(&mut self, pattern: &Pattern, subject_ty: Option<&Type>) {
        let (enum_name, args): (String, Vec<Type>) = match subject_ty {
            Some(Type::Option(t)) => ("Option".to_string(), vec![(**t).clone()]),
            Some(Type::Result(a, b)) => {
                ("Result".to_string(), vec![(**a).clone(), (**b).clone()])
            }
            Some(Type::Struct(n, a)) => (n.clone(), a.clone()),
            _ => (String::new(), Vec::new()),
        };
        self.collect_match_pattern(pattern, &enum_name, &args, subject_ty);
    }

    fn collect_match_pattern(
        &mut self,
        pattern: &Pattern,
        enum_name: &str,
        args: &[Type],
        subject_ty: Option<&Type>,
    ) {
        match pattern {
            Pattern::Variant { enum_name: pn, variant_name, payload } => {
                let own = if !pn.is_empty() && pn != "_" { pn.as_str() } else { enum_name };
                let payload_ty = self
                    .enum_payload_lookup(own, variant_name, args)
                    .or_else(|| match (own, variant_name.as_str()) {
                        // 内建 Option/Result：合成定义的载荷可能是占位，按实参取。
                        ("Option", "Some") => args.first().cloned(),
                        ("Result", "Ok") => args.first().cloned(),
                        ("Result", "Err") => args.get(1).cloned(),
                        _ => None,
                    });
                if let Some(inner) = payload {
                    let pty = payload_ty.unwrap_or(Type::Int64);
                    self.collect_match_bindings(inner, Some(&pty));
                }
            }
            Pattern::Tuple(ps) => {
                if let Some(Type::Tuple(ts)) = subject_ty {
                    for (i, p) in ps.iter().enumerate() {
                        let t = ts.get(i).cloned().unwrap_or(Type::Int64);
                        self.collect_match_pattern(p, "", &[], Some(&t));
                    }
                } else {
                    for p in ps {
                        self.collect_match_pattern(p, "", &[], subject_ty);
                    }
                }
            }
            Pattern::Or(ps) => {
                for p in ps {
                    self.collect_match_pattern(p, enum_name, args, subject_ty);
                }
            }
            _ => {
                let t = subject_ty.cloned().unwrap_or(Type::Int64);
                self.collect_pattern_bindings(pattern, &t);
            }
        }
    }

    /// 解析枚举变体载荷类型（代入枚举泛型实参）。未命中返回 None。
    fn enum_payload_lookup(&self, enum_name: &str, variant: &str, args: &[Type]) -> Option<Type> {
        if let Some(vars) = self.enum_payloads.get(enum_name) {
            if let Some(t) = vars.get(variant) {
                let params = self
                    .enum_type_params
                    .get(enum_name)
                    .cloned()
                    .unwrap_or_default();
                return Some(Self::subst_payload_ty(t, &params, args));
            }
        }
        // 回退：按变体名在已登记枚举中查找（与 lowering 的 fallback 一致，
        // 排序保证确定性）。
        let mut names: Vec<&String> = self.enum_payloads.keys().collect();
        names.sort();
        for n in names {
            if let Some(t) = self.enum_payloads[n].get(variant) {
                return Some(t.clone());
            }
        }
        None
    }

    /// 按枚举泛型参数代入载荷类型中的类型参数。
    fn subst_payload_ty(ty: &Type, params: &[String], args: &[Type]) -> Type {
        match ty {
            Type::TypeParam(p) => {
                if let Some(i) = params.iter().position(|x| x == p) {
                    args.get(i).cloned().unwrap_or_else(|| ty.clone())
                } else {
                    ty.clone()
                }
            }
            Type::Tuple(ts) => Type::Tuple(
                ts.iter().map(|t| Self::subst_payload_ty(t, params, args)).collect(),
            ),
            Type::Array(t) => Type::Array(Box::new(Self::subst_payload_ty(t, params, args))),
            Type::Option(t) => Type::Option(Box::new(Self::subst_payload_ty(t, params, args))),
            Type::Struct(n, ts) => Type::Struct(
                n.clone(),
                ts.iter().map(|t| Self::subst_payload_ty(t, params, args)).collect(),
            ),
            Type::Function { params: fps, ret } => Type::Function {
                params: fps
                    .iter()
                    .map(|t| Self::subst_payload_ty(t, params, args))
                    .collect(),
                ret: Box::new(
                    ret.as_ref()
                        .as_ref()
                        .map(|t| Self::subst_payload_ty(t, params, args)),
                ),
            },
            Type::Map(k, v) => Type::Map(
                Box::new(Self::subst_payload_ty(k, params, args)),
                Box::new(Self::subst_payload_ty(v, params, args)),
            ),
            Type::Result(a, b) => Type::Result(
                Box::new(Self::subst_payload_ty(a, params, args)),
                Box::new(Self::subst_payload_ty(b, params, args)),
            ),
            _ => ty.clone(),
        }
    }

    /// 从表达式中收集局部变量（处理 Block、If、Match 等）
    fn collect_locals_from_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Block(stmts, result) => {
                for s in stmts {
                    self.collect_locals_from_stmt(s);
                }
                if let Some(e) = result {
                    self.collect_locals_from_expr(e);
                }
            }
            Expr::If { then_branch, else_branch, .. } => {
                self.collect_locals_from_expr(then_branch);
                if let Some(else_expr) = else_branch {
                    self.collect_locals_from_expr(else_expr);
                }
            }
            // w117b：if-let 分支与 try/catch/finally 块内的局部声明同样入作用域
            // （局部函数/λ 捕获需要这些名字的类型；否则捕获被静默丢弃）。
            Expr::IfLet { then_branch, else_branch, .. } => {
                self.collect_locals_from_expr(then_branch);
                if let Some(else_expr) = else_branch {
                    self.collect_locals_from_expr(else_expr);
                }
            }
            Expr::TryBlock {
                resources,
                body,
                catch_var,
                catch_type,
                catch_body,
                finally_body,
                ..
            } => {
                for (name, value) in resources {
                    let ty = self.infer_expr(value).unwrap_or(Type::Int32);
                    self.add_local(name.clone(), ty);
                }
                for s in body {
                    self.collect_locals_from_stmt(s);
                }
                if let Some(cv) = catch_var {
                    if cv != "_" {
                        self.add_local(
                            cv.clone(),
                            catch_type.clone().unwrap_or(Type::Int32),
                        );
                    }
                }
                for s in catch_body {
                    self.collect_locals_from_stmt(s);
                }
                if let Some(fin) = finally_body {
                    for s in fin {
                        self.collect_locals_from_stmt(s);
                    }
                }
            }
            Expr::Match { expr, arms } => {
                // w93b(NF11)：臂内绑定按载荷真实类型入作用域，使 λ/局部函数的
                // 捕获分析（基于 locals）能捕获 match 绑定（此前完全缺失 → 捕获
                // 被静默丢弃，λ 体读到闭包指针）。
                let subj_ty = self.infer_expr(expr).ok();
                for arm in arms {
                    self.collect_match_bindings(&arm.pattern, subj_ty.as_ref());
                    self.collect_locals_from_expr(&arm.body);
                }
            }
            _ => {
                // w117b：兜底——其它复合表达式（调用实参、二元/一元、容器字面量、
                // 索引、插值等）内部若含块表达式，其局部声明同样入作用域。
                let mut blocks: Vec<&[Stmt]> = Vec::new();
                crate::chir::lower::for_each_stmt_block_in_expr(expr, &mut |b| blocks.push(b));
                for b in blocks {
                    self.collect_locals_from_stmts(b);
                }
            }
        }
    }
}

impl Default for TypeInferenceContext {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Param, Function, StructDef, ClassDef, ClassMethod, FieldDef,
                     MatchArm as AstMatchArm, Visibility};

    fn empty_program() -> Program {
        Program {
            attr_meta: Default::default(),
            functions: vec![],
            structs: vec![],
            classes: vec![],
            enums: vec![],
            interfaces: vec![],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
            imports: vec![],
            package_name: None,
        }
    }

    fn make_param(name: &str, ty: Type) -> Param {
        Param { name: name.into(), ty, default: None, variadic: false, is_named: false, is_inout: false }
    }

    fn make_field(name: &str, ty: Type) -> FieldDef {
        FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public, name: name.into(), ty, default: None, is_mut: true, decl_kw: true }
    }

    fn make_function(name: &str, params: Vec<Param>, return_type: Option<Type>, body: Vec<Stmt>) -> Function {
        Function {
            is_unsafe: false,
            is_mut: false,
            is_c_func: false,
            is_const: false,
            visibility: Visibility::Public,
            name: name.into(),
            type_params: vec![],
            constraints: vec![],
            params,
            return_type,
            throws: None,
            body,
            extern_import: None,
        }
    }

    // ─── 字面量推断 ───

    #[test]
    fn test_infer_literal() {
        let ctx = TypeInferenceContext::new();
        assert_eq!(ctx.infer_expr(&Expr::Integer(42)).unwrap(), Type::Int64);
        assert_eq!(ctx.infer_expr(&Expr::Bool(true)).unwrap(), Type::Bool);
        assert_eq!(ctx.infer_expr(&Expr::String("hello".into())).unwrap(), Type::String);
    }

    /// w129c：std.math 返回类型表补齐 tan——此前 tan 落入未知返回类型，CHIR 以
    /// i32 发射而 RT tan 返回 f64，wasmtime 校验报 type mismatch。
    #[test]
    fn test_w129c_infer_tan_returns_float64() {
        let ctx = TypeInferenceContext::new();
        let call = Expr::Call {
            name: "tan".into(),
            type_args: None,
            args: vec![Expr::Float(1.0)],
            named_args: vec![],
        };
        assert_eq!(ctx.infer_expr(&call).unwrap(), Type::Float64);
    }

    #[test]
    fn test_w127a_infer_nested_optional_chain_spine() {
        // w127a：可选链 spine 类型——每个 `?.` 解一层 Option，普通 `.` 段在当前
        // 值类型上续接，整条链只在末尾包一层 Option。此前 OptionalChain 无推断臂，
        // 落 `_ => Int32`，使第二段起把 Option 箱当类体读。
        let mut ctx = TypeInferenceContext::new();
        ctx.add_local("a".into(), Type::Struct("A".into(), vec![]));
        let mut fa: std::collections::HashMap<String, Type> = std::collections::HashMap::new();
        fa.insert("b".into(), Type::Option(Box::new(Type::Struct("B".into(), vec![]))));
        ctx.class_fields.insert("A".into(), fa);
        let mut fb: std::collections::HashMap<String, Type> = std::collections::HashMap::new();
        fb.insert("c".into(), Type::Option(Box::new(Type::Struct("C".into(), vec![]))));
        ctx.class_fields.insert("B".into(), fb);
        let mut fc: std::collections::HashMap<String, Type> = std::collections::HashMap::new();
        fc.insert("v".into(), Type::Int64);
        ctx.class_fields.insert("C".into(), fc);

        // a.b?.c → Option<Option<C>>
        let chain_c = Expr::OptionalChain {
            object: Box::new(Expr::Field {
                object: Box::new(Expr::Var("a".into())),
                field: "b".into(),
            }),
            field: "c".into(),
            type_args: None,
        };
        assert_eq!(
            ctx.infer_expr(&chain_c).unwrap(),
            Type::Option(Box::new(Type::Option(Box::new(Type::Struct(
                "C".into(),
                vec![]
            )))))
        );

        // a.b?.c?.v → Option<Int64>
        let chain_v = Expr::OptionalChain {
            object: Box::new(chain_c),
            field: "v".into(),
            type_args: None,
        };
        assert_eq!(
            ctx.infer_expr(&chain_v).unwrap(),
            Type::Option(Box::new(Type::Int64))
        );
    }

    #[test]
    fn test_w81a_infer_integer_overflow_literal() {
        // w81a(D9)：超 i64 范围的十进制字面量（以回绕位模式存放）推断为 Int64，
        // 而非兜底 Int32（后者使 lowering 按 i32 截断成 0）。
        let ctx = TypeInferenceContext::new();
        assert_eq!(
            ctx.infer_expr(&Expr::IntegerOverflow((i64::MAX as u64) + 1, None)).unwrap(),
            Type::Int64
        );
    }

    #[test]
    fn test_w81a_infer_checked_method_returns_option() {
        // w81a(D8)：std.overflow 的 checkedX 返回 Option<接收者类型>。
        let ctx = TypeInferenceContext::new();
        let expr = Expr::MethodCall {
            object: Box::new(Expr::Integer(5)),
            method: "checkedAdd".to_string(),
            args: vec![Expr::Integer(7)],
            named_args: vec![],
            type_args: None,
            optional: false,
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Option(Box::new(Type::Int64)));
    }

    #[test]
    fn test_w84b_infer_option_some_static() {
        // w84b(D5)：`Option<Int64>.Some(v)` 静态构造推断为 Option<载荷类型>。
        // 此前按未知方法回落 Int64，使 λ 体返回 Option 的合成函数签名错误。
        let mut ctx = TypeInferenceContext::new();
        ctx.add_local("x".into(), Type::Int64);
        let expr = Expr::MethodCall {
            object: Box::new(Expr::Var("Option".into())),
            method: "Some".to_string(),
            args: vec![Expr::Binary {
                op: BinOp::Add,
                left: Box::new(Expr::Var("x".into())),
                right: Box::new(Expr::Integer(1)),
            }],
            named_args: vec![],
            type_args: None,
            optional: false,
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Option(Box::new(Type::Int64)));
    }

    #[test]
    fn test_w65c_infer_float_suffixed() {
        // 带后缀的浮点字面量按后缀推断（此前落到兜底 Int64，令浮点除法误走整数检查）。
        let ctx = TypeInferenceContext::new();
        assert_eq!(
            ctx.infer_expr(&Expr::FloatSuffixed(1.0, crate::ast::FloatSuffix::F64)).unwrap(),
            Type::Float64
        );
        assert_eq!(
            ctx.infer_expr(&Expr::FloatSuffixed(1.0, crate::ast::FloatSuffix::F32)).unwrap(),
            Type::Float32
        );
        assert_eq!(
            ctx.infer_expr(&Expr::FloatSuffixed(1.0, crate::ast::FloatSuffix::F16)).unwrap(),
            Type::Float16
        );
    }

    #[test]
    fn test_infer_float_literals() {
        let ctx = TypeInferenceContext::new();
        assert_eq!(ctx.infer_expr(&Expr::Float(3.14)).unwrap(), Type::Float64);
        assert_eq!(ctx.infer_expr(&Expr::Float32(1.0)).unwrap(), Type::Float32);
        assert_eq!(ctx.infer_expr(&Expr::Rune('A')).unwrap(), Type::Rune);
    }

    #[test]
    fn test_infer_interpolate() {
        let ctx = TypeInferenceContext::new();
        assert_eq!(ctx.infer_expr(&Expr::Interpolate(vec![])).unwrap(), Type::String);
    }

    // ─── 变量推断 ───

    #[test]
    fn test_infer_var_local() {
        let mut ctx = TypeInferenceContext::new();
        ctx.add_local("x".into(), Type::Float64);
        assert_eq!(ctx.infer_expr(&Expr::Var("x".into())).unwrap(), Type::Float64);
    }

    #[test]
    fn test_infer_var_global() {
        let mut ctx = TypeInferenceContext::new();
        ctx.globals.insert("G".into(), Type::Bool);
        assert_eq!(ctx.infer_expr(&Expr::Var("G".into())).unwrap(), Type::Bool);
    }

    #[test]
    fn test_infer_var_math_constants() {
        let ctx = TypeInferenceContext::new();
        for name in &["PI", "E", "TAU", "INF", "NAN"] {
            assert_eq!(ctx.infer_expr(&Expr::Var(name.to_string())).unwrap(), Type::Float64);
        }
    }

    #[test]
    fn test_infer_var_unknown() {
        let ctx = TypeInferenceContext::new();
        assert_eq!(ctx.infer_expr(&Expr::Var("unknown".into())).unwrap(), Type::Int32);
    }

    // ─── 二元运算推断 ───

    #[test]
    fn test_infer_binary_arithmetic() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Integer(1)),
            right: Box::new(Expr::Integer(2)),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Int64);
    }

    #[test]
    fn test_infer_binary_comparison() {
        let ctx = TypeInferenceContext::new();
        for op in &[BinOp::Lt, BinOp::Gt, BinOp::Eq, BinOp::NotEq, BinOp::LtEq, BinOp::GtEq] {
            let expr = Expr::Binary {
                op: op.clone(),
                left: Box::new(Expr::Integer(1)),
                right: Box::new(Expr::Integer(2)),
            };
            assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Bool);
        }
    }

    #[test]
    fn test_infer_binary_logical() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Binary {
            op: BinOp::LogicalAnd,
            left: Box::new(Expr::Bool(true)),
            right: Box::new(Expr::Bool(false)),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Bool);
    }

    #[test]
    fn test_infer_binary_bitwise() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Binary {
            op: BinOp::BitAnd,
            left: Box::new(Expr::Integer(0xFF)),
            right: Box::new(Expr::Integer(0x0F)),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Int64);
    }

    // ─── 一元运算推断 ───

    #[test]
    fn test_infer_unary_not() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(Expr::Bool(true)),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Bool);
    }

    #[test]
    fn test_infer_unary_neg() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Unary {
            op: UnaryOp::Neg,
            expr: Box::new(Expr::Integer(42)),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Int64);
    }

    // ─── 函数调用推断 ───

    #[test]
    fn test_infer_call_known_function() {
        let mut ctx = TypeInferenceContext::new();
        ctx.functions.insert("foo".into(), FunctionSignature {
            name: "foo".into(),
            params: vec![Type::Int64],
            return_ty: Type::Float64,
        });
        let expr = Expr::Call {
            name: "foo".into(), args: vec![Expr::Integer(1)],
            type_args: None, named_args: vec![],
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Float64);
    }

    #[test]
    fn test_infer_call_mangled() {
        let mut ctx = TypeInferenceContext::new();
        ctx.functions.insert("foo$2".into(), FunctionSignature {
            name: "foo".into(), params: vec![Type::Int64, Type::Int64], return_ty: Type::Bool,
        });
        let expr = Expr::Call {
            name: "foo".into(), args: vec![Expr::Integer(1), Expr::Integer(2)],
            type_args: None, named_args: vec![],
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Bool);
    }

    #[test]
    fn test_infer_call_builtins() {
        let ctx = TypeInferenceContext::new();
        let println_expr = Expr::Call { name: "println".into(), args: vec![], type_args: None, named_args: vec![] };
        assert_eq!(ctx.infer_expr(&println_expr).unwrap(), Type::Unit);

        let readln_expr = Expr::Call { name: "readln".into(), args: vec![], type_args: None, named_args: vec![] };
        assert_eq!(ctx.infer_expr(&readln_expr).unwrap(), Type::String);

        let exit_expr = Expr::Call { name: "exit".into(), args: vec![], type_args: None, named_args: vec![] };
        assert_eq!(ctx.infer_expr(&exit_expr).unwrap(), Type::Nothing);
    }

    #[test]
    fn test_infer_call_type_conversion() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Call { name: "Int32".into(), args: vec![Expr::Integer(42)], type_args: None, named_args: vec![] };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Int32);

        let expr = Expr::Call { name: "Float64".into(), args: vec![Expr::Integer(42)], type_args: None, named_args: vec![] };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Float64);

        let expr = Expr::Call { name: "toString".into(), args: vec![], type_args: None, named_args: vec![] };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::String);
    }

    // w55a：窄整数构造函数调用（ConstructorCall 形态，标识符首字母大写）
    // 结果类型应为 Int32，而非 `_ => Struct("UInt8")` 的指针类型。
    #[test]
    fn test_infer_ctor_narrow_int_conversion() {
        let ctx = TypeInferenceContext::new();
        for name in ["Int8", "Int16", "UInt8", "UInt16"] {
            let expr = Expr::ConstructorCall {
                name: name.into(),
                type_args: None,
                args: vec![Expr::Rune('f')],
                named_args: vec![],
            };
            assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Int32, "{} 应为 Int32", name);
        }
        let expr = Expr::ConstructorCall {
            name: "UInt32".into(),
            type_args: None,
            args: vec![Expr::Rune('f')],
            named_args: vec![],
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Int32);
    }

    #[test]
    fn test_infer_call_constructor() {
        let mut ctx = TypeInferenceContext::new();
        ctx.struct_fields.insert("Point".into(), HashMap::new());
        let expr = Expr::Call { name: "Point".into(), args: vec![], type_args: None, named_args: vec![] };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Struct("Point".into(), vec![]));
    }

    /// w132b：大写首字母的顶层函数 `Foo(x)` 被 parser 记为 ConstructorCall；若
    /// functions 表命中同名函数，结果类型应为函数返回类型而非 Struct("Foo")。
    #[test]
    fn test_infer_constructor_call_uppercase_function() {
        let mut ctx = TypeInferenceContext::new();
        ctx.functions.insert(
            "Foo$1".into(),
            FunctionSignature {
                name: "Foo".into(),
                params: vec![Type::Int64],
                return_ty: Type::Int64,
            },
        );
        let expr = Expr::ConstructorCall {
            name: "Foo".into(),
            type_args: None,
            args: vec![Expr::Integer(1)],
            named_args: vec![],
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Int64);
        // 未登记的函数名仍按构造回退（保持既有行为）。
        let bar = Expr::ConstructorCall {
            name: "Bar".into(),
            type_args: None,
            args: vec![Expr::Integer(1)],
            named_args: vec![],
        };
        assert_eq!(
            ctx.infer_expr(&bar).unwrap(),
            Type::Struct("Bar".into(), vec![])
        );
    }

    // ─── 方法调用推断 ───

    #[test]
    fn test_infer_method_return_user_defined() {
        let mut ctx = TypeInferenceContext::new();
        ctx.add_local("obj".into(), Type::Struct("MyClass".into(), vec![]));
        let mut methods = HashMap::new();
        methods.insert("getValue".into(), Type::Float64);
        ctx.class_method_returns.insert("MyClass".into(), methods);

        let expr = Expr::MethodCall {
            object: Box::new(Expr::Var("obj".into())),
            method: "getValue".into(),
            args: vec![], type_args: None, named_args: vec![],
            optional: false,
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Float64);
    }

    #[test]
    fn test_w88d_option_map_infers_body_ret_annotated() {
        // w88d(D1)：Option.map 的返回类型按 λ body 推断。`{ p: P => p.name }`
        // （P.name: String）应收为 Option<String>，而非缺省取形参类型 Option<P>
        //（后者使内联 `....getOrThrow()` 把 String 指针当 P/整数打印）。
        let mut ctx = TypeInferenceContext::new();
        let mut fields = HashMap::new();
        fields.insert("name".into(), Type::String);
        fields.insert("age".into(), Type::Int64);
        ctx.class_fields.insert("P".into(), fields);
        ctx.add_local(
            "opt".into(),
            Type::Option(Box::new(Type::Struct("P".into(), vec![]))),
        );
        let lambda = Expr::Lambda {
            params: vec![("p".into(), Type::Struct("P".into(), vec![]))],
            param_annotated: vec![true],
            return_type: None,
            parenthesized: false,
            body: Box::new(Expr::Field {
                object: Box::new(Expr::Var("p".into())),
                field: "name".into(),
            }),
        };
        let expr = Expr::MethodCall {
            object: Box::new(Expr::Var("opt".into())),
            method: "map".into(),
            args: vec![lambda],
            type_args: None,
            named_args: vec![],
            optional: false,
        };
        assert_eq!(
            ctx.infer_expr(&expr).unwrap(),
            Type::Option(Box::new(Type::String))
        );
    }

    #[test]
    fn test_w88d_option_map_infers_body_ret_unannotated() {
        // w88d(D1)：未注解 λ 形参按载荷类型注入（P），body `p.name` 推断为 String，
        // 而非把默认 Int64 形参类型当作返回（Option<Int64>）。
        let mut ctx = TypeInferenceContext::new();
        let mut fields = HashMap::new();
        fields.insert("name".into(), Type::String);
        ctx.class_fields.insert("P".into(), fields);
        ctx.add_local(
            "opt".into(),
            Type::Option(Box::new(Type::Struct("P".into(), vec![]))),
        );
        let lambda = Expr::Lambda {
            // parser 未注解形参默认记为 Int64；param_annotated=false 触发注入。
            params: vec![("p".into(), Type::Int64)],
            param_annotated: vec![false],
            return_type: None,
            parenthesized: false,
            body: Box::new(Expr::Field {
                object: Box::new(Expr::Var("p".into())),
                field: "name".into(),
            }),
        };
        let expr = Expr::MethodCall {
            object: Box::new(Expr::Var("opt".into())),
            method: "map".into(),
            args: vec![lambda],
            type_args: None,
            named_args: vec![],
            optional: false,
        };
        assert_eq!(
            ctx.infer_expr(&expr).unwrap(),
            Type::Option(Box::new(Type::String))
        );
    }

    #[test]
    fn test_infer_method_return_specialized_generic_w62b() {
        // w62b：`Box<String>` 的 get() 应取 `Box$String.get` 的具体返回类型，
        // 而非泛型模板 `Box.get` 的 TypeParam（否则链式 `get().get()` 类型退化）。
        let mut ctx = TypeInferenceContext::new();
        ctx.add_local("b".into(), Type::Struct("Box".into(), vec![Type::String]));
        let mut gen_methods = HashMap::new();
        gen_methods.insert("get".into(), Type::TypeParam("T".into()));
        ctx.class_method_returns.insert("Box".into(), gen_methods);
        let mut spec_methods = HashMap::new();
        spec_methods.insert("get".into(), Type::String);
        ctx.class_method_returns.insert("Box$String".into(), spec_methods);
        let expr = Expr::MethodCall {
            object: Box::new(Expr::Var("b".into())),
            method: "get".into(),
            args: vec![],
            type_args: None,
            named_args: vec![],
            optional: false,
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::String);
    }

    #[test]
    fn test_infer_method_return_array_builtin() {
        let ctx = TypeInferenceContext::new();
        let arr = Expr::Array(vec![Expr::Integer(1)]);
        let expr = Expr::MethodCall {
            object: Box::new(arr),
            method: "size".into(),
            args: vec![], type_args: None, named_args: vec![],
            optional: false,
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Int64);
    }

    #[test]
    fn test_infer_method_return_tostring() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::MethodCall {
            object: Box::new(Expr::Integer(42)),
            method: "toString".into(),
            args: vec![], type_args: None, named_args: vec![],
            optional: false,
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::String);
    }

    #[test]
    fn test_infer_method_return_string_builtins() {
        // 回归：String 接收者的内置方法返回类型不能落入默认 Int64，
        // 否则 `let r = s.replace(..)` 会被推断成 Int64（wasm_ty=I64），
        // println 打印出字符串指针低位而非内容。
        let ctx = TypeInferenceContext::new();
        let mk = |method: &str| Expr::MethodCall {
            object: Box::new(Expr::String("aXb".into())),
            method: method.into(),
            args: vec![Expr::String("X".into())],
            type_args: None,
            named_args: vec![],
            optional: false,
        };
        assert_eq!(ctx.infer_expr(&mk("replace")).unwrap(), Type::String);
        assert_eq!(ctx.infer_expr(&mk("trim")).unwrap(), Type::String);
        assert_eq!(ctx.infer_expr(&mk("toInt64")).unwrap(), Type::Int64);
        assert_eq!(
            ctx.infer_expr(&mk("indexOf")).unwrap(),
            Type::Option(Box::new(Type::Int64))
        );
        assert_eq!(ctx.infer_expr(&mk("isEmpty")).unwrap(), Type::Bool);
        assert_eq!(ctx.infer_expr(&mk("contains")).unwrap(), Type::Bool);
    }

    #[test]
    fn test_infer_w109c_container_method_widths() {
        // w109c：cjc 1.0.5 的 HashSet.remove 返回 Bool（是否移除成功），
        // HashMap.addIfAbsent 返回 Option<V>（已存在→Some，新插入→None）。
        let mut ctx = TypeInferenceContext::new();
        ctx.locals
            .insert("s".into(), Type::Struct("HashSet".into(), vec![Type::Int64]));
        let call = |recv: &str, method: &str| Expr::MethodCall {
            object: Box::new(Expr::Var(recv.into())),
            method: method.into(),
            args: vec![],
            type_args: None,
            named_args: vec![],
            optional: false,
        };
        assert_eq!(ctx.infer_expr(&call("s", "remove")).unwrap(), Type::Bool);
        ctx.locals.insert(
            "m".into(),
            Type::Struct("HashMap".into(), vec![Type::String, Type::Int64]),
        );
        assert_eq!(
            ctx.infer_expr(&call("m", "addIfAbsent")).unwrap(),
            Type::Option(Box::new(Type::Int64))
        );
    }

    #[test]
    fn test_infer_w54b_string_slice_split_compare() {
        // w54b: String API 余项的返回类型推断
        let ctx = TypeInferenceContext::new();
        let m = |method: &str, args: Vec<Expr>, named: Vec<(String, Expr)>| Expr::MethodCall {
            object: Box::new(Expr::String("a,b".into())),
            method: method.into(),
            args,
            type_args: None,
            named_args: named,
            optional: false,
        };
        assert_eq!(
            ctx.infer_expr(&m("split", vec![Expr::String(",".into())], vec![])).unwrap(),
            Type::Array(Box::new(Type::String))
        );
        // w143b：lines()/runes()/iterator() 返回 Iterator<…>（不再视为裸数组）。
        assert_eq!(
            ctx.infer_expr(&m("lines", vec![], vec![])).unwrap(),
            Type::Struct("Iterator".to_string(), vec![Type::String])
        );
        assert_eq!(
            ctx.infer_expr(&m("runes", vec![], vec![])).unwrap(),
            Type::Struct("Iterator".to_string(), vec![Type::Rune])
        );
        assert_eq!(
            ctx.infer_expr(&m("iterator", vec![], vec![])).unwrap(),
            Type::Struct("Iterator".to_string(), vec![Type::UInt8])
        );
        assert_eq!(ctx.infer_expr(&m("trimAscii", vec![], vec![])).unwrap(), Type::String);
        assert_eq!(ctx.infer_expr(&m("toAsciiLower", vec![], vec![])).unwrap(), Type::String);
        assert_eq!(
            ctx.infer_expr(&m("count", vec![Expr::String("a".into())], vec![])).unwrap(),
            Type::Int64
        );
        assert_eq!(
            ctx.infer_expr(&m("compare", vec![Expr::String("b".into())], vec![])).unwrap(),
            Type::Struct("Ordering".into(), vec![])
        );
        // padStart 的 padding 是命名参数
        assert_eq!(
            ctx.infer_expr(&m(
                "padStart",
                vec![Expr::Integer(5)],
                vec![("padding".into(), Expr::String("0".into()))]
            ))
            .unwrap(),
            Type::String
        );
        // 区间切片 s[0..2] → String；单下标 s[0] → UInt8
        let slice = Expr::SliceExpr {
            array: Box::new(Expr::String("abc".into())),
            start: Box::new(Expr::Integer(0)),
            end: Box::new(Expr::Integer(2)),
        };
        assert_eq!(ctx.infer_expr(&slice).unwrap(), Type::String);
        let idx = Expr::Index {
            array: Box::new(Expr::String("abc".into())),
            index: Box::new(Expr::Integer(0)),
        };
        assert_eq!(ctx.infer_expr(&idx).unwrap(), Type::UInt8);
    }

    #[test]
    fn test_w58c_infer_index_map_value_type() {
        // w58c：HashMap<K,V> 下标应返回 V（此前落到 Int64，使嵌套下标
        // `m["a"][1]` 的 ArrayList 指针被当作 Int64 数组基址）。
        let mut ctx = TypeInferenceContext::new();
        ctx.add_local(
            "m".into(),
            Type::Map(
                Box::new(Type::String),
                Box::new(Type::Struct("ArrayList".into(), vec![Type::Int64])),
            ),
        );
        let expr = Expr::Index {
            array: Box::new(Expr::Var("m".into())),
            index: Box::new(Expr::String("a".into())),
        };
        assert_eq!(
            ctx.infer_expr(&expr).unwrap(),
            Type::Struct("ArrayList".into(), vec![Type::Int64])
        );
    }

    #[test]
    fn test_infer_index_of_with_from_index_is_option() {
        // w51a: indexOf 的两参重载 indexOf(str, fromIndex) 同样返回 Option<Int64>。
        let ctx = TypeInferenceContext::new();
        let expr = Expr::MethodCall {
            object: Box::new(Expr::String("hello world hello".into())),
            method: "indexOf".into(),
            args: vec![Expr::String("hello".into()), Expr::Integer(1)],
            type_args: None,
            named_args: vec![],
            optional: false,
        };
        assert_eq!(
            ctx.infer_expr(&expr).unwrap(),
            Type::Option(Box::new(Type::Int64))
        );
    }

    // ─── 字段推断 ───

    #[test]
    fn test_infer_field_type_struct() {
        let mut ctx = TypeInferenceContext::new();
        let mut fields = HashMap::new();
        fields.insert("x".into(), Type::Float64);
        fields.insert("y".into(), Type::Float64);
        ctx.struct_fields.insert("Point".into(), fields);

        let result = ctx.infer_field_type(&Type::Struct("Point".into(), vec![]), "x").unwrap();
        assert_eq!(result, Type::Float64);
    }

    #[test]
    fn test_infer_field_type_class() {
        let mut ctx = TypeInferenceContext::new();
        let mut fields = HashMap::new();
        fields.insert("count".into(), Type::Int64);
        ctx.class_fields.insert("Counter".into(), fields);

        let result = ctx.infer_field_type(&Type::Struct("Counter".into(), vec![]), "count").unwrap();
        assert_eq!(result, Type::Int64);
    }

    #[test]
    fn test_infer_field_type_unknown() {
        let ctx = TypeInferenceContext::new();
        let result = ctx.infer_field_type(&Type::Struct("Unknown".into(), vec![]), "x").unwrap();
        assert_eq!(result, Type::Int32);
    }

    #[test]
    fn test_infer_field_expr() {
        let mut ctx = TypeInferenceContext::new();
        ctx.add_local("p".into(), Type::Struct("Point".into(), vec![]));
        let mut fields = HashMap::new();
        fields.insert("x".into(), Type::Float64);
        ctx.struct_fields.insert("Point".into(), fields);

        let expr = Expr::Field {
            object: Box::new(Expr::Var("p".into())),
            field: "x".into(),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Float64);
    }

    // ─── 数组/元组推断 ───

    #[test]
    fn test_infer_array() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Array(vec![Expr::Integer(1), Expr::Integer(2)]);
        let ty = ctx.infer_expr(&expr).unwrap();
        assert_eq!(ty, Type::Array(Box::new(Type::Int64)));
    }

    #[test]
    fn test_infer_empty_array() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Array(vec![]);
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Array(Box::new(Type::Int64)));
    }

    #[test]
    fn test_infer_index() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Index {
            array: Box::new(Expr::Array(vec![Expr::Float(1.0)])),
            index: Box::new(Expr::Integer(0)),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Float64);
    }

    #[test]
    fn test_infer_tuple() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Tuple(vec![Expr::Integer(1), Expr::Bool(true)]);
        let ty = ctx.infer_expr(&expr).unwrap();
        assert_eq!(ty, Type::Tuple(vec![Type::Int64, Type::Bool]));
    }

    // ─── 结构体/构造函数推断 ───

    #[test]
    fn test_infer_struct_init() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::StructInit {
            name: "Point".into(),
            fields: vec![],
            type_args: None,
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Struct("Point".into(), vec![]));
    }

    #[test]
    fn test_infer_constructor_call() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::ConstructorCall {
            name: "Array".into(), args: vec![],
            type_args: Some(vec![Type::Bool]), named_args: vec![],
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Array(Box::new(Type::Bool)));
    }

    #[test]
    fn test_infer_constructor_numeric_cast() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::ConstructorCall {
            name: "Float32".into(), args: vec![Expr::Integer(42)],
            type_args: None, named_args: vec![],
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Float32);
    }

    #[test]
    fn test_w81c_expand_type_alias() {
        // w81c(D18)：`type IntList = ArrayList<Int64>` 别名展开为泛型实例（含嵌套）。
        let mut ctx = TypeInferenceContext::new();
        ctx.type_aliases.insert(
            "IntList".into(),
            Type::Struct("ArrayList".into(), vec![Type::Int64]),
        );
        // 直接别名 → 展开为 ArrayList<Int64>
        assert_eq!(
            ctx.expand_type_alias(&Type::Struct("IntList".into(), vec![])),
            Type::Struct("ArrayList".into(), vec![Type::Int64])
        );
        // 嵌套（Array<IntList>）→ 内层同样展开
        assert_eq!(
            ctx.expand_type_alias(&Type::Array(Box::new(Type::Struct("IntList".into(), vec![])))),
            Type::Array(Box::new(Type::Struct("ArrayList".into(), vec![Type::Int64])))
        );
        // 未知名字保持不变
        assert_eq!(
            ctx.expand_type_alias(&Type::Struct("Plain".into(), vec![])),
            Type::Struct("Plain".into(), vec![])
        );
    }

    // ─── If/Match 推断 ───

    #[test]
    fn test_infer_if_with_else() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::If {
            cond: Box::new(Expr::Bool(true)),
            then_branch: Box::new(Expr::Integer(1)),
            else_branch: Some(Box::new(Expr::Integer(2))),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Int64);
    }

    #[test]
    fn test_infer_if_without_else() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::If {
            cond: Box::new(Expr::Bool(true)),
            then_branch: Box::new(Expr::Integer(1)),
            else_branch: None,
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Unit);
    }

    #[test]
    fn test_infer_match() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Match {
            expr: Box::new(Expr::Integer(1)),
            arms: vec![AstMatchArm {
                pattern: Pattern::Binding("x".into()),
                guard: None,
                body: Box::new(Expr::String("hello".into())),
            }],
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::String);
    }

    #[test]
    fn test_infer_match_empty() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Match {
            expr: Box::new(Expr::Integer(1)),
            arms: vec![],
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Unit);
    }

    // w54d：parser 把 match/if 分支体包装为 Expr::Block(stmts, result)，
    // 守卫绑定分支和字符串结果都必须按块结果推断（此前落兜底 Int32 → 按指针打印）。
    #[test]
    fn test_w54d_infer_match_guarded_block_body_string() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Match {
            expr: Box::new(Expr::Integer(3)),
            arms: vec![AstMatchArm {
                pattern: Pattern::Binding("n".into()),
                guard: Some(Box::new(Expr::Bool(true))),
                body: Box::new(Expr::Block(vec![], Some(Box::new(Expr::String("big".into()))))),
            }],
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::String);
    }

    #[test]
    fn test_w54d_infer_if_multi_stmt_block_result() {
        let ctx = TypeInferenceContext::new();
        let then_branch = Expr::Block(
            vec![Stmt::Let {
                pattern: Pattern::Binding("a".into()),
                ty: None,
                value: Expr::Integer(1),
            }],
            Some(Box::new(Expr::String("x".into()))),
        );
        let expr = Expr::If {
            cond: Box::new(Expr::Bool(true)),
            then_branch: Box::new(then_branch),
            else_branch: Some(Box::new(Expr::String("y".into()))),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::String);
    }

    #[test]
    fn test_w54d_infer_try_block_value_from_catch() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::TryBlock {
            resources: vec![],
            body: vec![Stmt::Expr(Expr::Throw(Box::new(Expr::String("bad".into()))))],
            catch_var: Some("e".into()),
            catch_type: None,
            catch_types: vec![],
            catch_body: vec![Stmt::Expr(Expr::String("caught".into()))],
            catch_clauses: vec![],
            finally_body: None,
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::String);
    }

    #[test]
    fn test_w54d_infer_lambda_with_capture_ret() {
        let mut ctx = TypeInferenceContext::new();
        ctx.add_local("base".into(), Type::Int64);
        let expr = Expr::Lambda {
            params: vec![("v".into(), Type::Int64)],
            param_annotated: vec![true],
            return_type: None,
            parenthesized: false,
            body: Box::new(Expr::Binary {
                op: BinOp::Add,
                left: Box::new(Expr::Var("v".into())),
                right: Box::new(Expr::Var("base".into())),
            }),
        };
        match ctx.infer_expr(&expr).unwrap() {
            Type::Function { params, ret } => {
                assert_eq!(params, vec![Type::Int64]);
                assert_eq!(*ret, Some(Type::Int64));
            }
            other => panic!("expected Function, got {:?}", other),
        }
    }

    // ─── add_local / get_local ───

    #[test]
    fn test_add_get_local() {
        let mut ctx = TypeInferenceContext::new();
        assert!(ctx.get_local("x").is_none());
        ctx.add_local("x".into(), Type::Bool);
        assert_eq!(ctx.get_local("x").unwrap(), &Type::Bool);
    }

    // ─── from_program ───

    #[test]
    fn test_from_program_functions() {
        let mut prog = empty_program();
        prog.functions.push(make_function("add", vec![
            make_param("a", Type::Int64), make_param("b", Type::Int64),
        ], Some(Type::Int64), vec![]));
        let ctx = TypeInferenceContext::from_program(&prog);
        assert!(ctx.functions.contains_key("add"));
        assert!(ctx.functions.contains_key("add$2"));
    }

    #[test]
    fn test_from_program_structs() {
        let mut prog = empty_program();
        prog.structs.push(StructDef {
            decl_order: 0,
            visibility: Visibility::Public,
            name: "Point".into(),
            type_params: vec![], constraints: vec![],
            fields: vec![make_field("x", Type::Float64), make_field("y", Type::Float64)],
        
        inits: vec![],
        primary_ctor_params: vec![],
        primary_ctor_member_flags: vec![],

has_primary_ctor: false,

primary_ctor_visibility: crate::ast::Visibility::Internal,
is_c: false,
});
        let ctx = TypeInferenceContext::from_program(&prog);
        let fields = ctx.struct_fields.get("Point").unwrap();
        assert_eq!(fields.get("x").unwrap(), &Type::Float64);
        assert_eq!(fields.get("y").unwrap(), &Type::Float64);
    }

    #[test]
    fn test_from_program_classes_with_methods() {
        let mut prog = empty_program();
        prog.classes.push(ClassDef {
            decl_order: 0,
            visibility: Visibility::Public,
            name: "Counter".into(),
            type_params: vec![], constraints: vec![],
            is_abstract: false, is_sealed: false, is_open: false,
            has_decl_attr: false,
            extends: None, implements: vec![],
            supertype_args: vec![],
            fields: vec![make_field("count", Type::Int64)],
            init: None, deinit: None, static_init: None,
            inits: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],
            methods: vec![ClassMethod {
                override_: false,
                has_override_kw: false,
                is_static: false,
                is_open: false,
                is_abstract: false,
                has_body: true,
                is_prop_mut: false,
                is_const: false,
                func: make_function("Counter.get", vec![
                    make_param("this", Type::Struct("Counter".into(), vec![])),
                ], Some(Type::Int64), vec![]),
            }],
        });
        let ctx = TypeInferenceContext::from_program(&prog);
        assert!(ctx.class_fields.contains_key("Counter"));
        let methods = ctx.class_method_returns.get("Counter").unwrap();
        assert_eq!(methods.get("get").unwrap(), &Type::Int64);
        assert!(ctx.functions.contains_key("Counter.get"));
    }

    #[test]
    fn test_from_program_inheritance() {
        let mut prog = empty_program();
        let base_class = ClassDef {
            decl_order: 0,
            visibility: Visibility::Public, name: "Base".into(),
            type_params: vec![], constraints: vec![],
            is_abstract: false, is_sealed: false, is_open: true,
            has_decl_attr: false,
            extends: None, implements: vec![],
            supertype_args: vec![],
            fields: vec![make_field("id", Type::Int64)],
            init: None, deinit: None, static_init: None,
            inits: vec![],
            primary_ctor_params: vec![], methods: vec![],
            primary_ctor_member_flags: vec![],
        };
        let child_class = ClassDef {
            decl_order: 0,
            visibility: Visibility::Public, name: "Child".into(),
            type_params: vec![], constraints: vec![],
            is_abstract: false, is_sealed: false, is_open: false,
            has_decl_attr: false,
            extends: Some("Base".into()), implements: vec![],
            supertype_args: vec![],
            fields: vec![make_field("name", Type::String)],
            init: None, deinit: None, static_init: None,
            inits: vec![],
            primary_ctor_params: vec![], methods: vec![],
            primary_ctor_member_flags: vec![],
        };
        prog.classes.push(base_class);
        prog.classes.push(child_class);
        let ctx = TypeInferenceContext::from_program(&prog);
        let child_fields = ctx.class_fields.get("Child").unwrap();
        assert_eq!(child_fields.get("name").unwrap(), &Type::String);
        assert_eq!(child_fields.get("id").unwrap(), &Type::Int64);
    }

    // ─── collect_locals_from_function ───

    #[test]
    fn test_collect_locals_from_function() {
        let mut ctx = TypeInferenceContext::new();
        let func = make_function("test", vec![make_param("a", Type::Int64)], Some(Type::Bool), vec![
            Stmt::Let {
                pattern: Pattern::Binding("x".into()),
                ty: Some(Type::Float64),
                value: Expr::Float(1.0),
            },
            Stmt::Var {
                pattern: Pattern::Binding("y".into()),
                ty: None,
                value: Expr::Integer(0),
            },
        ]);
        ctx.collect_locals_from_function(&func);
        assert_eq!(ctx.get_local("a").unwrap(), &Type::Int64);
        assert_eq!(ctx.get_local("x").unwrap(), &Type::Float64);
        assert_eq!(ctx.get_local("y").unwrap(), &Type::Int64);
    }

    #[test]
    fn test_collect_locals_string_method_result() {
        // 回归：`let r = "aXb".replace(...)` 的局部变量类型应为 String，
        // 而非默认 Int64（否则 println 打印指针低位）。
        let mut ctx = TypeInferenceContext::new();
        let replace = Expr::MethodCall {
            object: Box::new(Expr::String("aXb".into())),
            method: "replace".into(),
            args: vec![Expr::String("X".into()), Expr::String("-".into())],
            type_args: None,
            named_args: vec![],
            optional: false,
        };
        let trim = Expr::MethodCall {
            object: Box::new(Expr::String("  x  ".into())),
            method: "trim".into(),
            args: vec![],
            type_args: None,
            named_args: vec![],
            optional: false,
        };
        let func = make_function("test", vec![], None, vec![
            Stmt::Let { pattern: Pattern::Binding("r".into()), ty: None, value: replace },
            Stmt::Let { pattern: Pattern::Binding("t".into()), ty: None, value: trim },
        ]);
        ctx.collect_locals_from_function(&func);
        assert_eq!(ctx.get_local("r").unwrap(), &Type::String);
        assert_eq!(ctx.get_local("t").unwrap(), &Type::String);
    }

    #[test]
    fn test_collect_locals_nested() {
        let mut ctx = TypeInferenceContext::new();
        let func = make_function("test", vec![], None, vec![
            Stmt::While {
                cond: Expr::Bool(true),
                body: vec![Stmt::Let {
                    pattern: Pattern::Binding("inner".into()),
                    ty: Some(Type::Bool),
                    value: Expr::Bool(false),
                }],
            },
            Stmt::For {
                var: "i".into(),
                iterable: Expr::Integer(0),
                body: vec![],
            },
        ]);
        ctx.collect_locals_from_function(&func);
        assert_eq!(ctx.get_local("inner").unwrap(), &Type::Bool);
        assert!(ctx.get_local("i").is_some());
    }

    /// w91a(g16)：while-let 的 Variant 载荷绑定必须入作用域且按 Option<T> 的 T
    /// 定类型——否则外层局部函数/λ 捕获该名时查不到类型，捕获被静默丢弃。
    #[test]
    fn test_w91a_whilelet_variant_payload_binding_in_scope() {
        let mut ctx = TypeInferenceContext::new();
        let func = make_function("test", vec![], None, vec![
            Stmt::Var {
                pattern: Pattern::Binding("x".into()),
                ty: Some(Type::Option(Box::new(Type::Int64))),
                value: Expr::Some(Box::new(Expr::Integer(1))),
            },
            Stmt::WhileLet {
                pattern: Pattern::Variant {
                    enum_name: "Option".into(),
                    variant_name: "Some".into(),
                    payload: Some(Box::new(Pattern::Binding("v".into()))),
                },
                expr: Box::new(Expr::Var("x".into())),
                body: vec![],
            },
        ]);
        ctx.collect_locals_from_function(&func);
        assert_eq!(ctx.get_local("v").unwrap(), &Type::Int64);
    }

    /// w93b(NF11)：match 臂绑定（含变体载荷与元组载荷）须按真实载荷类型入作用域，
    /// 使外层 λ/局部函数的捕获分析能捕获该名（此前完全缺失 → 捕获被静默丢弃）。
    #[test]
    fn test_w93b_match_arm_binding_in_scope() {
        let mut prog = empty_program();
        prog.enums.push(crate::ast::EnumDef {
            visibility: Visibility::Public,
            name: "E".into(),
            type_params: vec![],
            constraints: vec![],
            variants: vec![
                crate::ast::EnumVariant { name: "A".into(), payload: Some(Type::Int64) },
                crate::ast::EnumVariant {
                    name: "B".into(),
                    payload: Some(Type::Tuple(vec![Type::Int64, Type::Int64])),
                },
            ],
            props: vec![],
            derives_equatable: false,
        });
        let mut ctx = TypeInferenceContext::from_program(&prog);
        let func = make_function("test", vec![], None, vec![
            Stmt::Var {
                pattern: Pattern::Binding("e".into()),
                ty: Some(Type::Struct("E".into(), vec![])),
                value: Expr::Var("e".into()),
            },
            Stmt::Expr(Expr::Match {
                expr: Box::new(Expr::Var("e".into())),
                arms: vec![
                    AstMatchArm {
                        pattern: Pattern::Variant {
                            enum_name: "E".into(),
                            variant_name: "A".into(),
                            payload: Some(Box::new(Pattern::Binding("x".into()))),
                        },
                        guard: None,
                        body: Box::new(Expr::Integer(0)),
                    },
                    AstMatchArm {
                        pattern: Pattern::Variant {
                            enum_name: "E".into(),
                            variant_name: "B".into(),
                            payload: Some(Box::new(Pattern::Tuple(vec![
                                Pattern::Binding("p".into()),
                                Pattern::Binding("q".into()),
                            ]))),
                        },
                        guard: None,
                        body: Box::new(Expr::Integer(0)),
                    },
                ],
            }),
        ]);
        ctx.collect_locals_from_function(&func);
        assert_eq!(ctx.get_local("x"), Some(&Type::Int64));
        assert_eq!(ctx.get_local("p"), Some(&Type::Int64));
        assert_eq!(ctx.get_local("q"), Some(&Type::Int64));
    }

    // ─── infer_return_type_from_body ───

    #[test]
    fn test_infer_return_type_from_body() {
        let ctx = TypeInferenceContext::new();
        let body = vec![
            Stmt::Expr(Expr::Integer(0)),
            Stmt::Return(Some(Expr::Float(3.14))),
        ];
        let result = infer_return_type_from_body(&body, &ctx);
        assert_eq!(result, Some(Type::Float64));
    }

    #[test]
    fn test_infer_return_type_from_body_none() {
        let ctx = TypeInferenceContext::new();
        let body = vec![Stmt::Expr(Expr::Integer(0))];
        assert_eq!(infer_return_type_from_body(&body, &ctx), None);
    }

    #[test]
    fn test_infer_return_type_nested_in_loop() {
        let ctx = TypeInferenceContext::new();
        let body = vec![
            Stmt::While {
                cond: Expr::Bool(true),
                body: vec![Stmt::Return(Some(Expr::String("done".into())))],
            },
        ];
        let result = infer_return_type_from_body(&body, &ctx);
        assert_eq!(result, Some(Type::String));
    }

    // ─── Default trait ───

    #[test]
    fn test_default() {
        let ctx = TypeInferenceContext::default();
        assert!(ctx.locals.is_empty());
        assert!(ctx.functions.is_empty());
    }

    // ─── String 重复运算符 ───

    #[test]
    fn test_infer_string_repeat_mul() {
        // `"f" * 16` 走 String 重复重载，结果类型仍为 String
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Binary {
            op: BinOp::Mul,
            left: Box::new(Expr::String("f".into())),
            right: Box::new(Expr::Integer(16)),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::String);
    }

    #[test]
    fn test_infer_numeric_mul_still_numeric() {
        let ctx = TypeInferenceContext::new();
        let expr = Expr::Binary {
            op: BinOp::Mul,
            left: Box::new(Expr::Integer(6)),
            right: Box::new(Expr::Integer(7)),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Int64);
    }

    // ─── w56c: 枚举变体类型 ───

    #[test]
    fn test_infer_enum_variant_is_struct() {
        // `Color.Green` 的类型应为枚举 Struct("Color")，使 match 主体按枚举解析。
        let ctx = TypeInferenceContext::new();
        let expr = Expr::VariantConst {
            enum_name: "Color".to_string(),
            variant_name: "Green".to_string(),
            arg: None,
            type_args: None,
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::Struct("Color".to_string(), vec![]));
    }

    // ─── w62c: std.convert parse 静态调用返回类型 ───

    #[test]
    fn test_infer_parse_static_return_types() {
        // Int64.parse(s) → Int64；Float64.parse(s) → Float64（接收者是类型名，
        // 不能走通用的未知变量 → Int32 推断路径）。
        let ctx = TypeInferenceContext::new();
        let mk = |cls: &str| Expr::MethodCall {
            object: Box::new(Expr::Var(cls.to_string())),
            method: "parse".to_string(),
            args: vec![Expr::String("1".into())],
            named_args: vec![],
            type_args: None,
            optional: false,
        };
        assert_eq!(ctx.infer_expr(&mk("Int64")).unwrap(), Type::Int64);
        assert_eq!(ctx.infer_expr(&mk("Float64")).unwrap(), Type::Float64);
    }

    // ─── w84a: UInt64/UIntNative 构造保留无符号静态类型（D-U64-2） ───

    #[test]
    fn test_w84a_uint64_ctor_keeps_unsigned_type() {
        // `UInt64(x)` 曾推断为 Int64，使其参与的 `*`/`/`/`%` 走有符号路径
        // （合法乘积被按有符号上限误判溢出）。两种 AST 形态都要保留无符号类型。
        let ctx = TypeInferenceContext::new();
        let ctor = |n: &str| Expr::ConstructorCall {
            name: n.to_string(),
            type_args: None,
            args: vec![Expr::Integer(1)],
            named_args: vec![],
        };
        assert_eq!(ctx.infer_expr(&ctor("UInt64")).unwrap(), Type::UInt64);
        assert_eq!(ctx.infer_expr(&ctor("UIntNative")).unwrap(), Type::UIntNative);
        assert_eq!(ctx.infer_expr(&ctor("Int64")).unwrap(), Type::Int64);

        let call = Expr::Call {
            name: "UInt64".to_string(),
            type_args: None,
            args: vec![Expr::Integer(1)],
            named_args: vec![],
        };
        assert_eq!(ctx.infer_expr(&call).unwrap(), Type::UInt64);
    }

    // ─── w67a: 导入别名解析回真实类型名（D17） ───

    #[test]
    fn test_w67a_import_alias_canon_name() {
        // `import std.collection.ArrayList as AL` → AL 解析回 ArrayList，使
        // `AL<Int64>()` 走内置容器布局而非普通泛型结构体。
        let mut p = empty_program();
        p.imports.push(crate::ast::Import {
            module_path: vec!["std".into(), "collection".into(), "ArrayList".into()],
            items: None,
            wildcard: false,
            alias: Some("AL".into()),
            visibility: crate::ast::Visibility::Private,
        });
        let ctx = TypeInferenceContext::from_program(&p);
        assert_eq!(ctx.canon_name("AL"), "ArrayList");
        assert_eq!(ctx.canon_name("ArrayList"), "ArrayList");
        assert_eq!(ctx.canon_name("Other"), "Other");
        // 别名构造 `<AL<Int64>>()` 的推断类型为容器 Struct 表示（w219a：与
        // lowering 产物 Struct("ArrayList",[T]) 对齐；此前误推为 Array，使
        // 内联构造表达式的内联 get/下标/for-in 按原生数组布局读集合头）。
        let expr = Expr::ConstructorCall {
            name: "AL".to_string(),
            args: vec![],
            named_args: vec![],
            type_args: Some(vec![Type::Int64]),
        };
        assert_eq!(
            ctx.infer_expr(&expr).unwrap(),
            Type::Struct("ArrayList".to_string(), vec![Type::Int64])
        );
    }

    // w219a：内联构造表达式的静态类型必须与 lowering 的容器 Struct 表示一致
    // （Array 保持 Array；ArrayList/LinkedList 为 Struct；ArrayStack/HashMap/
    // HashSet 走各自容器形态），否则内联用法的下游分派按错误布局读取。
    #[test]
    fn test_w219a_inline_collection_ctor_ty() {
        let ctx = TypeInferenceContext::new();
        let mk = |name: &str, tas: Vec<Type>| Expr::ConstructorCall {
            name: name.to_string(),
            args: vec![],
            named_args: vec![],
            type_args: Some(tas),
        };
        assert_eq!(
            ctx.infer_expr(&mk("ArrayList", vec![Type::Int64])).unwrap(),
            Type::Struct("ArrayList".to_string(), vec![Type::Int64])
        );
        assert_eq!(
            ctx.infer_expr(&mk("LinkedList", vec![Type::String])).unwrap(),
            Type::Struct("LinkedList".to_string(), vec![Type::String])
        );
        assert_eq!(
            ctx.infer_expr(&mk("Array", vec![Type::Int64])).unwrap(),
            Type::Array(Box::new(Type::Int64))
        );
        assert_eq!(
            ctx.infer_expr(&mk("ArrayStack", vec![Type::Int64])).unwrap(),
            Type::Struct("ArrayStack".to_string(), vec![Type::Int64])
        );
        assert_eq!(
            ctx.infer_expr(&mk("HashSet", vec![Type::Int64])).unwrap(),
            Type::Struct("HashSet".to_string(), vec![Type::Int64])
        );
    }

    #[test]
    fn test_infer_flatten_returns_inner_array() {
        // w67c（D15）：Array<Array<T>>.flatten() → Array<T>。
        let mut ctx = TypeInferenceContext::new();
        ctx.locals.insert(
            "xs".to_string(),
            Type::Array(Box::new(Type::Array(Box::new(Type::Int64)))),
        );
        let call = Expr::MethodCall {
            object: Box::new(Expr::Var("xs".to_string())),
            method: "flatten".to_string(),
            args: vec![],
            named_args: vec![],
            type_args: None,
            optional: false,
        };
        assert_eq!(
            ctx.infer_expr(&call).unwrap(),
            Type::Array(Box::new(Type::Int64))
        );
    }

    #[test]
    fn test_w90b_subst_ret_with_receiver() {
        // w90b（x05）：泛型扩展/模板方法返回类型仍是类型形参时，按接收者实参代入。
        let mut ctx = TypeInferenceContext::new();
        ctx.functions.insert(
            "ArrayList.secondOr".to_string(),
            FunctionSignature {
                name: "ArrayList.secondOr".to_string(),
                params: vec![
                    Type::Struct("ArrayList".to_string(), vec![Type::TypeParam("T".to_string())]),
                    Type::TypeParam("T".to_string()),
                ],
                return_ty: Type::TypeParam("T".to_string()),
            },
        );
        let obj = Type::Struct("ArrayList".to_string(), vec![Type::String]);
        let ret = ctx.subst_ret_with_receiver(
            Type::TypeParam("T".to_string()),
            &obj,
            "ArrayList",
            "secondOr",
            2,
        );
        assert_eq!(ret, Type::String);
    }

    #[test]
    fn test_w205a_subst_this_type() {
        // w205a：`This` 返回按接收者静态类型代入；嵌套容器/元组/函数类型内的
        // This 一并代入；接收者不是具体 Struct 时保持原样（避免错误代入）。
        let recv = Type::Struct("Derived".into(), vec![]);
        assert_eq!(subst_this_type(&Type::This, &recv), recv);
        assert_eq!(
            subst_this_type(&Type::Option(Box::new(Type::This)), &recv),
            Type::Option(Box::new(recv.clone()))
        );
        assert_eq!(
            subst_this_type(&Type::Tuple(vec![Type::This, Type::Int64]), &recv),
            Type::Tuple(vec![recv.clone(), Type::Int64])
        );
        assert_eq!(
            subst_this_type(
                &Type::Struct("Box".into(), vec![Type::This]),
                &Type::Struct("Box".into(), vec![Type::String]),
            ),
            Type::Struct("Box".into(), vec![Type::Struct("Box".into(), vec![Type::String])])
        );
        // 非 Struct 接收者（如接口/未知）不代入。
        assert_eq!(
            subst_this_type(&Type::This, &Type::Int64),
            Type::This
        );
    }

    #[test]
    fn test_w205a_infer_method_return_self_type() {
        // w205a：类方法返回 `This` 时，`let y = x.self()` 的推断类型须为接收者
        // 静态类型（而非裸 This，否则后续 `y.method()` 无类派发信息）。
        let mut ctx = TypeInferenceContext::new();
        let mut methods = HashMap::new();
        methods.insert("self".into(), Type::This);
        ctx.class_method_returns.insert("Base".into(), methods.clone());
        // from_program 的继承合并会把父类方法表并入子类（同一份 `This`）。
        ctx.class_method_returns.insert("Derived".into(), methods);

        // 子类接收者：This = 接收者静态类型（self-type 语义）。
        let derived = Type::Struct("Derived".into(), vec![]);
        assert_eq!(
            ctx.infer_method_return(&derived, "self", &[]).unwrap(),
            derived
        );
        // 父类接收者：This = 父类静态类型（cjc：`b.self()` 静态类型为 Base）。
        let base = Type::Struct("Base".into(), vec![]);
        assert_eq!(ctx.infer_method_return(&base, "self", &[]).unwrap(), base);
        // 非 This 返回不受影响。
        let mut methods2 = HashMap::new();
        methods2.insert("name".into(), Type::String);
        ctx.class_method_returns.insert("Base".into(), methods2);
        assert_eq!(
            ctx.infer_method_return(&base, "name", &[]).unwrap(),
            Type::String
        );
    }

    #[test]
    fn test_infer_curried_zip_returns_tuple_array() {
        // w67c（D14）：zip(b)(a)（a: Array<Int64>，b: Array<String>）
        // → Array<(Int64, String)>。
        let mut ctx = TypeInferenceContext::new();
        ctx.locals
            .insert("a".to_string(), Type::Array(Box::new(Type::Int64)));
        ctx.locals
            .insert("b".to_string(), Type::Array(Box::new(Type::String)));
        let invoke = Expr::Invoke {
            callee: Box::new(Expr::Call {
                name: "zip".to_string(),
                type_args: None,
                args: vec![Expr::Var("b".to_string())],
                named_args: vec![],
            }),
            args: vec![Expr::Var("a".to_string())],
            named_args: vec![],
        };
        assert_eq!(
            ctx.infer_expr(&invoke).unwrap(),
            Type::Array(Box::new(Type::Tuple(vec![Type::Int64, Type::String])))
        );
    }

    #[test]
    fn test_w131c_infer_unary_not_integer_type() {
        // w131c：整数上的 `!` 是按位取反，结果类型同操作数；Bool 仍为逻辑非。
        let ctx = TypeInferenceContext::new();
        for ty in [
            Type::Int8,
            Type::Int16,
            Type::Int32,
            Type::Int64,
            Type::IntNative,
            Type::UInt8,
            Type::UInt16,
            Type::UInt32,
            Type::UInt64,
            Type::UIntNative,
        ] {
            assert_eq!(
                ctx.infer_unary_result(&UnaryOp::Not, &ty).unwrap(),
                ty,
                "not({:?})",
                ty
            );
        }
        assert_eq!(
            ctx.infer_unary_result(&UnaryOp::Not, &Type::Bool).unwrap(),
            Type::Bool
        );
    }

    #[test]
    fn test_w69c_infer_unary_operator_returns_class() {
        // w69c：类上重载的一元 `!`/`-` 结果类型取运算符方法返回类型
        // （`(!Flag(true))` 是 Flag，而非默认 Bool），供链式方法分派。
        let mut ctx = TypeInferenceContext::new();
        let mut flag_methods = HashMap::new();
        flag_methods.insert("op_not".to_string(), Type::Struct("Flag".to_string(), vec![]));
        flag_methods.insert("op_sub".to_string(), Type::Struct("Flag".to_string(), vec![]));
        ctx.class_method_returns.insert("Flag".to_string(), flag_methods);

        let flag_ty = Type::Struct("Flag".to_string(), vec![]);
        assert_eq!(
            ctx.infer_unary_result(&UnaryOp::Not, &flag_ty).unwrap(),
            flag_ty
        );
        assert_eq!(
            ctx.infer_unary_result(&UnaryOp::Neg, &flag_ty).unwrap(),
            flag_ty
        );
        // 无重载的普通类型保持既有语义。
        assert_eq!(
            ctx.infer_unary_result(&UnaryOp::Not, &Type::Bool).unwrap(),
            Type::Bool
        );
    }

    #[test]
    fn test_w77a_iface_method_level_generic_return() {
        // w77a：接口 `func map<U>(f: (T) -> U): Box<U>` 的接收者为 `Box<String>`，
        // λ `{ s => s.size }` 应推断 U=Int64，返回 `Box<Int64>`（而非含未绑定 U）。
        let ctx = TypeInferenceContext::new();
        let decl_params = vec![Type::Function {
            params: vec![Type::TypeParam("T".into())],
            ret: Box::new(Some(Type::TypeParam("U".into()))),
        }];
        let decl_ret = Type::Struct("Box".into(), vec![Type::TypeParam("U".into())]);
        let lambda = Expr::Lambda {
            params: vec![("s".to_string(), Type::Int64)],
            param_annotated: vec![false],
            return_type: None,
            parenthesized: false,
            body: Box::new(Expr::MethodCall {
                object: Box::new(Expr::Var("s".into())),
                method: "size".into(),
                args: vec![],
                named_args: vec![],
                type_args: None,
                optional: false,
            }),
        };
        let class_names = vec!["T".to_string()];
        let class_vals = vec![Type::String];
        let got = ctx.infer_iface_method_ret(
            &decl_params,
            &decl_ret,
            &class_names,
            &class_vals,
            std::slice::from_ref(&lambda),
        );
        assert_eq!(
            got,
            Some(Type::Struct("Box".into(), vec![Type::Int64])),
            "U must be inferred from lambda body as Int64"
        );
    }
}

/// w205a：把类型中的 `This`（接收者自身类型）替换为接收者的静态类型。
///
/// `This` 的语义是「当前实例的类型」：在父类方法签名里写 `This`、在子类
/// receiver 上调用时结果即为子类类型（self-type 的协变语义）。推断层只认识
/// `Struct(name, args)`，因此必须在方法返回类型流入局部变量/链式 receiver
/// 之前代入，否则后续字段/方法派发无类型信息（返回 0/空串）。
/// 递归处理容器/元组/函数类型中嵌套的 `This`；接收者本身不是具体 `Struct`
/// （如仍是 `This`/未知）时保持原样，避免错误代入。
pub(crate) fn subst_this_type(ret: &Type, recv: &Type) -> Type {
    let recv = match recv {
        Type::Struct(n, args) => Type::Struct(n.clone(), args.clone()),
        _ => return ret.clone(),
    };
    fn go(t: &Type, recv: &Type) -> Type {
        match t {
            Type::This => recv.clone(),
            Type::Array(i) => Type::Array(Box::new(go(i, recv))),
            Type::VArray(i, n) => Type::VArray(Box::new(go(i, recv)), *n),
            Type::Option(i) => Type::Option(Box::new(go(i, recv))),
            Type::Slice(i) => Type::Slice(Box::new(go(i, recv))),
            Type::Map(k, v) => Type::Map(Box::new(go(k, recv)), Box::new(go(v, recv))),
            Type::Result(k, v) => Type::Result(Box::new(go(k, recv)), Box::new(go(v, recv))),
            Type::Tuple(ts) => Type::Tuple(ts.iter().map(|x| go(x, recv)).collect()),
            Type::Struct(n, args) => {
                Type::Struct(n.clone(), args.iter().map(|x| go(x, recv)).collect())
            }
            Type::Function { params, ret } => Type::Function {
                params: params.iter().map(|x| go(x, recv)).collect(),
                ret: Box::new(ret.as_ref().as_ref().map(|r| go(r, recv))),
            },
            other => other.clone(),
        }
    }
    go(ret, &recv)
}

/// w73b（项 3）：类型中是否含未绑定的 TypeParam（用于判断泛型模板签名）。
pub(crate) fn ty_has_type_param(ty: &Type) -> bool {
    match ty {
        Type::TypeParam(_) => true,
        Type::Array(i) | Type::Option(i) | Type::Slice(i) => ty_has_type_param(i),
        Type::Map(k, v) | Type::Result(k, v) => ty_has_type_param(k) || ty_has_type_param(v),
        Type::Tuple(ts) => ts.iter().any(ty_has_type_param),
        Type::Struct(_, args) => args.iter().any(ty_has_type_param),
        Type::Function { params, ret } => {
            params.iter().any(ty_has_type_param)
                || ret.as_ref().as_ref().map_or(false, ty_has_type_param)
        }
        _ => false,
    }
}

/// w90b（x05）：按出现顺序收集类型中的类型参数名（去重）。
fn collect_tp_names_infer(ty: &Type, out: &mut Vec<String>) {
    match ty {
        Type::TypeParam(n) => {
            if !out.iter().any(|x| x == n) {
                out.push(n.clone());
            }
        }
        Type::Array(i) | Type::Option(i) | Type::Slice(i) => collect_tp_names_infer(i, out),
        Type::Map(k, v) | Type::Result(k, v) => {
            collect_tp_names_infer(k, out);
            collect_tp_names_infer(v, out);
        }
        Type::Tuple(ts) => {
            for t in ts {
                collect_tp_names_infer(t, out);
            }
        }
        Type::Struct(_, args) => {
            for a in args {
                collect_tp_names_infer(a, out);
            }
        }
        Type::Function { params, ret } => {
            for p in params {
                collect_tp_names_infer(p, out);
            }
            if let Some(r) = ret.as_ref().as_ref() {
                collect_tp_names_infer(r, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests_w97a {
    use super::*;

    #[test]
    fn test_w97a_infer_null_coalesce_payload() {
        // w97a（NFB4）：`Option<T> ?? default` 的结果类型是 Option 载荷 T，
        // 使以 ?? 结果为接收者的方法派发能识别真实静态类型（此前兜底 Int32，
        // 令 `(m.get(k) ?? "").toRuneArray()` 等字符串方法无法分派）。
        let mut ctx = TypeInferenceContext::new();
        ctx.add_local("o".into(), Type::Option(Box::new(Type::String)));
        let expr = Expr::NullCoalesce {
            option: Box::new(Expr::Var("o".into())),
            default: Box::new(Expr::String("x".into())),
        };
        assert_eq!(ctx.infer_expr(&expr).unwrap(), Type::String);
    }

    #[test]
    fn test_w97a_infer_null_coalesce_nested_option() {
        // 嵌套 Option：`Option<Option<Int64>> ?? _` 结果为 Option<Int64>。
        let mut ctx = TypeInferenceContext::new();
        ctx.add_local(
            "o".into(),
            Type::Option(Box::new(Type::Option(Box::new(Type::Int64)))),
        );
        let expr = Expr::NullCoalesce {
            option: Box::new(Expr::Var("o".into())),
            default: Box::new(Expr::Integer(0)),
        };
        assert_eq!(
            ctx.infer_expr(&expr).unwrap(),
            Type::Option(Box::new(Type::Int64))
        );
    }

    /// w109b：`case x: T` 类型模式的绑定类型应取模式自身的 T，而非匹配主体
    /// 静态类型（`match (anyv)` 时为 Any），否则 λ/局部函数捕获按 Any(i32) 处理
    /// Float16/Float32 绑定，读到 f32 槽的位型垃圾。
    #[test]
    fn test_w109b_typetest_binding_uses_declared_type() {
        let mut ctx = TypeInferenceContext::new();
        let pat = crate::ast::Pattern::TypeTest {
            binding: "x".into(),
            ty: Type::Float32,
        };
        ctx.collect_match_bindings(&pat, Some(&Type::Struct("Any".into(), vec![])));
        assert_eq!(ctx.get_local("x"), Some(&Type::Float32));

        // 匿名类型模式 `_: T` 不登记绑定。
        let mut ctx2 = TypeInferenceContext::new();
        let anon = crate::ast::Pattern::TypeTest {
            binding: "_".into(),
            ty: Type::Float16,
        };
        ctx2.collect_match_bindings(&anon, Some(&Type::Struct("Any".into(), vec![])));
        assert_eq!(ctx2.get_local("_"), None);
    }

    // w117b：`let r = <if/match/try 表达式>` 初始化式内嵌块里的局部声明必须入
    // 作用域（否则局部函数/λ 捕获这些名字时查不到类型，捕获被静默丢弃）。
    #[test]
    fn test_w117b_collect_locals_from_let_initializer_block() {
        let mut ctx = TypeInferenceContext::new();
        let body = vec![Stmt::Let {
            pattern: Pattern::Binding("r".to_string()),
            ty: None,
            value: Expr::If {
                cond: Box::new(Expr::Bool(true)),
                then_branch: Box::new(Expr::Block(
                    vec![Stmt::Var {
                        pattern: Pattern::Binding("base".to_string()),
                        ty: Some(Type::Int64),
                        value: Expr::Integer(10),
                    }],
                    None,
                )),
                else_branch: None,
            },
        }];
        let f = Function {
            is_unsafe: false,
            is_mut: false,
            is_c_func: false,
            is_const: false,
            visibility: crate::ast::Visibility::Public,
            name: "main".to_string(),
            type_params: vec![],
            constraints: vec![],
            params: vec![],
            return_type: None,
            throws: None,
            body,
            extern_import: None,
        };
        ctx.collect_locals_from_function(&f);
        assert_eq!(ctx.get_local("base"), Some(&Type::Int64));
    }
}

#[cfg(test)]
mod tests_w204a {
    use super::*;

    fn ctx_with_types() -> TypeInferenceContext {
        let mut ctx = TypeInferenceContext::new();
        ctx.class_fields.insert("Sub".into(), HashMap::new());
        ctx.class_fields.insert("Base".into(), HashMap::new());
        ctx.enum_variants
            .insert("Kind".into(), ["A".to_string()].into_iter().collect());
        ctx
    }

    /// w204a：`as` 对静态已知父类/接口/枚举目标恒产 Option<T>。此前仅 Any
    /// 源会得到 Option，类→子类的 cast 被保守推断为 Int32，使
    /// `(x as Sub).getOrThrow()` 及其后续链式 receiver 退化到数值路径。
    #[test]
    fn test_w204a_cast_to_user_type_is_option() {
        let ctx = ctx_with_types();
        let cast_sub = Expr::Cast {
            expr: Box::new(Expr::Var("base".into())),
            target_ty: Type::Struct("Sub".into(), vec![]),
        };
        assert_eq!(
            ctx.infer_expr(&cast_sub).unwrap(),
            Type::Option(Box::new(Type::Struct("Sub".into(), vec![])))
        );

        // 枚举目标同样按 Option<E> 定型。
        let cast_enum = Expr::Cast {
            expr: Box::new(Expr::Var("base".into())),
            target_ty: Type::Struct("Kind".into(), vec![]),
        };
        assert_eq!(
            ctx.infer_expr(&cast_enum).unwrap(),
            Type::Option(Box::new(Type::Struct("Kind".into(), vec![])))
        );
    }

    /// w204a：cast → getOrThrow 的链式 receiver 类型为 cast 目标（而非标量），
    /// 使外层方法派发按用户类解析。
    #[test]
    fn test_w204a_cast_getorthrow_chain_receiver() {
        let ctx = ctx_with_types();
        let chain = Expr::MethodCall {
            object: Box::new(Expr::Cast {
                expr: Box::new(Expr::Var("base".into())),
                target_ty: Type::Struct("Sub".into(), vec![]),
            }),
            method: "getOrThrow".into(),
            args: vec![],
            named_args: vec![],
            type_args: None,
            optional: false,
        };
        assert_eq!(
            ctx.infer_expr(&chain).unwrap(),
            Type::Struct("Sub".into(), vec![])
        );
    }

    /// 保守行为不回归：Any 源 → 内建标量目标仍为 Option<T>；非用户类型目标
    /// 且源非 Any 时保持 Int32。
    #[test]
    fn test_w204a_cast_builtin_and_unknown_targets() {
        let mut ctx = ctx_with_types();
        ctx.class_fields
            .insert("Any".into(), HashMap::new());
        let any_src = Expr::Cast {
            expr: Box::new(Expr::Var("a".into())),
            target_ty: Type::Int64,
        };
        ctx.add_local("a".into(), Type::Struct("Any".into(), vec![]));
        assert_eq!(
            ctx.infer_expr(&any_src).unwrap(),
            Type::Option(Box::new(Type::Int64))
        );
        // 未知目标（既非内建也非已知用户类型）维持保守 Int32。
        let unknown = Expr::Cast {
            expr: Box::new(Expr::Var("a".into())),
            target_ty: Type::Struct("Nope".into(), vec![]),
        };
        assert_eq!(ctx.infer_expr(&unknown).unwrap(), Type::Int32);
    }
}
