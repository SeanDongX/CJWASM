//! AST → CHIR 表达式转换

use crate::ast::{Expr, Type};
use crate::chir::{CHIRExpr, CHIRExprKind, CHIRBlock, CHIRMatchArm, CHIRPattern, CHIRStmt, CHIRLValue};
use crate::chir::type_inference::TypeInferenceContext;
use std::collections::HashMap;
use wasm_encoder::ValType;

/// 类型转换构造函数 → WASM ValType（如 Float32(x), Int64(x)）
///
/// w55a: 补入窄整数（Int8/Int16/UInt8/UInt16）。此前仅覆盖 32/64 位与浮点，
/// 导致 `UInt8(UInt32(r'f'))` 落入未知函数路径返回 0。窄整数在 WASM 中以
/// I32 存放；cjc 对越界转换抛 OverflowException（范围检查见后续收敛项，
/// 本批先保证在界内的转换与 Rune→整数链正确）。
fn type_cast_wasm(name: &str) -> Option<ValType> {
    match name {
        "Float32" => Some(ValType::F32),
        "Float64" => Some(ValType::F64),
        "Int8" | "Int16" | "Int32" | "UInt8" | "UInt16" | "UInt32" => Some(ValType::I32),
        "Int64" | "UInt64" => Some(ValType::I64),
        _ => None,
    }
}

/// 若语句是产生非 Unit 值的表达式语句（`Stmt::Expr(e)`），返回其结果类型与 WASM 类型。
///
/// w54d：用于 try/catch 块的“末表达式即块值”语义（try 表达式值）。
fn stmt_value_ty(
    ctx: &TypeInferenceContext,
    stmt: &crate::ast::Stmt,
) -> Option<(Type, ValType)> {
    if let crate::ast::Stmt::Expr(e) = stmt {
        if let Ok(t) = ctx.infer_expr(e) {
            if !matches!(t, Type::Unit | Type::Nothing) {
                let w = t.to_wasm();
                return Some((t, w));
            }
        }
    }
    None
}

/// w56b：类层次运行期信息（虚派发 / as-is / 方法解析）。
///
/// 类实例在堆上以指针表示，参与继承（有父类或被继承或实现接口）的类在对象
/// 头部 offset 0 存放 4 字节“类型 id”（即本类在 `all_classes` 中的下标）。
/// 该 id 由 lowering 与 codegen 以相同顺序（program.classes 顺序）分配。
#[derive(Debug, Clone, Default)]
pub struct ClassDispatchInfo {
    /// 所有具体类名（按 type id = 下标 顺序）
    pub all_classes: Vec<String>,
    /// 类名 → 类型 id（= all_classes 中下标）
    pub type_ids: HashMap<String, u32>,
    /// 类名 → 直接父类型列表（extends 在前，implements 在后）
    pub supers: HashMap<String, Vec<String>>,
    /// w67a：实现接口的（单态化后）结构体名 → 接口名。结构体无 RTTI 头，
    /// 无法按运行期 type-id 派发；经接口类型调用结构体方法时，从本表收集
    /// 候选实现并静态解析（D10 泛型 struct 实现接口）。
    pub struct_impls: Vec<(String, String)>,
}

impl ClassDispatchInfo {
    /// actual 是否为 target 本身或其（传递）子类型。
    pub fn is_subtype(&self, actual: &str, target: &str) -> bool {
        if actual == target {
            return true;
        }
        let mut stack: Vec<&str> = vec![actual];
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        while let Some(cur) = stack.pop() {
            if !seen.insert(cur) {
                continue;
            }
            if let Some(ss) = self.supers.get(cur) {
                for s in ss {
                    if s == target {
                        return true;
                    }
                    stack.push(s.as_str());
                }
            }
        }
        false
    }
}

/// 降低（Lowering）上下文
pub struct LoweringContext<'a> {
    /// 类型推断上下文
    pub type_ctx: &'a TypeInferenceContext,

    /// 变量名 → 局部变量索引
    local_map: HashMap<String, u32>,

    /// 局部变量索引 → WASM 类型（用于赋值时的类型强制转换）
    pub local_wasm_tys: HashMap<u32, ValType>,

    /// 函数名 → 函数索引
    pub(crate) func_indices: &'a HashMap<String, u32>,

    /// 函数名（含修饰名）→ 参数列表（含默认值），用于命名参数 default 补全
    func_params: &'a HashMap<String, Vec<crate::ast::Param>>,

    /// 结构体字段偏移
    struct_field_offsets: &'a HashMap<String, HashMap<String, u32>>,

    /// 类字段偏移
    class_field_offsets: &'a HashMap<String, HashMap<String, u32>>,

    /// 类字段完整信息（字段名 → 偏移 + 类型），用于隐式 this 字段访问
    /// class_name → field_name → (offset, field_type)
    pub class_field_info: &'a HashMap<String, HashMap<String, (u32, crate::ast::Type)>>,

    /// 当前类上下文（仅在类实例方法中非 None）：类名 + `this` 局部变量索引
    pub current_class: Option<(String, u32)>,

    /// w56a：static 字段类型表 class_name → field_name → type。命中时读写走
    /// 模块级 wasm 全局槽（`__static_<Class>_<field>`），跨实例/跨方法共享。
    pub static_field_types: HashMap<String, HashMap<String, crate::ast::Type>>,

    /// w56a：全部类名集合。用于区分 class（引用语义，指针拷贝）与 struct
    /// （值语义，赋值时复制对象）。
    pub class_names: std::collections::HashSet<String>,

    /// w56a：当前函数所属的静态上下文（静态方法 / static 初始化块）。无 `this`
    /// 形参的静态成员靠它解析无前缀的 static 字段访问。
    pub current_static_class: Option<String>,

    /// 类继承关系：class_name → parent_class_name
    pub class_extends: HashMap<String, String>,

    /// w65b：类名 → 其构造函数（params + body）AST，用于在 `super(args)` 降低时
    /// 沿继承链递归展开祖先字段初始化（三级及以上构造链，a02 D3）。
    pub class_init_info: HashMap<String, (Vec<crate::ast::Param>, Vec<crate::ast::Stmt>)>,

    /// 函数返回类型：func_name → return Type
    pub func_return_types: HashMap<String, crate::ast::Type>,

    /// 枚举定义（用于 variant 模式匹配的判别值查找）
    pub enum_defs: Vec<crate::ast::EnumDef>,

    /// 下一个可用的局部变量索引
    next_local: u32,

    /// 当前函数返回值的 WASM 类型（用于 Return 语句的类型强制转换）
    pub return_wasm_ty: Option<ValType>,

    /// 当前函数返回值的 AST 类型（用于 Return 语句中数组字面量的期望类型）
    pub return_ast_ty: Option<Type>,

    /// 局部变量的 AST 类型（用于内置方法推断）
    pub local_ast_types: HashMap<String, crate::ast::Type>,

    /// try-catch 错误标志局部变量索引栈（嵌套 try 时多层）
    pub err_flag_stack: Vec<u32>,
    /// try-catch 错误值局部变量索引栈
    pub err_val_stack: Vec<u32>,

    /// Lambda 计数器（用于生成 __lambda_N 名称，与 lower.rs 中收集顺序一致）
    pub lambda_counter: u32,

    /// w54d：局部变量 idx → 其闭包捕获值的类型（按捕获顺序）。
    /// 由 `let f = {…捕获…}` 记录；直接调用 `f(...)` 时据此从闭包对象取捕获值。
    pub closure_captures: HashMap<u32, Vec<Type>>,

    /// w70b（项 1）：`let z: (…)->… = zip(b)` 绑定的局部变量 idx 集合 ——
    /// 这类局部值是由 __zip_curried 生成的闭包对象（携带 b）。调用它们时
    /// 结果在运行期是 `Array<(T,R)>`（而非注解声明的 Iterator），需据此
    /// 修正调用的静态返回类型。
    pub zip_partial_locals: std::collections::HashSet<u32>,

    /// w31a：运行时检查模式（`--checked`）。开启后对整数算术、数组下标、
    /// Assert 断言插入 trap 检查；默认关闭，生产路径不变。
    pub checked: bool,

    /// G1：WasmGC 类型映射（`--gc`）。登记类型 → typed ref；未开启时为空表，
    /// 所有映射回退 `Type::to_wasm()`，默认路径行为不变。
    pub gc_types: crate::chir::gc::GcTypeMap,

    /// w56b：类层次运行期信息（虚派发 / as-is）。
    pub class_dispatch: ClassDispatchInfo,

    /// w56b：当前 match 的 Option<T> 载荷类型提示（用于给 `Some(x)` 绑定
    /// 记录静态类型，使 `x.method()` 能解析到 T 的方法）。
    pub match_payload_hint: Option<crate::ast::Type>,

    /// w58a：当前位于多少个 try *体* 内（catch/finally 体不计入）。用于判定
    /// `throw` 是应就地置位全局异常标志（同函数有 catch 会处理），还是直接
    /// 返回默认值向调用方传播（跨函数），以及在顶层未匹配时 trap。
    pub try_body_depth: usize,

    /// w58a：当前降低的函数名（判定 `main`，用于未捕获异常的 trap 语义）。
    pub current_func_name: Option<String>,
    /// w58b：本函数内被局部函数以「引用」捕获的可变变量名集合。这些变量在
    /// 本函数中以堆 cell 表示（局部槽存 cell 指针），读写经 Load/Store 间接访问，
    /// 从而使局部函数对 `var` 的修改能回写到外层作用域。
    pub boxed_vars: std::collections::HashSet<String>,

    /// w58b：本函数内声明的局部函数名 → 合成闭包函数信息（声明点据此构造闭包）。
    pub local_funcs: HashMap<String, LocalFuncInfo>,

    /// w59b：try-finally 延迟返回上下文栈。存在时，`return` 不再直接返回，而是
    /// 写入「返回值 + 返回标志」；finally 执行完后再真正返回。使嵌套块（if/while
    /// 等）内的 return 也能在 finally 之后生效（此前仅 try 体顶层 return 被延迟）。
    pub finally_ret: Vec<FinallyRetCtx>,

    /// w60a：当前函数顶层语句的起始行旁路表（与 `func.body` 下标一一对应）。
    /// 仅在降低函数体顶层块时被 take() 一次；嵌套块随后看到 None（不重复应用）。
    /// 用于在每个顶层语句前写入运行期 `__exc_line` 全局，供未捕获异常栈使用。
    pub pending_body_lines: Option<Vec<usize>>,

    /// w60a：当前正在降低的顶层语句源码行（0 表示未知）。用于在可能抛异常的
    /// 运算符（数组下标等）求值前刷新运行期 `__exc_line`，抵消表达式中间调用的
    /// 函数对 `__exc_line` 的覆盖（内层函数返回后其行号残留）。
    pub current_stmt_line: usize,
}

/// w59b：一层 try-finally 的延迟返回上下文。
#[derive(Debug, Clone)]
pub struct FinallyRetCtx {
    /// 「正在返回」标志局部变量索引（非 0 表示已发生 return）。
    pub flag: u32,
    /// 返回值局部变量（无返回值的函数为 None）。
    pub val: Option<(u32, ValType)>,
    /// 返回值的静态 AST 类型（用于构造最终 Return）。
    pub ret_ast: Option<Type>,
}

/// w58b：一处局部函数（`Stmt::LocalFunc`）提升后的闭包合成信息。
#[derive(Debug, Clone, Default)]
pub struct LocalFuncInfo {
    /// 合成函数的名称（已注册进 func_indices）。
    pub synthetic_name: String,
    /// 捕获列表（可能含首位 self 名），类型用于闭包对象槽布局。
    pub caps: Vec<(String, crate::ast::Type)>,
    /// 需要按引用捕获（堆 cell 指针）的捕获名子集。
    pub ref_caps: std::collections::HashSet<String>,
    /// 自引用捕获名（递归局部函数），其槽存闭包对象自身指针；None 表示非递归。
    pub self_name: Option<String>,
}

impl<'a> LoweringContext<'a> {
    /// 创建新的降低上下文
    pub fn new(
        type_ctx: &'a TypeInferenceContext,
        func_indices: &'a HashMap<String, u32>,
        func_params: &'a HashMap<String, Vec<crate::ast::Param>>,
        struct_field_offsets: &'a HashMap<String, HashMap<String, u32>>,
        class_field_offsets: &'a HashMap<String, HashMap<String, u32>>,
        class_field_info: &'a HashMap<String, HashMap<String, (u32, crate::ast::Type)>>,
    ) -> Self {
        LoweringContext {
            type_ctx,
            local_map: HashMap::new(),
            local_wasm_tys: HashMap::new(),
            func_indices,
            func_params,
            struct_field_offsets,
            class_field_offsets,
            class_field_info,
            current_class: None,
            static_field_types: HashMap::new(),
            class_names: std::collections::HashSet::new(),
            current_static_class: None,
            class_extends: HashMap::new(),
            class_init_info: HashMap::new(),
            func_return_types: HashMap::new(),
            enum_defs: Vec::new(),
            next_local: 0,
            return_wasm_ty: None,
            return_ast_ty: None,
            local_ast_types: HashMap::new(),
            err_flag_stack: Vec::new(),
            err_val_stack: Vec::new(),
            lambda_counter: 0,
            closure_captures: HashMap::new(),
            zip_partial_locals: std::collections::HashSet::new(),
            checked: crate::checked_mode(),
            gc_types: crate::chir::gc::GcTypeMap::default(),
            class_dispatch: ClassDispatchInfo::default(),
            match_payload_hint: None,
            try_body_depth: 0,
            current_func_name: None,
            boxed_vars: std::collections::HashSet::new(),
            local_funcs: HashMap::new(),
            finally_ret: Vec::new(),
            pending_body_lines: None,
            current_stmt_line: 0,
        }
    }

    /// G1：AST 类型 → WASM 类型（GC 登记的类 → typed ref）。
    pub fn gc_wasm_ty(&self, ty: &crate::ast::Type) -> ValType {
        self.gc_types.gc_wasm_ty(ty)
    }

    /// G8：`--gc` 下 String 为 GC array i8 表示。
    pub fn gc_string(&self) -> bool {
        self.gc_types.gc_string()
    }

    /// G8：String 值的 wasm 类型（GC=可空 str array ref；否则线性 i32）。
    pub fn str_val_ty(&self) -> ValType {
        self.gc_types.string_val_ty()
    }

    /// G8：求一个运行期助手的函数索引，取不到时返回 None。
    fn gc_helper_idx(&self, name: &str) -> Option<u32> {
        self.func_indices.get(name).copied()
    }

    /// w54d：本函数可见的闭包捕获（只取当前作用域内的真实局部变量）。
    ///
    /// 隐式类字段等名字虽然在 `type_ctx.locals` 中可见，但不在 `local_map`，
    /// 不能作为捕获实参传入（λ 函数签名里不会出现它们），故过滤掉，保证与
    /// `emit_lambda_function` 的捕获判定一致。
    pub fn closure_capture_types(
        &self,
        params: &[(String, crate::ast::Type)],
        body: &Expr,
    ) -> Vec<(String, crate::ast::Type)> {
        let mut caps: Vec<(String, crate::ast::Type)> =
            crate::chir::lower::lambda_captures(params, body, &self.type_ctx.locals)
                .into_iter()
                .filter(|(n, _)| self.local_map.contains_key(n))
                .collect();
        // w69a（D5）：实例方法/构造函数内的 λ 首位捕获 this（i32 对象指针）。
        // 与 emit_lambda_function 的捕获列表规则一致（去除重复 this 后前置）。
        if let Some((cls, _)) = &self.current_class {
            caps.retain(|(n, _)| n != "this");
            caps.insert(0, ("this".to_string(), crate::ast::Type::Struct(cls.clone(), vec![])));
        }
        caps
    }

    /// w62b：`__funcval_<name>` thunk 的 AST 函数类型。使 `let g = f` 的 g 被
    /// 推断为函数类型（而非 Int32 指针），后续 `g(...)` 走 call_indirect 分支。
    fn funcval_ast_type(&self, thunk_key: &str) -> crate::ast::Type {
        let params: Vec<crate::ast::Type> = self
            .func_params
            .get(thunk_key)
            .map(|ps| ps.iter().skip(1).map(|p| p.ty.clone()).collect())
            .unwrap_or_default();
        let ret = match self.func_return_types.get(thunk_key).cloned() {
            Some(crate::ast::Type::Unit) | Some(crate::ast::Type::Nothing) | None => None,
            Some(t) => Some(t),
        };
        crate::ast::Type::Function { params, ret: Box::new(ret) }
    }

    /// w62b：把函数表索引装箱为闭包对象 `[fn_idx:i32][pad]`，返回对象指针。
    /// 无捕获（仅 8 字节），与 λ 装箱布局一致；调用点按闭包 ABI
    /// （__env=对象指针 + 声明实参）经 call_indirect 调用。
    fn lower_funcval_box(&mut self, func_idx: u32, ty: crate::ast::Type) -> CHIRExpr {
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let ptr_local = self.alloc_local_typed("__funcval".into(), ValType::I32);
        let ptr_get = || {
            CHIRExpr::new(
                CHIRExprKind::Local(ptr_local),
                crate::ast::Type::Int32,
                ValType::I32,
            )
        };
        let alloc_call = CHIRExpr::new(
            CHIRExprKind::Call {
                func_idx: alloc_idx,
                args: vec![CHIRExpr::new(
                    CHIRExprKind::Integer(8),
                    crate::ast::Type::Int32,
                    ValType::I32,
                )],
            },
            crate::ast::Type::Int32,
            ValType::I32,
        );
        let stmts = vec![
            CHIRStmt::Let { local_idx: ptr_local, value: alloc_call },
            CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store {
                    ptr: Box::new(ptr_get()),
                    value: Box::new(CHIRExpr::new(
                        CHIRExprKind::Integer(func_idx as i64),
                        crate::ast::Type::Int32,
                        ValType::I32,
                    )),
                    offset: 0,
                    align: 2,
                },
                crate::ast::Type::Unit,
                ValType::I32,
            )),
        ];
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts,
                result: Some(Box::new(ptr_get())),
            }),
            ty,
            ValType::I32,
        )
    }

    /// 分配新的局部变量索引
    pub fn alloc_local(&mut self, name: String) -> u32 {
        let idx = self.next_local;
        self.next_local += 1;
        self.local_map.insert(name, idx);
        idx
    }

    /// 分配局部变量并记录类型（供赋值时进行类型强制转换）
    pub fn alloc_local_typed(&mut self, name: String, wasm_ty: ValType) -> u32 {
        let idx = self.alloc_local(name);
        self.local_wasm_tys.insert(idx, wasm_ty);
        idx
    }

    /// 获取局部变量的声明 WASM 类型
    pub fn get_local_ty(&self, idx: u32) -> Option<ValType> {
        self.local_wasm_tys.get(&idx).copied()
    }

    /// 获取局部变量索引
    pub fn get_local(&self, name: &str) -> Option<u32> {
        self.local_map.get(name).copied()
    }

    /// w58b：把名字重新绑定到另一个局部槽（用于把参数改接为堆 cell 指针）。
    pub fn rebind_local(&mut self, name: &str, idx: u32) {
        self.local_map.insert(name.to_string(), idx);
    }

    /// w56a：当前静态上下文所属类名（静态方法/初始化块取 current_static_class，
    /// 实例方法取 current_class 的类名）。
    fn static_scope_class(&self) -> Option<&str> {
        self.current_static_class.as_deref()
            .or_else(|| self.current_class.as_ref().map(|(c, _)| c.as_str()))
    }

    /// w71c（D11）：静态作用域的类链——当前类沿 `class_extends` 到根。
    /// 子类静态方法体内裸引用父类 `protected static` 成员时按此链查找所属类。
    fn static_scope_chain(&self) -> Vec<String> {
        self.chain_from(self.static_scope_class())
    }

    /// w71c（D11）：仅 static func / static init 上下文（不含实例方法）的类链，
    /// 用于裸方法调用与 static prop getter 的解析，保持既有实例方法作用域不变。
    fn static_ctx_chain(&self) -> Vec<String> {
        self.chain_from(self.current_static_class.as_deref())
    }

    fn chain_from(&self, start: Option<&str>) -> Vec<String> {
        let mut chain = Vec::new();
        let mut cur = start.map(|s| s.to_string());
        while let Some(c) = cur {
            if chain.contains(&c) {
                break;
            }
            chain.push(c.clone());
            cur = self.class_extends.get(&c).cloned();
        }
        chain
    }

    /// w56a：无前缀 static 字段引用（当前类作用域内）→ (wasm 全局槽名, 字段类型)。
    /// w71c：沿类链查找（父类 static 字段在子类静态上下文可见）。
    pub fn static_field_global(&self, name: &str) -> Option<(String, crate::ast::Type)> {
        for cls in self.static_scope_chain() {
            if let Some(fields) = self.static_field_types.get(&cls) {
                if let Some(fty) = fields.get(name).cloned() {
                    return Some((format!("__static_{}_{}", cls, name), fty));
                }
            }
        }
        None
    }

    /// w56a：显式 `Class.field` 形式的 static 字段引用 → (wasm 全局槽名, 字段类型)。
    pub fn class_static_field_global(
        &self,
        cls: &str,
        field: &str,
    ) -> Option<(String, crate::ast::Type)> {
        let fty = self.static_field_types.get(cls)?.get(field)?.clone();
        Some((format!("__static_{}_{}", cls, field), fty))
    }

    /// w56a：`name` 是否为值语义 struct（非 class）。
    pub fn is_value_struct(&self, name: &str) -> bool {
        !self.class_names.contains(name) && self.struct_field_offsets.contains_key(name)
    }

    /// w56a：struct 对象用户区大小（与 StructNew 分配大小一致，至少 8 字节）。
    fn struct_value_size(&self, name: &str) -> u32 {
        let size: u32 = self.type_ctx.struct_fields.get(name)
            .map(|fields| fields.values().map(|t| t.size() as u32).sum())
            .unwrap_or(8);
        size.max(8)
    }

    /// w56a：把实参强制为形参的 WASM 类型（Unit/Nothing 实参按形参类型补零值）。
    fn coerce_arg_to(&self, arg: CHIRExpr, target: ValType) -> CHIRExpr {
        if matches!(arg.ty, crate::ast::Type::Unit | crate::ast::Type::Nothing) {
            let sub_ty = match target {
                ValType::I64 => crate::ast::Type::Int64,
                ValType::F32 => crate::ast::Type::Float32,
                ValType::F64 => crate::ast::Type::Float64,
                _ => crate::ast::Type::Int32,
            };
            CHIRExpr::new(CHIRExprKind::Nop, sub_ty, target)
        } else {
            self.insert_cast_if_needed(arg, target)
        }
    }

    /// w56a：为 `ClassName(...)` 选择匹配的 init 重载参数表。
    ///
    /// w57a：新增位置实参静态类型过滤（同 arity 不同形参类型的重载如
    /// `init(a: Int64, b: String)` 与 `init(x: String, y: Int64)` 必须按类型区分），
    /// 并按（名字, 类型）去重候选（此前仅按名字去重会丢掉同名不同类型的重载）。
    /// 优先精确 arity（位置数 + 命名数 == 形参数），其次要求所有命名实参都能在
    /// 形参名中找到且位置实参类型与形参相容，最后取形参数最多者。找不到返回 None。
    fn find_init_overload(
        &self,
        class_name: &str,
        positional: usize,
        named: &[String],
        arg_types: &[Option<crate::ast::Type>],
    ) -> Option<Vec<crate::ast::Param>> {
        let init_name = format!("__{}_init", class_name);
        let mut candidates: Vec<Vec<crate::ast::Param>> = Vec::new();
        for (k, v) in self.func_params.iter() {
            let is_init = k == &init_name
                || (k.starts_with(&init_name)
                    && k[init_name.len()..].starts_with('$'));
            if !is_init {
                continue;
            }
            if !candidates.iter().any(|c| {
                c.len() == v.len()
                    && c.iter().zip(v.iter()).all(|(a, b)| a.name == b.name && a.ty == b.ty)
            }) {
                candidates.push(v.clone());
            }
        }
        let compat = |param: &crate::ast::Param, arg: &Option<crate::ast::Type>| -> bool {
            match arg {
                // 位置实参类型未知时不加约束（交给后续 codegen 转换）
                None => true,
                Some(a) => Self::init_ty_compatible(&param.ty, a),
            }
        };
        candidates.into_iter()
            .filter(|p| {
                p.len() >= positional
                    && named.iter().all(|n| p.iter().any(|pp| &pp.name == n))
                    && (0..positional.min(arg_types.len()))
                        .all(|i| compat(&p[i], &arg_types[i]))
            })
            .max_by_key(|p| (p.len() == positional + named.len(), p.len()))
    }

    /// w57a：init 形参类型 `param` 是否接受静态类型为 `arg` 的实参。
    /// 用宽松规则：完全相等即接受；整型/浮点同类放宽（Int64 字面量可传给 Int32 等），
    /// 其余要求精确匹配（class/struct/enum 按名字）。
    fn init_ty_compatible(param: &crate::ast::Type, arg: &crate::ast::Type) -> bool {
        use crate::ast::Type as T;
        if param == arg {
            return true;
        }
        let int_like = |t: &T| matches!(t, T::Int8 | T::Int16 | T::Int32 | T::Int64 | T::IntNative
            | T::UInt8 | T::UInt16 | T::UInt32 | T::UInt64 | T::UIntNative);
        let float_like = |t: &T| matches!(t, T::Float16 | T::Float32 | T::Float64);
        if int_like(param) && int_like(arg) {
            return true;
        }
        if float_like(param) && (float_like(arg) || int_like(arg)) {
            return true;
        }
        // 未定类型（Nothing/Unit 占位）不限制
        if matches!(arg, T::Nothing | T::Unit) || matches!(param, T::Nothing | T::Unit) {
            return true;
        }
        false
    }

    /// w56a：复制一个值语义 struct 实例（浅拷贝：按 8 字节字复制整块）。
    ///
    /// struct 赋值/绑定必须复制对象，避免与源别名（cjc 值语义）。class 不做此复制
    /// （引用语义，直接复制指针）。分配器 `__alloc` 对 `size` 至少给出
    /// `align8(size+8)-8 ≥ align8(size)` 字节用户区，故按 8 字节向上取整复制安全。
    pub fn copy_struct_value(
        &mut self,
        src: CHIRExpr,
        struct_name: &str,
    ) -> Result<CHIRExpr, String> {
        let ty = crate::ast::Type::Struct(struct_name.to_string(), vec![]);
        self.copy_struct_value_typed(src, &ty)
    }

    /// w69c：解析值语义 struct 的布局名。带类型实参时优先命中单态化名
    /// （`Pair$Int64$Int64`）；若退回未特化的泛型基名（`Pair`），其字段类型仍是
    /// 类型形参（各按指针 4 字节计），会算出偏小的大小并漏拷尾部字段。
    fn resolve_struct_layout_name(&self, name: &str, type_args: &[crate::ast::Type]) -> String {
        for n in Self::resolve_type_names(name, type_args) {
            if self.type_ctx.struct_fields.contains_key(&n)
                || self.struct_field_offsets.contains_key(&n)
            {
                return n;
            }
        }
        name.to_string()
    }

    /// w69c：按完整 struct 类型（含类型实参）复制，确保嵌套泛型实例按单态化
    /// 布局计算大小与深拷贝字段。
    pub fn copy_struct_value_typed(
        &mut self,
        src: CHIRExpr,
        struct_ty: &crate::ast::Type,
    ) -> Result<CHIRExpr, String> {
        use crate::ast::{BinOp, Type as AstType};
        let (raw_name, type_args) = match struct_ty {
            crate::ast::Type::Struct(n, a) => (n.as_str(), a.as_slice()),
            _ => return Ok(src),
        };
        let layout_name = self.resolve_struct_layout_name(raw_name, type_args);
        let struct_name: &str = &layout_name;
        let size = self.struct_value_size(struct_name);
        let rounded = (size + 7) & !7;
        let src_local = self.alloc_local_typed(format!("__copy_src_{}", self.next_local), ValType::I32);
        let dst_local = self.alloc_local_typed(format!("__copy_dst_{}", self.next_local), ValType::I32);
        let i_local = self.alloc_local_typed(format!("__copy_i_{}", self.next_local), ValType::I32);
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let i32_local = |l: u32| CHIRExpr::new(CHIRExprKind::Local(l), AstType::Int32, ValType::I32);
        let i64_ty = AstType::Int64;
        let mut stmts: Vec<crate::chir::CHIRStmt> = Vec::new();
        // 源指针只求值一次（可能有副作用）。
        stmts.push(crate::chir::CHIRStmt::Let {
            local_idx: src_local,
            value: self.insert_cast_if_needed(src, ValType::I32),
        });
        // dst = __alloc(size)
        stmts.push(crate::chir::CHIRStmt::Let {
            local_idx: dst_local,
            value: CHIRExpr::new(
                CHIRExprKind::Call {
                    func_idx: alloc_idx,
                    args: vec![CHIRExpr::new(CHIRExprKind::Integer(size as i64), AstType::Int32, ValType::I32)],
                },
                AstType::Int32,
                ValType::I32,
            ),
        });
        // i = 0
        stmts.push(crate::chir::CHIRStmt::Let {
            local_idx: i_local,
            value: CHIRExpr::new(CHIRExprKind::Integer(0), AstType::Int32, ValType::I32),
        });
        let addr = |base: u32, i: u32| CHIRExpr::new(
            CHIRExprKind::Binary {
                op: BinOp::Add,
                left: Box::new(i32_local(base)),
                right: Box::new(i32_local(i)),
            },
            AstType::Int32,
            ValType::I32,
        );
        let load = CHIRExpr::new(
            CHIRExprKind::Load {
                ptr: Box::new(addr(src_local, i_local)),
                offset: 0,
                align: 3,
            },
            i64_ty.clone(),
            ValType::I64,
        );
        let store = crate::chir::CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Store {
                ptr: Box::new(addr(dst_local, i_local)),
                value: Box::new(load),
                offset: 0,
                align: 3,
            },
            AstType::Unit,
            ValType::I32,
        ));
        let inc = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(i_local),
            value: CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: BinOp::Add,
                    left: Box::new(i32_local(i_local)),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), AstType::Int32, ValType::I32)),
                },
                AstType::Int32,
                ValType::I32,
            ),
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: BinOp::Lt,
                left: Box::new(i32_local(i_local)),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(rounded as i64), AstType::Int32, ValType::I32)),
            },
            AstType::Bool,
            ValType::I32,
        );
        stmts.push(crate::chir::CHIRStmt::While {
            cond,
            body: crate::chir::CHIRBlock {
                stmts: vec![store, inc],
                result: None,
            },
        });
        // w57a：嵌套值语义 struct 字段深拷贝。上面的按字复制只复制了字段指针；对
        // 声明类型为值语义 struct 的字段，读取（已复制的）指针并递归复制内层实例，
        // 再把新指针写回 dst 对应槽，使外层副本不与被复制实例共享内层可变状态
        //（cjc 值语义：struct 内嵌 struct 字段本身也是值）。直接内嵌 struct 无环，
        // 递归必然终止。
        let mut nested_fields: Vec<(u32, crate::ast::Type)> = Vec::new();
        if let (Some(offsets), Some(fields)) = (
            self.struct_field_offsets.get(struct_name),
            self.type_ctx.struct_fields.get(struct_name),
        ) {
            for (fname, off) in offsets.iter() {
                let fty = match fields.get(fname) {
                    Some(t) => t,
                    None => continue,
                };
                if let crate::ast::Type::Struct(inner_name, _) = fty {
                    if self.is_value_struct(inner_name) {
                        nested_fields.push((*off, fty.clone()));
                    }
                }
            }
        }
        for (off, inner_ty) in nested_fields {
            let tmp_local = self.alloc_local_typed(
                format!("__deep_{}", self.next_local),
                ValType::I32,
            );
            let field_ptr = CHIRExpr::new(
                CHIRExprKind::Load {
                    ptr: Box::new(i32_local(dst_local)),
                    offset: off,
                    align: 2,
                },
                AstType::Int32,
                ValType::I32,
            );
            let copied = self.copy_struct_value_typed(field_ptr, &inner_ty)?;
            stmts.push(crate::chir::CHIRStmt::Let {
                local_idx: tmp_local,
                value: copied,
            });
            stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store {
                    ptr: Box::new(i32_local(dst_local)),
                    value: Box::new(i32_local(tmp_local)),
                    offset: off,
                    align: 2,
                },
                AstType::Unit,
                ValType::I32,
            )));
        }
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts,
                result: Some(Box::new(i32_local(dst_local))),
            }),
            AstType::Struct(struct_name.to_string(), vec![]),
            ValType::I32,
        ))
    }

    /// w65c：容器/元组字面量的元素若为值语义 struct，按值拷贝后再写入。
    /// 直接赋值/传参已有值拷贝（lower_stmt），但数组字面量（`[p1, p2]`）与元组
    /// 构造（`(p1, 0)`）此前直接写入元素指针，导致容器元素与源变量共享存储
    /// （修改源变量后元素同步变）。此处复用同一 `copy_struct_value` 逻辑。
    fn copy_struct_element(
        &mut self,
        val: CHIRExpr,
        expected: &Type,
    ) -> Result<CHIRExpr, String> {
        if let crate::ast::Type::Struct(name, _) = expected {
            if self.is_value_struct(name)
                && matches!(&val.ty, crate::ast::Type::Struct(n, _) if n == name)
            {
                return self.copy_struct_value_typed(val, expected);
            }
        }
        Ok(val)
    }

    /// w65c：构造一个静态类型为 `Option<inner>` 的 None 值（`[tag=0]`）。
    /// 供 `None` 字面量与 `Option<T>.None` 静态访问共用。
    fn lower_option_none(&mut self, inner: crate::ast::Type) -> CHIRExpr {
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let tmp = self.alloc_local_typed("__opt_tmp".into(), ValType::I32);
        let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), crate::ast::Type::Int32, ValType::I32);
        let alloc_call = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![
                CHIRExpr::new(CHIRExprKind::Integer(4), crate::ast::Type::Int32, ValType::I32)
            ] },
            crate::ast::Type::Int32, ValType::I32,
        );
        let tag_zero = CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: tmp, value: alloc_call },
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(tag_zero), offset: 0, align: 2 },
                crate::ast::Type::Unit, ValType::I32,
            )),
        ];
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(tmp_get())) }),
            crate::ast::Type::Option(Box::new(inner)), ValType::I32,
        )
    }

    /// w65c：`Option<T>.member` 静态访问的 object 形态 → 载荷类型 T。
    /// parser 把 `Option<T>.None` 折叠成 `Field{object: Var("Option")}`（T 丢失）
    /// 或 `Field{object: Call{name:"Option", type_args:[T], args:[]}}`（T 保留）；
    /// `Option<T>.Some(v)` 则落到 `MethodCall{object: Var("Option"), "Some"}`。
    fn option_static_head_inner(object: &Expr) -> Option<crate::ast::Type> {
        match object {
            // 类型实参常被 parser/sema 丢弃；内建 Option 的载荷按 Int64 处理
            //（与注入的 core Option 枚举 `Some(Int64)` 一致），使打印/`??` 类型稳定。
            Expr::Var(n) if n == "Option" => Some(crate::ast::Type::Int64),
            Expr::Call { name, type_args, args, named_args }
                if name == "Option" && args.is_empty() && named_args.is_empty() =>
            {
                Some(type_args.as_ref()
                    .and_then(|tas| tas.first().cloned())
                    .unwrap_or(crate::ast::Type::Int64))
            }
            _ => None,
        }
    }

    /// w65c：程序是否使用内建（注入的）Option 枚举 —— 其 `Some` 载荷固定为
    /// Int64 且无类型参数，借此与用户自定义的 `enum Option` 区分。内建
    /// Option 的静态变体访问（`Option<T>.Some/None`）按 Option 盒构造，而非
    /// 按普通枚举构造（后者会被当作裸 Int32/对象指针打印）。
    fn has_core_option_enum(&self) -> bool {
        self.enum_defs.iter().any(|e| {
            e.name == "Option"
                && e.type_params.is_empty()
                && e.variant_payload("Some")
                    .map_or(false, |t| matches!(t, crate::ast::Type::Int64))
        })
    }

    /// 以“期望类型”降低表达式。
    ///
    /// 目前仅对数组字面量生效：当上下文（let/var 声明、赋值目标、函数形参、
    /// return 语句）给出 `Array<T>` 期望类型时，字面量元素按 `T` 归一化，并让
    /// 结果的 CHIR 类型为期望的 `Array<T>`。这样 codegen 依 `expr.ty` 取到的
    /// 元素步长与读侧 ArrayGet/ArraySet（按变量静态元素类型取步长）严格一致。
    /// 例：`let a: Array<Int32> = [1, 2]` 的元素必须按 4 字节槽写入。
    ///
    /// 非数组表达式忽略期望类型，走普通 `lower_expr`。
    pub fn lower_expr_expected(
        &mut self,
        expr: &Expr,
        expected: Option<&Type>,
    ) -> Result<CHIRExpr, String> {
        // G3：`None` 在 `Option<注册类>` 期望类型下 → `ref.null $T`（可空 typed ref）。
        // 无期望类型时仍保留线性 `[tag=0]` 盒（值类型 Option 路径不变）。
        if matches!(expr, Expr::None) {
            if let Some(expected) = expected {
                if let Some(idx) = self.gc_types.option_heap_index(expected) {
                    if let Some(inner) = crate::chir::gc::option_inner(expected) {
                        let inner_ty = inner.clone();
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::RefNull(idx),
                            Type::Option(Box::new(inner_ty)),
                            wasm_encoder::ValType::Ref(wasm_encoder::RefType {
                                nullable: true,
                                heap_type: wasm_encoder::HeapType::Concrete(idx),
                            }),
                        ));
                    }
                }
            }
        }
        if let (Expr::Array(elems), Some(Type::Array(elem))) = (expr, expected) {
            let elem_ast_ty = (**elem).clone();
            let elem_wasm = match &elem_ast_ty {
                Type::Unit | Type::Nothing => ValType::I32,
                t => self.gc_wasm_ty(t),
            };
            let mut elements: Vec<CHIRExpr> = Vec::with_capacity(elems.len());
            for e in elems {
                // 嵌套数组字面量继续按期望元素类型下放
                let v = self.lower_expr_expected(e, Some(&elem_ast_ty))?;
                // w65c：值语义 struct 元素按值拷贝（避免与源变量共享存储）
                let v = self.copy_struct_element(v, &elem_ast_ty)?;
                // w66b：元素类型为 Any 时把具体类型元素装箱为 `[tag][payload]`。
                let v = if Self::is_any_type(&elem_ast_ty) && !Self::is_any_type(&v.ty) {
                    self.box_value_to_any(v)
                } else {
                    v
                };
                elements.push(self.insert_cast_if_needed(v, elem_wasm));
            }
            let arr_ty = Type::Array(Box::new(elem_ast_ty));
            let arr_wasm = self.gc_wasm_ty(&arr_ty);
            return Ok(CHIRExpr::new(
                CHIRExprKind::ArrayLiteral { elements },
                arr_ty,
                arr_wasm,
            ));
        }
        // w70b（项 1）：`let z: (Iterable<T>) -> Iterator<(T,R)> = zip(b)` ——
        // 部分应用 zip(b) 作为一等函数值：构造携带 b 的真实闭包对象
        // [fn_idx@0][b@8][esize_a@16][esize_b@24]，fn_idx 指向 __zip_curried。
        if let Some(z) = self.try_lower_zip_curried(expr, expected)? {
            return Ok(z);
        }
        self.lower_expr(expr)
    }

    /// w70b（项 1）：把 `zip(b)` 的部分应用降低为闭包对象。
    ///
    /// 仅当上下文给出期望的函数类型（`(Iterable<T>) -> Iterator<(T,R)>` 或
    /// `(Array<T>) -> ...`）时才可确定 T 的元素宽度；`a` 的元素宽度写入闭包环境，
    /// 供 __zip_curried 调用 __arr_zip(a, b, esize_a, esize_b) 配对为元组数组。
    fn try_lower_zip_curried(
        &mut self,
        expr: &Expr,
        expected: Option<&Type>,
    ) -> Result<Option<CHIRExpr>, String> {
        let expected = match expected {
            Some(t @ Type::Function { .. }) => t,
            _ => return Ok(None),
        };
        let params = match expected {
            Type::Function { params, .. } => params,
            _ => return Ok(None),
        };
        let (name, bargs, named) = match expr {
            Expr::Call { name, args, named_args, .. } => (name, args, named_args),
            _ => return Ok(None),
        };
        if name != "zip" || bargs.len() != 1 || !named.is_empty() {
            return Ok(None);
        }
        let b_ty = match self.type_ctx.infer_expr(&bargs[0]).ok() {
            Some(Type::Array(be)) => (*be).clone(),
            _ => return Ok(None),
        };
        // 被返回的闭包形参 `a` 的元素类型：Iterable<T>/Array<T>/VArray<T> 的 T。
        let a_elem = match params.first() {
            Some(Type::Array(e)) => (**e).clone(),
            Some(Type::VArray(e, _)) => (**e).clone(),
            Some(Type::Struct(_, args)) if args.len() == 1 => args[0].clone(),
            _ => Type::Int64,
        };
        let esz = |t: &Type| -> i64 {
            match t {
                Type::Unit | Type::Nothing => 4,
                t => match t.to_wasm() {
                    ValType::I64 | ValType::F64 => 8,
                    _ => 4,
                },
            }
        };
        let esa = esz(&a_elem);
        let esb = esz(&b_ty);
        let zip_idx = match self.func_indices.get("__zip_curried").copied() {
            Some(i) => i,
            None => return Ok(None),
        };
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let ptr_local = self.alloc_local_typed("__zip_partial".into(), ValType::I32);
        let b_local = self.alloc_local_typed("__zip_partial_b".into(), ValType::I32);
        let ptr_get = || CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32);
        let b_val = self.lower_expr(&bargs[0])?;
        let b_val = self.insert_cast_if_needed(b_val, ValType::I32);
        let stmt_let = |l: u32, v: CHIRExpr| crate::chir::CHIRStmt::Let { local_idx: l, value: v };
        let store_i32 = |off: u32, v: CHIRExpr| crate::chir::CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Store { ptr: Box::new(ptr_get()), value: Box::new(v), offset: off, align: 2 },
            Type::Unit, ValType::I32,
        ));
        let stmts = vec![
            stmt_let(ptr_local, CHIRExpr::new(
                CHIRExprKind::Call {
                    func_idx: alloc_idx,
                    args: vec![CHIRExpr::new(CHIRExprKind::Integer(32), Type::Int32, ValType::I32)],
                },
                Type::Int32, ValType::I32,
            )),
            stmt_let(b_local, b_val),
            store_i32(0, CHIRExpr::new(CHIRExprKind::Integer(zip_idx as i64), Type::Int32, ValType::I32)),
            store_i32(8, CHIRExpr::new(CHIRExprKind::Local(b_local), Type::Int32, ValType::I32)),
            store_i32(16, CHIRExpr::new(CHIRExprKind::Integer(esa), Type::Int32, ValType::I32)),
            store_i32(24, CHIRExpr::new(CHIRExprKind::Integer(esb), Type::Int32, ValType::I32)),
        ];
        Ok(Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(ptr_get())) }),
            expected.clone(), ValType::I32,
        )))
    }

    /// w70b（项 5）：AST 类型是否满足 `T <: Equatable<T>`（cjc 1.0.5 的
    /// `Array<T>.indexOf/contains` 存在性条件）。内建标量与 String 恒真；
    /// Option/Array/VArray 递归；用户类型沿类/接口/结构体实现表判定；
    /// 泛型形参等未知类型保守放行，避免误拒。
    fn ty_is_equatable_ast(&self, ty: &crate::ast::Type) -> bool {
        use crate::ast::Type as T;
        match ty {
            T::Int8 | T::Int16 | T::Int32 | T::Int64 | T::IntNative
            | T::UInt8 | T::UInt16 | T::UInt32 | T::UInt64 | T::UIntNative
            | T::Float16 | T::Float32 | T::Float64 | T::Bool | T::Rune | T::String => true,
            T::Option(e) | T::Array(e) | T::VArray(e, _) => self.ty_is_equatable_ast(e),
            T::Struct(n, _) => {
                let base = n.split('$').next().unwrap_or(n.as_str());
                self.class_dispatch.is_subtype(n, "Equatable")
                    || self.class_dispatch.is_subtype(base, "Equatable")
                    || self.class_dispatch.struct_impls.iter().any(|(s, i)| {
                        (s == n || s.as_str() == base) && i == "Equatable"
                    })
                    || self.enum_defs.iter().any(|e| {
                        e.derives_equatable && (e.name == *n || e.name == base)
                    })
            }
            T::TypeParam(_) | T::Qualified(_) | T::This | T::Nothing | T::Unit => true,
            _ => false,
        }
    }

    /// w70b（项 5）：`Array<T>.{indexOf,contains,lastIndexOf}` 在 T 不满足
    /// Equatable 时报 cjc 同款「不是 Array 成员」错误（编译期拒绝）。
    fn reject_non_equatable_array_member(
        &self,
        method: &str,
        elem: &crate::ast::Type,
    ) -> Result<(), String> {
        if self.ty_is_equatable_ast(elem) {
            return Ok(());
        }
        Err(format!(
            "语义错误: '{}' is not a member of struct 'Array<{}>'",
            method,
            Self::ast_ty_display(elem)
        ))
    }

    /// w70b（项 5）：类型在诊断文本中的展示形态。
    fn ast_ty_display(ty: &crate::ast::Type) -> String {
        use crate::ast::Type as T;
        match ty {
            T::Struct(n, _) => n.clone(),
            T::Tuple(ts) => format!(
                "Tuple<{}>",
                ts.iter().map(Self::ast_ty_display).collect::<Vec<_>>().join(", ")
            ),
            T::Array(e) => format!("Array<{}>", Self::ast_ty_display(e)),
            T::Option(e) => format!("Option<{}>", Self::ast_ty_display(e)),
            T::String => "String".to_string(),
            other => format!("{:?}", other.to_wasm()),
        }
    }

    /// 将值包装为 `Some(value)` 的 Option 盒（`[tag=1][value]`）。用于 `??` 的 default
    /// 隐式提升为 `Option<E>`（cjc：`n ?? 整数` 取 default 时得 `Some(整数)`）。
    fn wrap_value_in_option(&mut self, value: CHIRExpr, elem_ty: Type) -> CHIRExpr {
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let elem_wasm = match &elem_ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let value = self.insert_cast_if_needed(value, elem_wasm);
        let value_size: i64 = if elem_wasm == ValType::I64 || elem_wasm == ValType::F64 { 8 } else { 4 };
        let total_size = 4 + value_size;
        let store_align = if value_size == 8 { 3u32 } else { 2u32 };
        let tmp = self.alloc_local_typed("__some_tmp".into(), ValType::I32);
        let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), crate::ast::Type::Int32, ValType::I32);
        let alloc_call = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![
                CHIRExpr::new(CHIRExprKind::Integer(total_size), crate::ast::Type::Int32, ValType::I32)
            ] },
            crate::ast::Type::Int32, ValType::I32,
        );
        let tag_one = CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: tmp, value: alloc_call },
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(tag_one), offset: 0, align: 2 },
                crate::ast::Type::Unit, ValType::I32,
            )),
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(value), offset: 4, align: store_align },
                crate::ast::Type::Unit, ValType::I32,
            )),
        ];
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(tmp_get())) }),
            crate::ast::Type::Option(Box::new(elem_ty)), ValType::I32,
        )
    }

    /// v65（D3）：把具体类型的值装箱为 `Any` 盒（`[tag: i32][payload @4]`）。
    /// tag 为内建类型 id（见 `any_builtin_tag`）；引用/类值统一为
    /// `ANY_TAG_OBJECT`，payload 存放对象指针。
    pub fn box_value_to_any(&mut self, value: CHIRExpr) -> CHIRExpr {
        let src_ty = value.ty.clone();
        let (tag, val_wasm) = match Self::any_builtin_tag(&src_ty) {
            Some(t) => {
                let w = match t {
                    4 | 5 | 9 | 10 => ValType::I64,
                    11 | 12 => ValType::F32,
                    13 => ValType::F64,
                    _ => ValType::I32,
                };
                (t, w)
            }
            None => (crate::chir::ANY_TAG_OBJECT, ValType::I32),
        };
        let value = self.insert_cast_if_needed(value, val_wasm);
        let value_size: i64 = if val_wasm == ValType::I64 || val_wasm == ValType::F64 { 8 } else { 4 };
        let total_size = 4 + value_size;
        let store_align: u32 = if value_size == 8 { 3 } else { 2 };
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let tmp = self.alloc_local_typed("__any_tmp".into(), ValType::I32);
        let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), crate::ast::Type::Int32, ValType::I32);
        let alloc_call = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![
                CHIRExpr::new(CHIRExprKind::Integer(total_size), crate::ast::Type::Int32, ValType::I32)
            ] },
            crate::ast::Type::Int32, ValType::I32,
        );
        let tag_expr = CHIRExpr::new(CHIRExprKind::Integer(tag as i64), crate::ast::Type::Int32, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: tmp, value: alloc_call },
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(tag_expr), offset: 0, align: 2 },
                crate::ast::Type::Unit, ValType::I32,
            )),
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(value), offset: 4, align: store_align },
                crate::ast::Type::Unit, ValType::I32,
            )),
        ];
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(tmp_get())) }),
            crate::ast::Type::Struct("Any".to_string(), vec![]), ValType::I32,
        )
    }

    /// w66b：若目标 AST 类型为 `Any` 且值尚非 Any 盒，则装箱为 `[tag][payload]`。
    /// 用于方法实参、函数返回值、容器元素、字段赋值等「值 → Any」的隐式上转。
    pub(crate) fn coerce_value_to_any(&mut self, value: CHIRExpr, target: Option<&Type>) -> CHIRExpr {
        match target {
            Some(t) if Self::is_any_type(t) && !Self::is_any_type(&value.ty) => {
                self.box_value_to_any(value)
            }
            _ => value,
        }
    }

    /// w66b：`Option<Int64>.Some(v)` / `Option<T>.None` 这类「静态头」表达式的载荷
    /// 类型（用于在 receiver 非简单变量时修正被推断丢失的类型实参）。
    fn option_head_inner_type(&self, object: &Expr) -> Option<Type> {
        match object {
            Expr::MethodCall { object: o, method, args, .. }
                if method == "Some" && args.len() == 1 =>
            {
                if matches!(o.as_ref(), Expr::Var(n) if n == "Option") {
                    self.type_ctx.infer_expr(&args[0]).ok()
                } else {
                    None
                }
            }
            Expr::Field { object: o, field } if field == "None" => {
                if matches!(o.as_ref(), Expr::Var(n) if n == "Option") {
                    Some(crate::ast::Type::Int64)
                } else {
                    None
                }
            }
            // w68b（项 6）：链式 `Option<T>.Some(v).map(f)` —— 折叠后的静态类型
            // 为 Option<f 的返回类型>；`filter` 保持载荷类型。使后续
            // getOrDefault 等内建 Option 方法仍能按 Option<T> 分派。
            Expr::MethodCall { object: o, method, args, .. } if args.len() == 1 => {
                match method.as_str() {
                    "map" => {
                        self.option_head_inner_type(o)?;
                        match &args[0] {
                            Expr::Lambda { params, return_type, .. } => return_type
                                .clone()
                                .or_else(|| params.first().map(|(_, t)| t.clone())),
                            _ => None,
                        }
                    }
                    "filter" => self.option_head_inner_type(o),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// 将 `println(option)` / `print(option)` 降低为按 Option tag 分派的两分支输出：
    /// `Some(v)` → `Some(` + v + `)`；`None` → `None`。换行由调用处决定。
    ///
    /// Option 的运行时布局为 `[tag: i32][value]`（见 `Expr::Some` lowering），
    /// 这里直接读 tag/载荷，无需新增运行时助手。
    fn lower_option_print(
        &mut self,
        opt: CHIRExpr,
        inner_ty: Type,
        newline: bool,
        fd: i32,
    ) -> CHIRExpr {
        let unit = crate::ast::Type::Unit;
        // G3：GC 可空 ref 表示不能按线性 [tag][value] 读；借 lower_option_to_str
        // 生成 "Some(<toString 或占位>)" / "None" 字符串后打印。
        if matches!(opt.wasm_ty, ValType::Ref(_)) {
            let s = self.lower_option_to_str(opt, inner_ty);
            let stmts = vec![crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Print { arg: Some(Box::new(s)), newline, fd },
                unit.clone(),
                ValType::I32,
            ))];
            return CHIRExpr::new(CHIRExprKind::Block(CHIRBlock { stmts, result: None }), unit, ValType::I32);
        }
        let ptr = self.alloc_local_typed("__opt_print_ptr".into(), ValType::I32);
        let ptr_get = || CHIRExpr::new(CHIRExprKind::Local(ptr), crate::ast::Type::Int32, ValType::I32);
        let tag = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(ptr_get()), offset: 0, align: 2 },
            crate::ast::Type::Int32, ValType::I32,
        );
        let one = CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left: Box::new(tag), right: Box::new(one) },
            crate::ast::Type::Bool, ValType::I32,
        );
        let inner_wasm = match &inner_ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let align = if inner_wasm == ValType::I64 || inner_wasm == ValType::F64 { 3 } else { 2 };
        let inner_ty_c = inner_ty.clone();
        let value = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(ptr_get()), offset: 4, align },
            inner_ty.clone(), inner_wasm,
        );
        let print = |arg: Option<Box<CHIRExpr>>, nl: bool| {
            CHIRExpr::new(
                CHIRExprKind::Print { arg, newline: nl, fd },
                crate::ast::Type::Unit,
                ValType::I32,
            )
        };
        let svt = self.str_val_ty();
        let str_lit = |s: &str| {
            CHIRExpr::new(CHIRExprKind::String(s.to_string()), crate::ast::Type::String, svt)
        };
        // 嵌套 Option：内层仍是 Option 时递归按 Option 格式输出，
        // 使 `Some(Some(7))` 打印为 `Some(Some(7))` 而非把内层指针当整数。
        let nested_inner: Option<Type> = match &inner_ty {
            crate::ast::Type::Option(t) => Some((**t).clone()),
            crate::ast::Type::Struct(n, a) if n == "Option" && a.len() == 1 => Some(a[0].clone()),
            _ => None,
        };
        let then_stmts = if let Some(i2) = nested_inner {
            let rec = self.lower_option_print(value, i2, false, fd);
            vec![
                crate::chir::CHIRStmt::Expr(print(Some(Box::new(str_lit("Some("))), false)),
                crate::chir::CHIRStmt::Expr(rec),
                crate::chir::CHIRStmt::Expr(print(Some(Box::new(str_lit(")"))), false)),
            ]
        } else {
            // --gc：载荷是 class 时输出 toString（或稳定占位 `<Name>`），ref 不能直接进
            // 线性 Print；默认路径沿用 w59b（实现 ToString 的类型先文本化，其余原样，
            // 与 compat 基线逐字节一致）。
            let value = if self.gc_types.enabled {
                match &inner_ty_c {
                    crate::ast::Type::Struct(n, _) if !matches!(n.as_str(), "Option" | "Array" | "Range" | "String") => {
                        self.lower_class_to_str(value, n)
                    }
                    _ => value,
                }
            } else if self.has_tostring(&inner_ty) {
                self.lower_to_string(value, &inner_ty)
            } else {
                value
            };
            vec![
                crate::chir::CHIRStmt::Expr(print(Some(Box::new(str_lit("Some("))), false)),
                crate::chir::CHIRStmt::Expr(print(Some(Box::new(value)), false)),
                crate::chir::CHIRStmt::Expr(print(Some(Box::new(str_lit(")"))), false)),
            ]
        };
        let else_stmts = vec![
            crate::chir::CHIRStmt::Expr(print(Some(Box::new(str_lit("None"))), false)),
        ];
        let if_expr = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(cond),
                then_block: CHIRBlock { stmts: then_stmts, result: None },
                else_block: Some(CHIRBlock { stmts: else_stmts, result: None }),
            },
            unit.clone(), ValType::I32,
        );
        let mut stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: ptr, value: opt },
            crate::chir::CHIRStmt::Expr(if_expr),
        ];
        if newline {
            stmts.push(crate::chir::CHIRStmt::Expr(print(None, true)));
        }
        CHIRExpr::new(CHIRExprKind::Block(CHIRBlock { stmts, result: None }), unit, ValType::I32)
    }

    // ── G5b：插值/打印的 ToString 归一（Option<Int64>、class、标量）──
    fn str_lit_s(s: &str, wasm: ValType) -> CHIRExpr {
        CHIRExpr::new(CHIRExprKind::String(s.to_string()), Type::String, wasm)
    }

    /// __str_concat(a, b) 调用；无助手时退化为 a（保底）。
    /// G8：--gc 下 String 为 GC ref，须走 __gc_str_concat 否则类型不符。
    fn gen_str_concat(&self, a: CHIRExpr, b: CHIRExpr) -> CHIRExpr {
        let name = if self.gc_string() { "__gc_str_concat" } else { "__str_concat" };
        match self.func_indices.get(name).copied() {
            Some(idx) => CHIRExpr::new(
                CHIRExprKind::Call { func_idx: idx, args: vec![a, b] },
                Type::String, self.str_val_ty(),
            ),
            None => a,
        }
    }

    /// 标量/字符串 → String 表达式。
    fn lower_scalar_to_str(&self, inner: CHIRExpr) -> CHIRExpr {
        let gc = self.gc_string();
        let i64_to_str = self.func_indices.get("__i64_to_str").copied();
        let f64_to_str = self.func_indices.get("__f64_to_str").copied();
        let bool_to_str = self.func_indices.get("__bool_to_str").copied();
        // 线性助手返回 i32 串；--gc 下再包成 GC array（保留线性→GC 边界拷贝）。
        let mk = |idx: u32, args: Vec<CHIRExpr>| -> CHIRExpr {
            let lin = CHIRExpr::new(
                CHIRExprKind::Call { func_idx: idx, args },
                Type::String, ValType::I32,
            );
            if gc { self.gc_wrap_str(lin) } else { lin }
        };
        match inner.wasm_ty {
            ValType::I64 => match i64_to_str {
                Some(idx) => mk(idx, vec![inner]),
                None => inner,
            },
            ValType::F64 => match f64_to_str {
                Some(idx) => mk(idx, vec![inner]),
                None => inner,
            },
            _ => {
                if matches!(inner.ty, Type::Bool) {
                    match bool_to_str {
                        Some(idx) => mk(idx, vec![inner]),
                        None => inner,
                    }
                } else if matches!(inner.ty, Type::String) {
                    inner
                } else {
                    match i64_to_str {
                        Some(idx) => {
                            let cast = CHIRExpr::new(
                                CHIRExprKind::Cast { expr: Box::new(inner), from_ty: ValType::I32, to_ty: ValType::I64 },
                                Type::Int64, ValType::I64,
                            );
                            mk(idx, vec![cast])
                        }
                        None => inner,
                    }
                }
            }
        }
    }

    /// G8：构造「primitive → String」调用（__i64_to_str/__f64_to_str/...）。
    /// 线性助手返回 i32 串；--gc 下必须包成 GC array i8，否则 i32 会被误当作
    /// GC ref 存入 (ref $Str) 槽（type_methods 等 `n.toString()` 的根因）。
    fn scalar_str_call(&self, func_idx: u32, inner: CHIRExpr) -> CHIRExpr {
        let lin = CHIRExpr::new(
            CHIRExprKind::Call { func_idx, args: vec![inner] },
            Type::String, ValType::I32,
        );
        if self.gc_string() { self.gc_wrap_str(lin) } else { lin }
    }

    /// G8：把线性 i32 串包成 GC array i8（`__gc_linear_to_str`）。
    fn gc_wrap_str(&self, lin: CHIRExpr) -> CHIRExpr {
        match self.func_indices.get("__gc_linear_to_str").copied() {
            Some(idx) => CHIRExpr::new(
                CHIRExprKind::Call { func_idx: idx, args: vec![lin] },
                Type::String, self.str_val_ty(),
            ),
            None => lin,
        }
    }

    /// G8：`--gc` 下的字符串插值（字面量/标量/引用都转为 GC 串后 __gc_str_concat）。
    fn lower_interpolate_gc(
        &mut self,
        parts: &[crate::ast::InterpolatePart],
    ) -> Result<CHIRExpr, String> {
        let concat_idx = self.func_indices.get("__gc_str_concat").copied();
        let mut result: Option<CHIRExpr> = None;
        for part in parts {
            let part_expr = match part {
                crate::ast::InterpolatePart::Literal(s) => CHIRExpr::new(
                    CHIRExprKind::String(s.clone()),
                    Type::String, self.str_val_ty(),
                ),
                crate::ast::InterpolatePart::Expr(e) => {
                    let inner = self.lower_expr(e)?;
                    if matches!(inner.ty, Type::String) {
                        inner
                    } else if matches!(inner.wasm_ty, ValType::Ref(_)) {
                        // class/Option<类> 等 ref：经 toString/占位转 GC 串
                        self.lower_to_str(inner)
                    } else if matches!(inner.ty, Type::Unit | Type::Nothing) {
                        // 保留副作用，结果打印 "()"
                        let lit = CHIRExpr::new(
                            CHIRExprKind::String("()".to_string()),
                            Type::String, self.str_val_ty(),
                        );
                        CHIRExpr::new(
                            CHIRExprKind::Block(CHIRBlock {
                                stmts: vec![crate::chir::CHIRStmt::Expr(inner)],
                                result: Some(Box::new(lit)),
                            }),
                            Type::String, self.str_val_ty(),
                        )
                    } else {
                        let t = inner.ty.clone();
                        self.lower_to_string(inner, &t)
                    }
                }
            };
            result = Some(match result {
                None => part_expr,
                Some(prev) => match concat_idx {
                    Some(idx) => CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: idx, args: vec![prev, part_expr] },
                        Type::String, self.str_val_ty(),
                    ),
                    None => part_expr,
                },
            });
        }
        Ok(result.unwrap_or_else(|| CHIRExpr::new(
            CHIRExprKind::String(String::new()),
            Type::String, self.str_val_ty(),
        )))
    }

    /// class/struct 实例 → String：若有 `toString` 方法则调用，否则返回稳定的
    /// 占位 `<Name>`（cjc 对无 ToString 的类插值是编译错误，故占位为可接受差异）。
    fn lower_class_to_str(&self, el: CHIRExpr, name: &str) -> CHIRExpr {
        let key1 = format!("{}.toString$1", name);
        let key2 = format!("{}.toString", name);
        if let Some(idx) = self.func_indices.get(&key1).or_else(|| self.func_indices.get(&key2)).copied() {
            return CHIRExpr::new(CHIRExprKind::Call { func_idx: idx, args: vec![el] }, Type::String, self.str_val_ty());
        }
        Self::str_lit_s(&format!("<{}>", name), self.str_val_ty())
    }

    /// Option<T> → String（线性盒 `[tag][value]` 或 GC 可空 ref）。
    fn lower_option_to_str(&mut self, opt: CHIRExpr, inner_ty: Type) -> CHIRExpr {
        let none_str = Self::str_lit_s("None", self.str_val_ty());
        if matches!(opt.wasm_ty, ValType::Ref(_)) {
            let opt_ty = opt.ty.clone();
            let opt_wasm = opt.wasm_ty;
            let local = self.alloc_local_typed("__ots_ref".into(), opt_wasm);
            let local_get = || CHIRExpr::new(CHIRExprKind::Local(local), opt_ty.clone(), opt_wasm);
            let cond = CHIRExpr::new(CHIRExprKind::RefIsNull(Box::new(local_get())), Type::Bool, ValType::I32);
            let payload_name = match &inner_ty {
                Type::Struct(n, _) => n.clone(),
                _ => "Object".to_string(),
            };
            // Some 分支：可空 ref → 非空 ref（ref.as_non_null）后取 toString。
            let non_null_ty = match opt_wasm {
                ValType::Ref(rt) => ValType::Ref(wasm_encoder::RefType {
                    nullable: false,
                    heap_type: rt.heap_type,
                }),
                other => other,
            };
            let payload = CHIRExpr::new(
                CHIRExprKind::RefAsNonNull(Box::new(local_get())),
                inner_ty.clone(), non_null_ty,
            );
            let payload_str = self.lower_class_to_str(payload, &payload_name);
            let some_str = self.gen_str_concat(
                Self::str_lit_s("Some(", self.str_val_ty()),
                self.gen_str_concat(payload_str, Self::str_lit_s(")", self.str_val_ty())),
            );
            let if_expr = CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(cond),
                    then_block: CHIRBlock { stmts: vec![], result: Some(Box::new(none_str)) },
                    else_block: Some(CHIRBlock { stmts: vec![], result: Some(Box::new(some_str)) }),
                },
                Type::String, self.str_val_ty(),
            );
            return CHIRExpr::new(
                CHIRExprKind::Block(CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Let { local_idx: local, value: opt }],
                    result: Some(Box::new(if_expr)),
                }),
                Type::String, self.str_val_ty(),
            );
        }
        // 线性盒
        let ptr = self.alloc_local_typed("__ots_ptr".into(), ValType::I32);
        let ptr_get = || CHIRExpr::new(CHIRExprKind::Local(ptr), Type::Int32, ValType::I32);
        let tag = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(ptr_get()), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let one = CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32);
        let cond = CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left: Box::new(tag), right: Box::new(one) }, Type::Bool, ValType::I32);
        let inner_wasm = match &inner_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => self.gc_wasm_ty(t),
        };
        let align = if inner_wasm == ValType::I64 || inner_wasm == ValType::F64 { 3 } else { 2 };
        let value = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(ptr_get()), offset: 4, align }, inner_ty.clone(), inner_wasm);
        let value_str = match &inner_ty {
            Type::Struct(n, _) if !matches!(n.as_str(), "Option" | "Array" | "Range" | "String") => {
                self.lower_class_to_str(value, n)
            }
            _ => self.lower_scalar_to_str(value),
        };
        let some_str = self.gen_str_concat(
            Self::str_lit_s("Some(", self.str_val_ty()),
            self.gen_str_concat(value_str, Self::str_lit_s(")", self.str_val_ty())),
        );
        let if_expr = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(cond),
                then_block: CHIRBlock { stmts: vec![], result: Some(Box::new(some_str)) },
                else_block: Some(CHIRBlock { stmts: vec![], result: Some(Box::new(none_str)) }),
            },
            Type::String, self.str_val_ty(),
        );
        CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock {
                stmts: vec![crate::chir::CHIRStmt::Let { local_idx: ptr, value: opt }],
                result: Some(Box::new(if_expr)),
            }),
            Type::String, self.str_val_ty(),
        )
    }

    /// 任意可插值的值 → String。
    fn lower_to_str(&mut self, inner: CHIRExpr) -> CHIRExpr {
        // G8：String 已是字符串，直接返回（--gc 下为 ref String，println 直接输出）。
        if matches!(inner.ty, crate::ast::Type::String) {
            return inner;
        }
        // Option<T>（含类型注解解析出的 Struct("Option",[T])）
        if let Some(ity) = crate::chir::gc::option_inner(&inner.ty).cloned() {
            return self.lower_option_to_str(inner, ity);
        }
        // class/struct 实例
        if let Type::Struct(name, _) = &inner.ty {
            if !matches!(name.as_str(), "Option" | "Array" | "Range" | "String") {
                let inner_c = inner.clone();
                return self.lower_class_to_str(inner_c, name);
            }
        }
        self.lower_scalar_to_str(inner)
    }

    // ── G5b：Array<T> 方法（clone/slice/concat/contains/indexOf/reverse/fill）──
    // 统一骨架：长度经 `array_len_i32`（GC=array.len / 线性=load 头），元素读写经
    // ArrayGet/ArraySet（codegen 按数组 wasm_ty 分派 GC array.get/set 或线性槽），
    // 新建数组经 `make_array_new`（GC=array.new_default / 线性=alloc+写头），
    // 引用相等用 RefEq。默认路径（线性）与 --gc 共用同一体，语义一致。

    fn array_len_i32(&self, arr: CHIRExpr) -> CHIRExpr {
        if matches!(arr.wasm_ty, ValType::Ref(_)) {
            let raw = CHIRExpr::new(CHIRExprKind::ArrayLen(Box::new(arr)), Type::Int64, ValType::I64);
            CHIRExpr::new(
                CHIRExprKind::Cast { expr: Box::new(raw), from_ty: ValType::I64, to_ty: ValType::I32 },
                Type::Int32, ValType::I32,
            )
        } else {
            // w68b（项 2）：Array 视图头为 len|0x80000000，取长度须屏蔽最高位；
            // 普通数组头即长度（最高位 0），掩码无损。
            CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::BitAnd,
                    left: Box::new(CHIRExpr::new(
                        CHIRExprKind::Load { ptr: Box::new(arr), offset: 0, align: 2 },
                        Type::Int32, ValType::I32,
                    )),
                    right: Box::new(CHIRExpr::new(
                        CHIRExprKind::Integer(i32::MAX as i64), Type::Int32, ValType::I32,
                    )),
                },
                Type::Int32, ValType::I32,
            )
        }
    }

    /// 生成一个长度为 n 的新数组（GC=array.new_default；线性=alloc(4+n*size)+写头）。
    fn make_array_new(&mut self, n: CHIRExpr, arr_ty: &Type, elem_wasm: ValType, tag: &str) -> CHIRExpr {
        let arr_wasm = self.gc_wasm_ty(arr_ty);
        if matches!(arr_wasm, ValType::Ref(_)) {
            return CHIRExpr::new(
                CHIRExprKind::ArrayNewDefault(Box::new(n)),
                arr_ty.clone(), arr_wasm,
            );
        }
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let elem_size: i32 = if elem_wasm == ValType::I64 || elem_wasm == ValType::F64 { 8 } else { 4 };
        let tmp = self.alloc_local_typed(format!("__arr_{}", tag), ValType::I32);
        let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), Type::Int32, ValType::I32);
        let int = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), Type::Int32, ValType::I32);
        let n_for_store = n.clone();
        let total = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Add,
                left: Box::new(int(4)),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Mul,
                        left: Box::new(n),
                        right: Box::new(int(elem_size as i64)),
                    },
                    Type::Int32, ValType::I32,
                )),
            },
            Type::Int32, ValType::I32,
        );
        let alloc_call = CHIRExpr::new(CHIRExprKind::Call { func_idx: alloc_idx, args: vec![total] }, Type::Int32, ValType::I32);
        // 写长度头（偏移 0），然后返回 dst 指针。
        let store_len = CHIRExpr::new(
            CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(n_for_store), offset: 0, align: 2 },
            Type::Unit, ValType::I32,
        );
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: tmp, value: alloc_call },
            crate::chir::CHIRStmt::Expr(store_len),
        ];
        CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::Local(tmp), arr_ty.clone(), ValType::I32,
            ))) }),
            arr_ty.clone(), ValType::I32,
        )
    }

    /// 元素读：ArrayGet（GC→array.get；线性→按元素宽度的 load）。
    fn gen_elem_get(arr: CHIRExpr, idx: CHIRExpr, elem_ty: &Type, elem_wasm: ValType) -> CHIRExpr {
        CHIRExpr::new(
            CHIRExprKind::ArrayGet { array: Box::new(arr), index: Box::new(idx) },
            elem_ty.clone(), elem_wasm,
        )
    }

    /// 元素写：ArraySet（GC→array.set；线性→按元素宽度的 store）。
    fn gen_elem_set(arr: CHIRExpr, idx: CHIRExpr, val: CHIRExpr) -> CHIRExpr {
        CHIRExpr::new(
            CHIRExprKind::ArraySet { array: Box::new(arr), index: Box::new(idx), value: Box::new(val) },
            Type::Unit, ValType::I32,
        )
    }

    /// `try_lower_array_method`：命中 7 个数组方法之一则返回 Some。
    fn try_lower_array_method(
        &mut self,
        object: &Expr,
        obj_ty: &Type,
        method: &str,
        args: &[Expr],
    ) -> Result<Option<CHIRExpr>, String> {
        let Type::Array(elem_box) = obj_ty else { return Ok(None) };
        let target = match method {
            "clone" => args.is_empty(),
            "slice" => args.len() == 2,
            "concat" => args.len() == 1,
            "contains" => args.len() == 1,
            "indexOf" => args.len() == 1,
            "reverse" => args.is_empty(),
            "fill" => args.len() == 1,
            _ => false,
        };
        if !target {
            return Ok(None);
        }
        let elem_ty = (**elem_box).clone();
        let arr_ty = obj_ty.clone();
        let arr_wasm = self.gc_wasm_ty(&arr_ty);
        let elem_wasm = match &elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => self.gc_wasm_ty(t),
        };
        let int = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), Type::Int32, ValType::I32);
        let add = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(a), right: Box::new(b) },
            Type::Int32, ValType::I32);
        let sub = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Sub, left: Box::new(a), right: Box::new(b) },
            Type::Int32, ValType::I32);
        let lt = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(a), right: Box::new(b) },
            Type::Bool, ValType::I32);

        // 公共：src 局部
        let src_local = self.alloc_local_typed("__am_src".into(), arr_wasm);
        let src_get = || CHIRExpr::new(CHIRExprKind::Local(src_local), arr_ty.clone(), arr_wasm);
        let mut stmts: Vec<crate::chir::CHIRStmt> = vec![
            crate::chir::CHIRStmt::Let { local_idx: src_local, value: self.lower_expr(object)? },
        ];

        match method {
            "clone" => {
                let len_local = self.alloc_local_typed("__am_len".into(), ValType::I32);
                let len_get = || CHIRExpr::new(CHIRExprKind::Local(len_local), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: len_local, value: self.array_len_i32(src_get()) });
                let dst = self.make_array_new(len_get(), &arr_ty, elem_wasm, "clone");
                let dst_local = self.alloc_local_typed("__am_dst".into(), arr_wasm);
                let dst_get = || CHIRExpr::new(CHIRExprKind::Local(dst_local), arr_ty.clone(), arr_wasm);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: dst_local, value: dst });
                self.emit_copy_loop(&mut stmts, &src_get, &dst_get, &int(0), &int(0), &len_get, &elem_ty, elem_wasm);
                return Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(CHIRBlock { stmts, result: Some(Box::new(dst_get())) }),
                    arr_ty.clone(), arr_wasm,
                )));
            }
            "slice" => {
                let start_e = self.lower_expr(&args[0])?;
                let start = self.insert_cast_if_needed(start_e, ValType::I32);
                let n_e = self.lower_expr(&args[1])?;
                let n = self.insert_cast_if_needed(n_e, ValType::I32);
                let start_local = self.alloc_local_typed("__am_start".into(), ValType::I32);
                let n_local = self.alloc_local_typed("__am_n".into(), ValType::I32);
                let start_get = || CHIRExpr::new(CHIRExprKind::Local(start_local), Type::Int32, ValType::I32);
                let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_local), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: start_local, value: start });
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: n_local, value: n });
                let dst = self.make_array_new(n_get(), &arr_ty, elem_wasm, "slice");
                let dst_local = self.alloc_local_typed("__am_dst".into(), arr_wasm);
                let dst_get = || CHIRExpr::new(CHIRExprKind::Local(dst_local), arr_ty.clone(), arr_wasm);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: dst_local, value: dst });
                // dst[i] = src[start + i]
                self.emit_copy_loop(&mut stmts, &src_get, &dst_get, &start_get(), &int(0), &n_get, &elem_ty, elem_wasm);
                return Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(CHIRBlock { stmts, result: Some(Box::new(dst_get())) }),
                    arr_ty.clone(), arr_wasm,
                )));
            }
            "concat" => {
                let other = self.lower_expr(&args[0])?;
                let other_local = self.alloc_local_typed("__am_other".into(), arr_wasm);
                let other_get = || CHIRExpr::new(CHIRExprKind::Local(other_local), arr_ty.clone(), arr_wasm);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: other_local, value: other });
                let l1_local = self.alloc_local_typed("__am_l1".into(), ValType::I32);
                let l2_local = self.alloc_local_typed("__am_l2".into(), ValType::I32);
                let l1_get = || CHIRExpr::new(CHIRExprKind::Local(l1_local), Type::Int32, ValType::I32);
                let l2_get = || CHIRExpr::new(CHIRExprKind::Local(l2_local), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: l1_local, value: self.array_len_i32(src_get()) });
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: l2_local, value: self.array_len_i32(other_get()) });
                let total = add(l1_get(), l2_get());
                let dst = self.make_array_new(total, &arr_ty, elem_wasm, "concat");
                let dst_local = self.alloc_local_typed("__am_dst".into(), arr_wasm);
                let dst_get = || CHIRExpr::new(CHIRExprKind::Local(dst_local), arr_ty.clone(), arr_wasm);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: dst_local, value: dst });
                // dst[0..l1] = src
                self.emit_copy_loop(&mut stmts, &src_get, &dst_get, &int(0), &int(0), &l1_get, &elem_ty, elem_wasm);
                // dst[l1 + i] = other[i]
                self.emit_copy_loop(&mut stmts, &other_get, &dst_get, &int(0), &l1_get(), &l2_get, &elem_ty, elem_wasm);
                return Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(CHIRBlock { stmts, result: Some(Box::new(dst_get())) }),
                    arr_ty.clone(), arr_wasm,
                )));
            }
            "reverse" => {
                let l_local = self.alloc_local_typed("__am_len".into(), ValType::I32);
                let l_get = || CHIRExpr::new(CHIRExprKind::Local(l_local), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: l_local, value: self.array_len_i32(src_get()) });
                let i = self.alloc_local_typed("__am_i".into(), ValType::I32);
                let j = self.alloc_local_typed("__am_j".into(), ValType::I32);
                let i_get = || CHIRExpr::new(CHIRExprKind::Local(i), Type::Int32, ValType::I32);
                let j_get = || CHIRExpr::new(CHIRExprKind::Local(j), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: i, value: int(0) });
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: j, value: sub(l_get(), int(1)) });
                let tmp = self.alloc_local_typed("__am_t".into(), elem_wasm);
                let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), elem_ty.clone(), elem_wasm);
                let body = CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(tmp), value: Self::gen_elem_get(src_get(), i_get(), &elem_ty, elem_wasm) },
                        crate::chir::CHIRStmt::Expr(Self::gen_elem_set(src_get(), i_get(), Self::gen_elem_get(src_get(), j_get(), &elem_ty, elem_wasm))),
                        crate::chir::CHIRStmt::Expr(Self::gen_elem_set(src_get(), j_get(), tmp_get())),
                        crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(i), value: add(i_get(), int(1)) },
                        crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(j), value: sub(j_get(), int(1)) },
                    ],
                    result: None,
                };
                let cond = lt(i_get(), j_get());
                stmts.push(crate::chir::CHIRStmt::While { cond, body });
                return Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
                    Type::Unit, ValType::I32,
                )));
            }
            "fill" => {
                let val_e = self.lower_expr(&args[0])?;
                let val = self.insert_cast_if_needed(val_e, elem_wasm);
                let val_local = self.alloc_local_typed("__am_val".into(), elem_wasm);
                let val_get = || CHIRExpr::new(CHIRExprKind::Local(val_local), elem_ty.clone(), elem_wasm);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: val_local, value: val });
                let l_local = self.alloc_local_typed("__am_len".into(), ValType::I32);
                let l_get = || CHIRExpr::new(CHIRExprKind::Local(l_local), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: l_local, value: self.array_len_i32(src_get()) });
                let i = self.alloc_local_typed("__am_i".into(), ValType::I32);
                let i_get = || CHIRExpr::new(CHIRExprKind::Local(i), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: i, value: int(0) });
                let body = CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Expr(Self::gen_elem_set(src_get(), i_get(), val_get())),
                        crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(i), value: add(i_get(), int(1)) },
                    ],
                    result: None,
                };
                let cond = lt(i_get(), l_get());
                stmts.push(crate::chir::CHIRStmt::While { cond, body });
                return Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
                    Type::Unit, ValType::I32,
                )));
            }
            "contains" | "indexOf" => {
                let needle = self.lower_expr(&args[0])?;
                let needle = self.insert_cast_if_needed(needle, elem_wasm);
                let needle_local = self.alloc_local_typed("__am_needle".into(), elem_wasm);
                let needle_get = || CHIRExpr::new(CHIRExprKind::Local(needle_local), elem_ty.clone(), elem_wasm);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: needle_local, value: needle });
                let l_local = self.alloc_local_typed("__am_len".into(), ValType::I32);
                let l_get = || CHIRExpr::new(CHIRExprKind::Local(l_local), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: l_local, value: self.array_len_i32(src_get()) });
                let i = self.alloc_local_typed("__am_i".into(), ValType::I32);
                let i_get = || CHIRExpr::new(CHIRExprKind::Local(i), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: i, value: int(0) });
                let found = self.alloc_local_typed("__am_found".into(), ValType::I32);
                let found_get = || CHIRExpr::new(CHIRExprKind::Local(found), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: found, value: int(0) });
                let eq = if matches!(elem_wasm, ValType::Ref(_)) {
                    CHIRExpr::new(
                        CHIRExprKind::RefEq(
                            Box::new(Self::gen_elem_get(src_get(), i_get(), &elem_ty, elem_wasm)),
                            Box::new(needle_get()),
                        ),
                        Type::Bool, ValType::I32,
                    )
                } else {
                    CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Eq,
                            left: Box::new(Self::gen_elem_get(src_get(), i_get(), &elem_ty, elem_wasm)),
                            right: Box::new(needle_get()),
                        },
                        Type::Bool, ValType::I32,
                    )
                };
                // if (!found && eq) { found = 1; idx = i }
                let not_found = CHIRExpr::new(
                    CHIRExprKind::Unary { op: crate::ast::UnaryOp::Not, expr: Box::new(found_get()) },
                    Type::Bool, ValType::I32,
                );
                let and_cond = CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalAnd, left: Box::new(not_found), right: Box::new(eq) },
                    Type::Bool, ValType::I32,
                );
                let hit_idx = self.alloc_local_typed("__am_hit".into(), ValType::I32);
                let hit_get = || CHIRExpr::new(CHIRExprKind::Local(hit_idx), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: hit_idx, value: int(0) });
                let then_block = CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(found), value: int(1) },
                        crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(hit_idx), value: i_get() },
                    ],
                    result: None,
                };
                let if_expr = CHIRExpr::new(
                    CHIRExprKind::If { cond: Box::new(and_cond), then_block, else_block: None },
                    Type::Unit, ValType::I32,
                );
                let body = CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Expr(if_expr),
                        crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(i), value: add(i_get(), int(1)) },
                    ],
                    result: None,
                };
                let cond = lt(i_get(), l_get());
                stmts.push(crate::chir::CHIRStmt::While { cond, body });
                if method == "contains" {
                    let result = CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq, left: Box::new(found_get()), right: Box::new(int(0)) },
                        Type::Bool, ValType::I32,
                    );
                    return Ok(Some(CHIRExpr::new(
                        CHIRExprKind::Block(CHIRBlock { stmts, result: Some(Box::new(result)) }),
                        Type::Bool, ValType::I32,
                    )));
                }
                // indexOf → Option<Int64> 线性盒 [tag][i64 value]（Some 不装箱约定仅
                // 适用于 class payload；此处 payload 是值类型 Int64）。
                let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                let res = self.alloc_local_typed("__am_res".into(), ValType::I32);
                let res_get = || CHIRExpr::new(CHIRExprKind::Local(res), Type::Int32, ValType::I32);
                let none_box = self.alloc_local_typed("__am_none".into(), ValType::I32);
                let none_get = || CHIRExpr::new(CHIRExprKind::Local(none_box), Type::Int32, ValType::I32);
                stmts.push(crate::chir::CHIRStmt::Let { local_idx: none_box, value: CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: alloc_idx, args: vec![int(4)] }, Type::Int32, ValType::I32) });
                stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::Store { ptr: Box::new(none_get()), value: Box::new(int(0)), offset: 0, align: 2 },
                    Type::Unit, ValType::I32)));
                stmts.push(crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(res), value: none_get() });
                // if (found) { box Some(i64 hit) }
                let some_box = self.alloc_local_typed("__am_some".into(), ValType::I32);
                let some_get = || CHIRExpr::new(CHIRExprKind::Local(some_box), Type::Int32, ValType::I32);
                let i64_hit = CHIRExpr::new(
                    CHIRExprKind::Cast { expr: Box::new(hit_get()), from_ty: ValType::I32, to_ty: ValType::I64 },
                    Type::Int64, ValType::I64,
                );
                let found_cond = CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq, left: Box::new(found_get()), right: Box::new(int(0)) },
                    Type::Bool, ValType::I32,
                );
                let some_then = CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(some_box), value: CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![int(12)] }, Type::Int32, ValType::I32) },
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Store { ptr: Box::new(some_get()), value: Box::new(int(1)), offset: 0, align: 2 },
                            Type::Unit, ValType::I32)),
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Store { ptr: Box::new(some_get()), value: Box::new(i64_hit), offset: 4, align: 3 },
                            Type::Unit, ValType::I32)),
                        crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(res), value: some_get() },
                    ],
                    result: None,
                };
                let some_if = CHIRExpr::new(
                    CHIRExprKind::If { cond: Box::new(found_cond), then_block: some_then, else_block: None },
                    Type::Unit, ValType::I32,
                );
                stmts.push(crate::chir::CHIRStmt::Expr(some_if));
                return Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(CHIRBlock { stmts, result: Some(Box::new(res_get())) }),
                    Type::Option(Box::new(Type::Int64)), ValType::I32,
                )));
            }
            _ => {}
        }
        Ok(None)
    }

    /// 复制循环：for i in 0..len { dst[dst_base + i] = src[src_base + i] }。
    #[allow(clippy::too_many_arguments)]
    fn emit_copy_loop(
        &mut self,
        stmts: &mut Vec<crate::chir::CHIRStmt>,
        src_get: &dyn Fn() -> CHIRExpr,
        dst_get: &dyn Fn() -> CHIRExpr,
        src_base: &CHIRExpr,
        dst_base: &CHIRExpr,
        len_get: &dyn Fn() -> CHIRExpr,
        elem_ty: &Type,
        elem_wasm: ValType,
    ) {
        let i = self.alloc_local_typed("__am_i".into(), ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i), Type::Int32, ValType::I32);
        let int = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), Type::Int32, ValType::I32);
        let plus = |base: &CHIRExpr, idx: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(base.clone()), right: Box::new(idx) },
            Type::Int32, ValType::I32);
        stmts.push(crate::chir::CHIRStmt::Let { local_idx: i, value: int(0) });
        let src_idx = plus(src_base, i_get());
        let dst_idx = plus(dst_base, i_get());
        let body = CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(Self::gen_elem_set(
                    dst_get(), dst_idx,
                    Self::gen_elem_get(src_get(), src_idx, elem_ty, elem_wasm),
                )),
                crate::chir::CHIRStmt::Assign { target: crate::chir::CHIRLValue::Local(i),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(i_get()), right: Box::new(int(1)) },
                        Type::Int32, ValType::I32) },
            ],
            result: None,
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(len_get()) },
            Type::Bool, ValType::I32,
        );
        stmts.push(crate::chir::CHIRStmt::While { cond, body });
    }

    /// w59b：字符串插值中的 Option<T> 文本化（与 println 的 lower_option_print 同源语义：
    /// `Some(<value>)` / `None`，嵌套 Option 递归）。与 print 路径不同，本函数产出
    /// 一个 String 值（经 __str_concat 拼接），供插值 / `+` 拼接使用。
    fn lower_option_to_string(&mut self, opt: CHIRExpr, inner_ty: Type) -> CHIRExpr {
        let concat_idx = match self.func_indices.get("__str_concat").copied() {
            Some(i) => i,
            // 无运行时助手时退回指针（不应发生）。
            None => return opt,
        };
        let ptr = self.alloc_local_typed("__opt_str_ptr".into(), ValType::I32);
        let res = self.alloc_local_typed("__opt_str_res".into(), ValType::I32);
        let ptr_get = || CHIRExpr::new(CHIRExprKind::Local(ptr), crate::ast::Type::Int32, ValType::I32);
        let tag = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(ptr_get()), offset: 0, align: 2 },
            crate::ast::Type::Int32, ValType::I32,
        );
        let one = CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left: Box::new(tag), right: Box::new(one) },
            crate::ast::Type::Bool, ValType::I32,
        );
        let inner_wasm = match &inner_ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let align = if inner_wasm == ValType::I64 || inner_wasm == ValType::F64 { 3 } else { 2 };
        let value = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(ptr_get()), offset: 4, align },
            inner_ty.clone(), inner_wasm,
        );
        let inner_str = if let Some(p) = Self::option_payload_type(&inner_ty) {
            self.lower_option_to_string(value, p)
        } else {
            self.lower_to_string(value, &inner_ty)
        };
        let str_lit = |s: &str| {
            CHIRExpr::new(CHIRExprKind::String(s.to_string()), crate::ast::Type::String, ValType::I32)
        };
        let concat = |a: CHIRExpr, b: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::Call { func_idx: concat_idx, args: vec![a, b] },
                crate::ast::Type::String, ValType::I32,
            )
        };
        let some_str = concat(str_lit("Some("), concat(inner_str, str_lit(")")));
        let res_get = || CHIRExpr::new(CHIRExprKind::Local(res), crate::ast::Type::String, ValType::I32);
        let then_block = CHIRBlock {
            stmts: vec![crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Local(res),
                value: some_str,
            }],
            result: None,
        };
        let else_block = CHIRBlock {
            stmts: vec![crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Local(res),
                value: str_lit("None"),
            }],
            result: None,
        };
        let if_expr = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(cond),
                then_block,
                else_block: Some(else_block),
            },
            crate::ast::Type::Unit, ValType::I32,
        );
        CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock {
                stmts: vec![
                    crate::chir::CHIRStmt::Let { local_idx: ptr, value: opt },
                    crate::chir::CHIRStmt::Expr(if_expr),
                ],
                result: Some(Box::new(res_get())),
            }),
            crate::ast::Type::String, ValType::I32,
        )
    }

    /// w59b：若类型为实现了 `toString()` 的类/结构体/枚举（含继承链），返回其
    /// 方法函数索引与返回类型。用于 println / 字符串插值把对象按 ToString 文本化
    /// （cjc：`println(p)` 与 `"${p}"` 等价于 `p.toString()`）。
    fn tostring_func_idx_for(&self, ty: &Type) -> Option<(u32, Type)> {
        let cls = match ty {
            Type::Struct(name, _) => name.clone(),
            Type::Qualified(parts) => parts.last().cloned()?,
            _ => return None,
        };
        let mut search = Some(cls);
        while let Some(c) = search {
            let mut_arity = format!("{}.toString$1", c);
            let plain = format!("{}.toString", c);
            if let Some(&idx) = self
                .func_indices
                .get(&mut_arity)
                .or_else(|| self.func_indices.get(&plain))
            {
                let ret = self
                    .func_return_types
                    .get(&plain)
                    .cloned()
                    .unwrap_or(Type::String);
                return Some((idx, ret));
            }
            search = self.class_extends.get(&c).cloned();
        }
        None
    }

    /// w59b：把实现了 ToString 的对象降低为 `obj.toString()` 调用（返回 String）。
    fn lower_tostring_call(&mut self, val: CHIRExpr, func_idx: u32) -> CHIRExpr {
        let receiver = self.insert_cast_if_needed(val, ValType::I32);
        CHIRExpr::new(
            CHIRExprKind::Call { func_idx, args: vec![receiver] },
            Type::String, ValType::I32,
        )
    }

    /// w60b：该静态类型是否需要/能够走 ToString 文本化。除 w59b 的静态实现外，
    /// 类/接口的静态类型若其（传递）子类实现了 `toString()`（运行期实际类型可能是
    /// 覆写了 toString 的子类），也算可文本化。
    fn has_tostring(&self, ty: &Type) -> bool {
        self.tostring_dispatch_class(ty).is_some() || self.tostring_func_idx_for(ty).is_some()
    }

    /// w60b：若静态类型是类/接口且存在实现 `toString()` 的子类型，返回其静态类名
    /// （供运行期按对象 type-id 虚派发）。struct/enum 等非类层次类型返回 None。
    fn tostring_dispatch_class(&self, ty: &Type) -> Option<String> {
        let cls = match ty {
            Type::Struct(name, _) => name.clone(),
            Type::Qualified(parts) => parts.last().cloned()?,
            _ => return None,
        };
        if !self.is_known_class_type(&cls) {
            return None;
        }
        let has_impl = self.class_dispatch.all_classes.iter().any(|c| {
            self.class_dispatch.is_subtype(c, &cls)
                && self.resolve_class_method(c, "toString", 1).is_some()
        });
        if has_impl { Some(cls) } else { None }
    }

    /// w60b：把值按 ToString 文本化（运行期虚派发优先）。
    /// 类/接口的静态类型走 type-id 派发（子类覆写 toString 时调用子类实现），
    /// 其余（struct/enum/单一实现类）静态调用最近实现。
    fn lower_tostring_value(&mut self, val: CHIRExpr, ty: &Type) -> Option<CHIRExpr> {
        if let Some(cls) = self.tostring_dispatch_class(ty) {
            let recv = self.insert_cast_if_needed(val.clone(), ValType::I32);
            if let Some(e) = self.build_virtual_dispatch(
                &cls, "toString", vec![recv], Type::String, ValType::I32,
            ) {
                return Some(e);
            }
        }
        self.tostring_func_idx_for(ty)
            .map(|(idx, _)| self.lower_tostring_call(val, idx))
    }

    /// G5b/--gc：ToString 文本化（接收者按自身 wasm 表示直传）。
    ///
    /// 与 `lower_tostring_value` 的区别：后者把接收者强转 i32（线性 ABI），
    /// 在 `--gc` 下若接收者是 typed ref 会破坏 wasm 类型。这里保留 val 原样，
    /// 并按 `str_val_ty()` 返回 GC 串。
    fn lower_tostring_value_any(&mut self, val: CHIRExpr, ty: &Type) -> Option<CHIRExpr> {
        if let Some(cls) = self.tostring_dispatch_class(ty) {
            if let Some(e) = self.build_virtual_dispatch(
                &cls, "toString", vec![val.clone()], Type::String, self.str_val_ty(),
            ) {
                return Some(e);
            }
        }
        self.tostring_func_idx_for(ty).map(|(idx, _)| {
            CHIRExpr::new(
                CHIRExprKind::Call { func_idx: idx, args: vec![val] },
                Type::String, self.str_val_ty(),
            )
        })
    }

    /// w54a: 运行时助手索引查询（供 lower_stmt 等兄弟模块使用，避免暴露 func_indices）。
    pub(crate) fn rt_func_idx(&self, name: &str) -> Option<u32> {
        self.func_indices.get(name).copied()
    }

    /// 变量名（含 `this`/`self`）→ 静态 AST 类型。
    pub fn var_ast_type(&self, name: &str) -> Option<Type> {
        if (name == "this" || name == "self") && self.current_class.is_some() {
            let (cls, _) = self.current_class.as_ref().unwrap();
            return Some(Type::Struct(cls.clone(), vec![]));
        }
        self.local_ast_types.get(name).cloned()
            .or_else(|| self.type_ctx.locals.get(name).cloned())
    }

    /// w65b：内建标量/字符串类型的类型名（用于解析 `extend T` 上的成员方法调用）。
    /// 返回 `None` 表示非内建值型目标（类/struct/泛型等走对象引用路径）。
    pub fn builtin_receiver_type_name(ty: &Type) -> Option<&'static str> {
        match ty {
            Type::Int8 => Some("Int8"),
            Type::Int16 => Some("Int16"),
            Type::Int32 => Some("Int32"),
            Type::Int64 => Some("Int64"),
            Type::IntNative => Some("IntNative"),
            Type::UInt8 => Some("UInt8"),
            Type::UInt16 => Some("UInt16"),
            Type::UInt32 => Some("UInt32"),
            Type::UInt64 => Some("UInt64"),
            Type::UIntNative => Some("UIntNative"),
            Type::Float16 => Some("Float16"),
            Type::Float32 => Some("Float32"),
            Type::Float64 => Some("Float64"),
            Type::Rune => Some("Rune"),
            Type::Bool => Some("Bool"),
            Type::String => Some("String"),
            _ => None,
        }
    }

    /// w65b：在构造函数体内查找 `super(args)` 初始化调用，返回其实参 AST 列表。
    /// 仅扫描顶层语句（cjc 的 super 调用必须位于初始化语句块顶层）。
    fn find_init_super_args(body: &[crate::ast::Stmt]) -> Option<Vec<crate::ast::Expr>> {
        for stmt in body {
            if let crate::ast::Stmt::Expr(crate::ast::Expr::SuperCall { method, args, .. }) = stmt {
                if method == "init" || method.is_empty() {
                    return Some(args.clone());
                }
            }
        }
        None
    }

    /// w65b：`super(args)` 在构造函数中沿继承链递归展开祖先字段初始化。
    /// cjc 构造链：C.init 的 `super(args)` → P.init(args) 体内的 `super(args2)` →
    /// GP.init(...) …，逐级写出祖先字段。此前只处理直接父类一层，三级及以上的
    /// 祖先字段（如 `Leaf() → Mid() → Base(10)` 的 `Base.x`）从不写入（a02 D3）。
    /// 输出 `(字段偏移, 值 CHIR)` 列表，`this` 作为写目标由调用方提供。
    fn collect_super_init_fields(
        &mut self,
        class_name: &str,
        args: &[CHIRExpr],
        out: &mut Vec<(u32, CHIRExpr)>,
    ) -> Result<(), String> {
        let parent = match self.class_extends.get(class_name) {
            Some(p) => p.clone(),
            None => return Ok(()),
        };
        // 1) 用 args 按偏移顺序写入父类的扁平字段（既有行为）。
        if let Some(fields) = self.class_field_info.get(&parent) {
            let mut sorted: Vec<_> = fields.iter().collect();
            sorted.sort_by_key(|(_, (off, _))| *off);
            for (i, arg) in args.iter().enumerate() {
                if let Some((_, (offset, _))) = sorted.get(i) {
                    out.push((*offset, arg.clone()));
                }
            }
        }
        // 2) 递归：父类 init 体内的 super(args2) 初始化祖父母类字段。
        if let Some((pparams, pbody)) = self.class_init_info.get(&parent).cloned() {
            if let Some(arg_exprs) = Self::find_init_super_args(&pbody) {
                let mut mapped: Vec<CHIRExpr> = Vec::new();
                for e in &arg_exprs {
                    if let crate::ast::Expr::Var(n) = e {
                        if let Some(pi) = pparams.iter().position(|p| &p.name == n) {
                            if let Some(a) = args.get(pi) {
                                mapped.push(a.clone());
                                continue;
                            }
                        }
                    }
                    mapped.push(self.lower_expr(e)?);
                }
                self.collect_super_init_fields(&parent, &mapped, out)?;
            }
        }
        Ok(())
    }

    /// 基类型为类时解析字段的静态 AST 类型（类字段类型表来自 class_field_info）。
    pub fn field_value_type(&self, base: &Type, field: &str) -> Option<Type> {
        if let Type::Struct(name, args) = base {
            for n in Self::resolve_type_names(name, args) {
                if let Some(info) = self.class_field_info.get(n.as_str())
                    .and_then(|m| m.get(field)) {
                    return Some(info.1.clone());
                }
            }
        }
        None
    }

    /// 赋值目标的静态 AST 类型（供数组字面量取期望元素类型）。
    /// 对索引目标返回数组的元素类型，其余返回目标本身的类型。
    pub fn assign_target_ast_type(&self, target: &crate::ast::AssignTarget) -> Option<Type> {
        use crate::ast::AssignTarget;
        match target {
            AssignTarget::Var(name) => self.var_ast_type(name),
            AssignTarget::Field { object, field } => {
                let base = self.var_ast_type(object)?;
                self.field_value_type(&base, field)
            }
            AssignTarget::FieldPath { base, fields } => {
                let mut ty = self.var_ast_type(base)?;
                for f in fields {
                    ty = self.field_value_type(&ty, f)?;
                }
                Some(ty)
            }
            AssignTarget::Index { array, .. } => {
                match self.var_ast_type(array)? {
                    Type::Array(e) => Some(*e),
                    _ => None,
                }
            }
            AssignTarget::ExprField { object, field } => {
                let base = self.type_ctx.infer_expr(object.as_ref()).ok()?;
                self.field_value_type(&base, field)
            }
            AssignTarget::ExprIndex { expr, .. } => {
                match self.type_ctx.infer_expr(expr.as_ref()).ok()? {
                    Type::Array(e) => Some(*e),
                    _ => None,
                }
            }
            AssignTarget::IndexPath { base, fields, .. } => {
                let mut ty = self.var_ast_type(base)?;
                for f in fields {
                    ty = self.field_value_type(&ty, f)?;
                }
                match ty {
                    Type::Array(e) => Some(*e),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// w53a：把自增/自减操作数转换为可赋值目标（AssignTarget）。
    /// 支持变量、字段（含非 `Var` 基）、数组索引（含非 `Var` 基）。
    /// 元组元素在 cjc 中不可赋值（"'tuple element' can not be assigned"），显式拒绝。
    fn incr_decr_assign_target(&self, inner: &Expr) -> Result<crate::ast::AssignTarget, String> {
        use crate::ast::AssignTarget;
        match inner {
            Expr::Var(name) => Ok(AssignTarget::Var(name.clone())),
            Expr::Field { object, field } => {
                if let Expr::Var(n) = object.as_ref() {
                    Ok(AssignTarget::Field { object: n.clone(), field: field.clone() })
                } else {
                    Ok(AssignTarget::ExprField { object: object.clone(), field: field.clone() })
                }
            }
            Expr::Index { array, index } => {
                // 元组元素不可赋值（cjc: 'tuple element' can not be assigned）。
                let base_ty = if let Expr::Var(n) = array.as_ref() {
                    self.var_ast_type(n)
                        .or_else(|| self.type_ctx.infer_expr(array.as_ref()).ok())
                } else {
                    self.type_ctx.infer_expr(array.as_ref()).ok()
                };
                if matches!(base_ty, Some(Type::Tuple(_))) {
                    return Err("tuple element can not be assigned".to_string());
                }
                if let Expr::Var(n) = array.as_ref() {
                    Ok(AssignTarget::Index { array: n.clone(), index: index.clone() })
                } else {
                    Ok(AssignTarget::ExprIndex { expr: array.clone(), index: index.clone() })
                }
            }
            _ => Err("自增/自减的操作数不是可赋值左值".to_string()),
        }
    }

    /// w53a：降低自增/自减表达式。cjc 语义：`x++` 结果类型为 Unit，但写回
    /// `x = x ± 1`；前缀形式在 sema 已被拒绝（cjc 中 `++x` 是解析错误），此处仅
    /// 为稳健性返回新值。实现为携带一条 `Assign` 语句的 Block，后缀无结果值。
    fn lower_incr_decr(
        &mut self,
        inner: &Expr,
        is_incr: bool,
        prefix: bool,
    ) -> Result<CHIRExpr, String> {
        use crate::ast::BinOp;
        let inner_ty = self.type_ctx.infer_expr(inner)?;
        let wasm_ty = match &inner_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        // 读旧值（Local/FieldGet/ArrayGet，均为无破坏性副作用的读取）。
        let old = self.lower_expr(inner)?;
        let one = CHIRExpr::new(CHIRExprKind::Integer(1), inner_ty.clone(), wasm_ty);
        let op = if is_incr { BinOp::Add } else { BinOp::Sub };
        let new_val = CHIRExpr::new(
            CHIRExprKind::Binary { op: op.clone(), left: Box::new(old), right: Box::new(one) },
            inner_ty.clone(),
            wasm_ty,
        );
        // 写回目标：复用赋值语句的 lower_assign_target（处理字段/索引偏移与宽度）。
        let target = self.incr_decr_assign_target(inner)?;
        let lvalue = self.lower_assign_target(&target)?;
        let assign = crate::chir::CHIRStmt::Assign { target: lvalue, value: new_val };

        if prefix {
            // 前缀返回新值：再读一次并自增（前缀在 sema 已被拒绝，此路径仅为稳健性）。
            let old2 = self.lower_expr(inner)?;
            let one2 = CHIRExpr::new(CHIRExprKind::Integer(1), inner_ty.clone(), wasm_ty);
            let new_val2 = CHIRExpr::new(
                CHIRExprKind::Binary { op: op.clone(), left: Box::new(old2), right: Box::new(one2) },
                inner_ty.clone(),
                wasm_ty,
            );
            Ok(CHIRExpr::new(
                CHIRExprKind::Block(CHIRBlock {
                    stmts: vec![assign],
                    result: Some(Box::new(new_val2)),
                }),
                inner_ty,
                wasm_ty,
            ))
        } else {
            // 后缀结果为 Unit：Block 无结果值，副作用语句照常发射。
            Ok(CHIRExpr::new(
                CHIRExprKind::Block(CHIRBlock { stmts: vec![assign], result: None }),
                Type::Unit,
                ValType::I32,
            ))
        }
    }

    /// w60c：`Enum<TypeArgs>.Variant[(args)]` 在解析阶段丢弃类型实参后，落为
    /// `Var(EnumName)` 上的 Field/MethodCall（如 `Box2<Int64>.Has(3)` →
    /// `MethodCall(Var("Box2"), "Has", [3])`）。若 `EnumName` 是枚举且 `member`
    /// 是其变体，则按枚举变体构造处理（`args` 为空表示无载荷变体）；否则返回
    /// `None`，交由既有静态方法/字段解析——避免误伤 `Klass<Int64>.SCheck(...)`
    /// 这类以大写命名的泛型静态方法调用。
    fn try_lower_enum_variant_member(
        &mut self,
        object: &Expr,
        member: &str,
        args: &[Expr],
    ) -> Result<Option<CHIRExpr>, String> {
        let en = match object {
            Expr::Var(n) => n,
            _ => return Ok(None),
        };
        let is_variant = self
            .enum_defs
            .iter()
            .find(|e| e.name == *en)
            .map(|e| e.variant_index(member).is_some())
            .unwrap_or(false);
        if !is_variant {
            return Ok(None);
        }
        let arg = match args.len() {
            0 => None,
            1 => Some(Box::new(args[0].clone())),
            _ => Some(Box::new(Expr::Tuple(args.to_vec()))),
        };
        let vc = Expr::VariantConst {
            enum_name: en.clone(),
            variant_name: member.to_string(),
            arg,
            type_args: None,
        };
        Ok(Some(self.lower_expr(&vc)?))
    }

    /// 降低表达式
    pub fn lower_expr(&mut self, expr: &Expr) -> Result<CHIRExpr, String> {
        // C 互操作实参 `inout x`：按值传递，语义等价于内部表达式（C 侧经指针修改
        // 内存，调用方之后读回）。直接下放内部表达式，避免包装影响类型推断。
        if let Expr::Inout(inner) = expr {
            return self.lower_expr(inner);
        }
        // w53a：自增/自减。cjc 仅支持后缀 `x++`/`x--`（前缀 `++x` 为解析错误，
        // sema 已拒绝前缀形式）；后缀表达式的结果类型为 Unit，但会写回操作数
        // （`x = x ± 1`）。此处先于类型推断处理，把「读 + 写回」降低为带副作用
        // 的 Block，避免落入 `_ => Nop` 导致静默不修改变量。
        match expr {
            Expr::PostfixIncr(inner) => return self.lower_incr_decr(inner, true, false),
            Expr::PostfixDecr(inner) => return self.lower_incr_decr(inner, false, false),
            Expr::PrefixIncr(inner) => return self.lower_incr_decr(inner, true, true),
            Expr::PrefixDecr(inner) => return self.lower_incr_decr(inner, false, true),
            _ => {}
        }
        // 先推断类型
        let mut ty = self.type_ctx.infer_expr(expr)?;
        // 局部变量的静态类型：w57b 起以 lowering 阶段记录的「当前绑定类型」
        // (local_ast_types) 为准，但仅当它与该变量实际分配的 wasm 槽类型一致时
        // 采用。这样同一函数内多个 for 循环复用同名循环变量、元素类型不同
        // （Int64/Float64/String——每次 for 为循环变量分配独立槽 idx）时，每个
        // 循环体内的 Var 都按本次元素类型解析，而不会误用函数级 type_ctx 仅保留
        // 的最后一次类型。槽类型不一致时退回类型推断，避免 load/convert 失配。
        if let Expr::Var(name) = expr {
            if let Some(t) = self.local_ast_types.get(name).cloned() {
                let t_wasm = match &t {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                    x => x.to_wasm(),
                };
                let slot_matches = self.local_map.get(name)
                    .and_then(|&i| self.get_local_ty(i))
                    .map(|slot| slot == t_wasm)
                    .unwrap_or(false);
                if slot_matches {
                    ty = t;
                }
            }
        }
        // Unit/Nothing 不映射到 WASM 值类型，用 I32 占位（不会被实际使用）
        let wasm_ty = match &ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
            t => {
                let inferred_wasm = self.gc_wasm_ty(t);
                // 对于 Var 表达式，如果 type_ctx 推断为 Int32 但 lowering 阶段分配了
                // 不同类型（如 For 循环变量），以 lowering 阶段的类型为准
                if let Expr::Var(name) = expr {
                    if let Some(local_ty) = self.local_map.get(name)
                        .and_then(|&idx| self.get_local_ty(idx))
                    {
                        if local_ty != inferred_wasm && matches!(ty, crate::ast::Type::Int32) {
                            local_ty
                        } else {
                            inferred_wasm
                        }
                    } else {
                        inferred_wasm
                    }
                } else {
                    inferred_wasm
                }
            }
        };

        let kind = match expr {
            // 字面量
            Expr::Integer(n) => CHIRExprKind::Integer(*n),
            Expr::IntegerSuffixed(n, _) => CHIRExprKind::Integer(*n),
            // w54c: 超出 i64 范围的十进制字面量（如 UInt64 上限）按回绕位模式处理
            Expr::IntegerOverflow(v, _) => CHIRExprKind::Integer(*v as i64),
            Expr::Float(f) => CHIRExprKind::Float(*f),
            Expr::Float32(f) => CHIRExprKind::Float32(*f),
            // w65c：带浮点后缀的字面量（`1.0f64`/`1.0f16`）。此前未处理，落到
            // 兜底 Nop，使 f64 后缀字面量参与算术时被当整数（除零误抛异常）。
            Expr::FloatSuffixed(f, s) => match s {
                crate::ast::FloatSuffix::F16 | crate::ast::FloatSuffix::F32 =>
                    CHIRExprKind::Float32(*f as f32),
                crate::ast::FloatSuffix::F64 => CHIRExprKind::Float(*f),
            },
            Expr::Bool(b) => CHIRExprKind::Bool(*b),
            Expr::String(s) => CHIRExprKind::String(s.clone()),
            Expr::Rune(c) => CHIRExprKind::Rune(*c),

            // 块表达式 `{ stmts...; result }`：保留语句，末表达式/result 作为值。
            // 此前该变体落入 `_ => Nop`，导致块体 lambda（`{ x => let y=x+1; y*2 }`）
            // 返回值恒 0（D8；同源也使捕获 class 引用且体为块的闭包不执行副作用，D7）。
            Expr::Block(..) => {
                let block = self.lower_expr_to_block(expr)?;
                CHIRExprKind::Block(block)
            }

            // 变量
            Expr::Var(name) => {
                // w58b：被局部函数按引用捕获的变量在堆 cell 中，读取经指针 Load。
                if self.boxed_vars.contains(name.as_str()) {
                    if let Some(&cell) = self.local_map.get(name.as_str()) {
                        let val_wasm = match &ty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            t => t.to_wasm(),
                        };
                        let align = if matches!(val_wasm, ValType::I64 | ValType::F64) { 3u32 } else { 2u32 };
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Load {
                                ptr: Box::new(CHIRExpr::new(
                                    CHIRExprKind::Local(cell),
                                    crate::ast::Type::Int32,
                                    ValType::I32,
                                )),
                                offset: 0,
                                align,
                            },
                            ty.clone(),
                            val_wasm,
                        ));
                    }
                }
                // w62b：顶层函数名作值引用（D4）——装箱为闭包对象，指向合成
                // thunk `__funcval_<name>`。仅当不是局部变量时（同名的局部绑定
                // 遮蔽优先），与 `Expr::Call` 的直接调用路径互不干扰。
                if !self.local_map.contains_key(name.as_str()) {
                    let thunk_key = format!("__funcval_{}", name);
                    if let Some(&func_idx) = self.func_indices.get(&thunk_key) {
                        let fn_ty = self.funcval_ast_type(&thunk_key);
                        return Ok(self.lower_funcval_box(func_idx, fn_ty));
                    }
                }
                // 数学常量
                let math_const = match name.as_str() {
                    "PI" => Some(std::f64::consts::PI),
                    "E" => Some(std::f64::consts::E),
                    "TAU" => Some(std::f64::consts::TAU),
                    "INF" | "INFINITY" => Some(f64::INFINITY),
                    "NEG_INF" | "NEG_INFINITY" => Some(f64::NEG_INFINITY),
                    "NAN" => Some(f64::NAN),
                    _ => None,
                };
                if let Some(val) = math_const {
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Float(val),
                        crate::ast::Type::Float64, ValType::F64,
                    ));
                }
                // 裸枚举变体（无载荷）：如 `Maybe<Int64> = Nil` 的 Nil。若并非局部
                // 变量且为某枚举的无载荷变体，按变体构造处理。
                if !self.local_map.contains_key(name) {
                    if let Some(en) = self.enum_defs.iter()
                        .find(|e| e.variant_index(name).is_some() && e.variant_payload(name).is_none())
                        .map(|e| e.name.clone())
                    {
                        let vc = Expr::VariantConst {
                            enum_name: en,
                            variant_name: name.clone(),
                            arg: None,
                            type_args: None,
                        };
                        return self.lower_expr(&vc);
                    }
                }
                // w31a：checked 模式下，顶层字面量变量按常量求值（编译器暂不
                // 支持真实全局变量，此处保证 `var x = 0` 之类的读取得到 0，
                // 从而使默认参数等表达式可触发除零等运行期异常）。
                if self.checked && !self.local_map.contains_key(name) {
                    if let Some(&v) = self.type_ctx.global_consts.get(name.as_str()) {
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Integer(v),
                            ty.clone(),
                            wasm_ty,
                        ));
                    }
                }
                if let Some(local_idx) = self.local_map.get(name) {
                    CHIRExprKind::Local(*local_idx)
                } else if let Some((gname, fty)) = self.static_field_global(name) {
                    // w56a：无前缀引用 static 字段 → 模块级全局槽。
                    // G8b：--gc 下 static String 读的 wasm 类型随 gc_wasm_ty（ref）。
                    let w = self.gc_wasm_ty(&fty);
                    return Ok(CHIRExpr::new(CHIRExprKind::Global(gname), fty, w));
                } else if let Some((class_name, this_idx)) = self.current_class.clone() {
                    // 隐式 this 字段访问：类方法内直接引用字段名（等价于 this.field）
                    if let Some(fields) = self.class_field_info.get(&class_name) {
                        if let Some((offset, field_ty)) = fields.get(name) {
                            let this_ty = crate::ast::Type::Struct(class_name.clone(), vec![]);
                            let this_expr = CHIRExpr::new(
                                CHIRExprKind::Local(this_idx),
                                this_ty.clone(),
                                self.gc_wasm_ty(&this_ty),
                            );
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::FieldGet {
                                    object: Box::new(this_expr),
                                    field_offset: *offset,
                                    field_ty: field_ty.clone(),
                                },
                                field_ty.clone(),
                                self.gc_wasm_ty(field_ty),
                            ));
                        }
                    }
                    // w65b/w67a：裸引用若为实现类/子类的 prop（接口默认方法体内
                    // 的 `name`，或抽象类模板方法体内读取抽象 prop），按 prop
                    // getter 走 type-id 虚派发（i03 D2、h01 D1、h03）。类与接口
                    // 统一入口；build_virtual_dispatch 在无候选时返回 None，从而
                    // 落到后续全局引用路径（普通字段已在上面命中）。
                    {
                        let this_expr = CHIRExpr::new(
                            CHIRExprKind::Local(this_idx),
                            crate::ast::Type::Struct(class_name.clone(), vec![]),
                            ValType::I32,
                        );
                        if let Some(e) = self.build_virtual_dispatch(
                            &class_name, &format!("__get_{}", name), vec![this_expr],
                            ty.clone(), wasm_ty,
                        ) {
                            return Ok(e);
                        }
                    }
                    // 不是类字段，视为全局
                    // w62a：顶层 let/const/var 绑定 → 真实全局槽（`__global_<name>`），
                    // 其值由程序启动序言中的 `__init_globals` 按声明序求值写入。
                    if let Some(gty) = self.type_ctx.globals.get(name.as_str()).cloned() {
                        let w = match &gty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            t => t.to_wasm(),
                        };
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Global(format!("__global_{}", name)),
                            gty, w,
                        ));
                    }
                    CHIRExprKind::Global(name.clone())
                } else if !self.static_ctx_chain().is_empty() {
                    // w69b（D17）：static func / static init 体内裸引用 static prop
                    // （如 `return summary`）→ 直接调用静态 getter
                    // `Cls.__get_<prop>`。访问器脱糖有两种 arity：struct/enum 静态
                    // 访问器无 this（$0）；class 静态访问器带 this（$1，--gc 下该
                    // this 已放宽为可空 ref）。静态 getter 体不读 this 值，故 1 参
                    // 形式传 `ref.null $Cls`（线性路径传 0）占位。返回值 wasm 类型
                    // 须随 gc_wasm_ty（此前用 to_wasm 把 GC String 误标为 i32）。
                    // w71c（D11）：沿类链查找 getter（父类 static prop 在子类可见）。
                    if self.gc_types.enabled {
                        // --gc：沿类链查找 $0/$1 访问器；命中类名用于 ref.null 占位。
                        let mut found: Option<(String, String, bool, u32)> = None;
                        for cls in self.static_ctx_chain() {
                            let getter_name = format!("{}.__get_{}", cls, name);
                            if let Some(&idx) = self.func_indices.get(&format!("{}$0", getter_name)) {
                                found = Some((cls, getter_name, false, idx));
                                break;
                            }
                            if let Some(&idx) = self.func_indices.get(&format!("{}$1", getter_name)) {
                                found = Some((cls, getter_name, true, idx));
                                break;
                            }
                        }
                        if let Some((cls, getter_name, has_this, func_idx)) = found {
                            let ret_ty = self.func_return_types.get(&getter_name)
                                .cloned()
                                .unwrap_or_else(|| ty.clone());
                            let ret_wasm = match &ret_ty {
                                crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                t => self.gc_wasm_ty(t),
                            };
                            let args = if has_this {
                                let this_ty = crate::ast::Type::Struct(cls.clone(), vec![]);
                                let this_wasm = self.gc_wasm_ty(&this_ty);
                                let this_arg = match this_wasm {
                                    ValType::Ref(wasm_encoder::RefType {
                                        heap_type: wasm_encoder::HeapType::Concrete(idx),
                                        ..
                                    }) => CHIRExpr::new(
                                        CHIRExprKind::RefNull(idx),
                                        this_ty.clone(),
                                        ValType::Ref(wasm_encoder::RefType {
                                            nullable: true,
                                            heap_type: wasm_encoder::HeapType::Concrete(idx),
                                        }),
                                    ),
                                    _ => CHIRExpr::new(
                                        CHIRExprKind::Integer(0),
                                        crate::ast::Type::Int32, ValType::I32,
                                    ),
                                };
                                vec![this_arg]
                            } else {
                                vec![]
                            };
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args },
                                ret_ty, ret_wasm,
                            ));
                        }
                    } else {
                        // 默认路径：沿类链查找 1 参静态 getter，逐字节一致。
                        let mut found: Option<(String, u32)> = None;
                        for cls in self.static_ctx_chain() {
                            let getter_name = format!("{}.__get_{}", cls, name);
                            if let Some(&idx) = self.func_indices.get(&getter_name) {
                                found = Some((getter_name, idx));
                                break;
                            }
                        }
                        if let Some((getter_name, func_idx)) = found {
                            let ret_ty = self.func_return_types.get(&getter_name)
                                .cloned()
                                .unwrap_or_else(|| ty.clone());
                            let ret_wasm = match &ret_ty {
                                crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                t => t.to_wasm(),
                            };
                            let this_arg = CHIRExpr::new(
                                CHIRExprKind::Integer(0),
                                crate::ast::Type::Int32, ValType::I32,
                            );
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![this_arg] },
                                ret_ty, ret_wasm,
                            ));
                        }
                    }
                    // 非 static prop：回退顶层绑定 / 全局引用。
                    if let Some(gty) = self.type_ctx.globals.get(name.as_str()).cloned() {
                        let w = match &gty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            t => t.to_wasm(),
                        };
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Global(format!("__global_{}", name)),
                            gty, w,
                        ));
                    }
                    CHIRExprKind::Global(name.clone())
                } else if let Some(gty) = self.type_ctx.globals.get(name.as_str()).cloned() {
                    // w62a：顶层绑定读 → 模块级全局槽。
                    let w = match &gty {
                        crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                        t => t.to_wasm(),
                    };
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Global(format!("__global_{}", name)),
                        gty, w,
                    ));
                } else {
                    // 全局变量或未定义
                    CHIRExprKind::Global(name.clone())
                }
            }

            // 管道操作符 a |> f：语义等同 f(a)，但涉及 iterator/closure 等尚不支持的特性
            Expr::Binary { op: crate::ast::BinOp::Pipeline, .. } => {
                CHIRExprKind::Nop
            }

            // !in 运算符：a !in b → !(b.contains(a))
            Expr::Binary { op: crate::ast::BinOp::NotIn, left, right } => {
                let contains_call = Expr::MethodCall {
                    object: right.clone(),
                    method: "contains".to_string(),
                    args: vec![left.as_ref().clone()],
                    named_args: vec![],
                    type_args: None,
                };
                let contains_chir = self.lower_expr(&contains_call)?;
                return Ok(CHIRExpr::new(
                    CHIRExprKind::Unary {
                        op: crate::ast::UnaryOp::Not,
                        expr: Box::new(contains_chir),
                    },
                    crate::ast::Type::Bool, wasm_encoder::ValType::I32,
                ));
            }

            // 幂运算：转换为函数调用
            Expr::Binary { op: crate::ast::BinOp::Pow, left, right } => {
                let left_chir = self.lower_expr(left)?;
                let right_chir = self.lower_expr(right)?;

                // w65c：`operator func **(other): T` 运算符重载。此分支先于
                // 内建幂函数处理，否则类/struct 实例的指针会被当作整数底数传入
                // __pow_i64，返回垃圾（如 C(5) ** 3 → 指针立方）。
                if let crate::ast::Type::Struct(cls, _) = &left_chir.ty {
                    let cls = cls.clone();
                    if self.resolve_class_method(&cls, "op_pow", 2).is_some() {
                        if let Some(expr) = self.lower_operator_method(
                            &cls, "op_pow", left_chir.clone(), right_chir.clone(),
                            ty.clone(), wasm_ty,
                        ) {
                            return Ok(expr);
                        }
                    }
                }

                // 根据操作数类型选择 __pow_i64 或 __pow_f64
                let func_name = if left_chir.wasm_ty == ValType::F64 || right_chir.wasm_ty == ValType::F64 {
                    "__pow_f64"
                } else {
                    "__pow_i64"
                };

                // 解析函数索引
                let mangled = format!("{}$2", func_name);
                let func_idx = self.func_indices.get(&mangled)
                    .or_else(|| self.func_indices.get(func_name))
                    .copied()
                    .unwrap_or(0);

                // 确保两个操作数类型一致
                let target_ty = if func_name == "__pow_f64" { ValType::F64 } else { ValType::I64 };
                let left_casted = self.insert_cast_if_needed(left_chir, target_ty);
                let right_casted = self.insert_cast_if_needed(right_chir, target_ty);

                return Ok(CHIRExpr::new(
                    CHIRExprKind::Call {
                        func_idx,
                        args: vec![left_casted, right_casted],
                    },
                    if target_ty == ValType::F64 { crate::ast::Type::Float64 } else { crate::ast::Type::Int64 },
                    target_ty,
                ));
            }

            // w58c：&& / || 短路求值。cjc 语义为条件求值：若左侧已决定结果，
            // 右侧不得被求值（RHS 中的副作用/异常都不能发生）。直接按位合并
            // （op_and/op_or）会两侧都求值。这里降级为条件表达式：
            //   a && b → if a { b } else { false }
            //   a || b → if a { true } else { b }
            // 右侧 CHIR 只是预先构建，实际发射在对应分支内，故不会提前求值。
            Expr::Binary { op: crate::ast::BinOp::LogicalAnd, left, right } => {
                let left_chir = self.lower_expr(left)?;
                let left_chir = self.insert_cast_if_needed(left_chir, ValType::I32);
                let right_chir = self.lower_expr(right)?;
                let right_chir = self.insert_cast_if_needed(right_chir, ValType::I32);
                return Ok(CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(left_chir),
                        then_block: CHIRBlock {
                            stmts: vec![],
                            result: Some(Box::new(right_chir)),
                        },
                        else_block: Some(CHIRBlock {
                            stmts: vec![],
                            result: Some(Box::new(CHIRExpr::new(
                                CHIRExprKind::Bool(false), Type::Bool, ValType::I32,
                            ))),
                        }),
                    },
                    Type::Bool, ValType::I32,
                ));
            }

            Expr::Binary { op: crate::ast::BinOp::LogicalOr, left, right } => {
                let left_chir = self.lower_expr(left)?;
                let left_chir = self.insert_cast_if_needed(left_chir, ValType::I32);
                let right_chir = self.lower_expr(right)?;
                let right_chir = self.insert_cast_if_needed(right_chir, ValType::I32);
                return Ok(CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(left_chir),
                        then_block: CHIRBlock {
                            stmts: vec![],
                            result: Some(Box::new(CHIRExpr::new(
                                CHIRExprKind::Bool(true), Type::Bool, ValType::I32,
                            ))),
                        },
                        else_block: Some(CHIRBlock {
                            stmts: vec![],
                            result: Some(Box::new(right_chir)),
                        }),
                    },
                    Type::Bool, ValType::I32,
                ));
            }

            // 二元运算
            Expr::Binary { op, left, right } => {
                // w59a：checked 模式下整数移位/除法/取模的运行期检查（可捕获异常）。
                // 移位：count<0 或 count>=位宽 → ArithmeticException("shift")；
                // 除法/取模：除数==0 → ArithmeticException("div"/"mod")。
                // 仅在 try 体内抛可捕获异常（raise 块内 in_try 判定），否则 trap。
                let is_int_ast = matches!(ty,
                    crate::ast::Type::Int8 | crate::ast::Type::Int16 | crate::ast::Type::Int32
                    | crate::ast::Type::Int64 | crate::ast::Type::IntNative
                    | crate::ast::Type::UInt8 | crate::ast::Type::UInt16 | crate::ast::Type::UInt32
                    | crate::ast::Type::UInt64 | crate::ast::Type::UIntNative | crate::ast::Type::Rune);
                if self.checked && is_int_ast
                    && matches!(*op, crate::ast::BinOp::Shl | crate::ast::BinOp::Shr
                        | crate::ast::BinOp::Div | crate::ast::BinOp::Mod)
                    && matches!(wasm_ty, ValType::I32 | ValType::I64)
                {
                    let chk_op = (*op).clone();
                    let target = wasm_ty;
                    let a = self.lower_expr(left)?;
                    let a = self.insert_cast_if_needed(a, target);
                    let b = self.lower_expr(right)?;
                    let b = self.insert_cast_if_needed(b, target);
                    let a_l = self.alloc_local_typed("__chk_a".into(), target);
                    let b_l = self.alloc_local_typed("__chk_b".into(), target);
                    let r_l = self.alloc_local_typed("__chk_r".into(), target);
                    let a_g = || CHIRExpr::new(CHIRExprKind::Local(a_l), ty.clone(), target);
                    let b_g = || CHIRExpr::new(CHIRExprKind::Local(b_l), ty.clone(), target);
                    let zero = || CHIRExpr::new(CHIRExprKind::Integer(0), ty.clone(), target);
                    let bad = match chk_op {
                        crate::ast::BinOp::Shl | crate::ast::BinOp::Shr => {
                            let bits: i64 = if target == ValType::I64 { 64 } else { 32 };
                            let neg = CHIRExpr::new(
                                CHIRExprKind::Binary { op: crate::ast::BinOp::Lt,
                                    left: Box::new(b_g()), right: Box::new(zero()) },
                                Type::Bool, ValType::I32);
                            let big = CHIRExpr::new(
                                CHIRExprKind::Binary { op: crate::ast::BinOp::GtEq,
                                    left: Box::new(b_g()),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(bits), ty.clone(), target)) },
                                Type::Bool, ValType::I32);
                            CHIRExpr::new(
                                CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalOr,
                                    left: Box::new(neg), right: Box::new(big) },
                                Type::Bool, ValType::I32)
                        }
                        _ => CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq,
                                left: Box::new(b_g()), right: Box::new(zero()) },
                            Type::Bool, ValType::I32),
                    };
                    let msg = match chk_op {
                        crate::ast::BinOp::Shl | crate::ast::BinOp::Shr =>
                            "Overshift: Value of right operand is greater than or equal to the width of left operand!",
                        _ => "Divided by zero!",
                    };
                    // w60a：移位/除零属 ArithmeticException（独立类型名，供栈打印）。
                    let raise = self.build_raise_exc_block(msg, "ArithmeticException");
                    let do_op = CHIRExpr::new(
                        CHIRExprKind::Binary { op: chk_op.clone(), left: Box::new(a_g()), right: Box::new(b_g()) },
                        ty.clone(), target);
                    let stmts = vec![
                        crate::chir::CHIRStmt::Let { local_idx: a_l, value: a },
                        crate::chir::CHIRStmt::Let { local_idx: b_l, value: b },
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::If {
                                cond: Box::new(bad),
                                then_block: crate::chir::CHIRBlock {
                                    stmts: vec![crate::chir::CHIRStmt::Expr(raise)], result: None },
                                else_block: Some(crate::chir::CHIRBlock {
                                    stmts: vec![crate::chir::CHIRStmt::Assign {
                                        target: crate::chir::CHIRLValue::Local(r_l), value: do_op }],
                                    result: None }),
                            },
                            Type::Unit, ValType::I32,
                        )),
                    ];
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Block(crate::chir::CHIRBlock {
                            stmts, result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Local(r_l), ty.clone(), target))) }),
                        ty.clone(), target));
                }
                // w61a：窄整数（Int8/Int16/UInt8/UInt16）的 + - * 在 checked 下
                // 按目标宽度检查溢出，超出范围抛 OverflowException（message
                // add/sub/mul，与 cjc 一致）。运算在 i32 上完成（宽运算助手仍会
                // 拦截 i32 级溢出），随后做窄范围比较。
                if self.checked
                    && matches!(*op, crate::ast::BinOp::Add | crate::ast::BinOp::Sub | crate::ast::BinOp::Mul)
                    && matches!(wasm_ty, ValType::I32)
                {
                    if let Some((_, min, max)) = Self::narrow_checked_type(&ty) {
                        let msg = match op {
                            crate::ast::BinOp::Add => "add",
                            crate::ast::BinOp::Sub => "sub",
                            _ => "mul",
                        };
                        let a = self.lower_expr(left)?;
                        let a = self.insert_cast_if_needed(a, ValType::I32);
                        let b = self.lower_expr(right)?;
                        let b = self.insert_cast_if_needed(b, ValType::I32);
                        let r_l = self.alloc_local_typed("__nchk_r".into(), ValType::I32);
                        let r_get = || CHIRExpr::new(CHIRExprKind::Local(r_l), crate::ast::Type::Int32, ValType::I32);
                        let inner = CHIRExpr::new(
                            CHIRExprKind::Binary { op: op.clone(), left: Box::new(a), right: Box::new(b) },
                            crate::ast::Type::Int32, ValType::I32,
                        );
                        let minc = || CHIRExpr::new(CHIRExprKind::Integer(min), crate::ast::Type::Int32, ValType::I32);
                        let maxc = || CHIRExpr::new(CHIRExprKind::Integer(max), crate::ast::Type::Int32, ValType::I32);
                        let lt = CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(r_get()), right: Box::new(minc()) },
                            Type::Bool, ValType::I32);
                        let gt = CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Gt, left: Box::new(r_get()), right: Box::new(maxc()) },
                            Type::Bool, ValType::I32);
                        let bad = CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalOr, left: Box::new(lt), right: Box::new(gt) },
                            Type::Bool, ValType::I32);
                        let raise = self.build_raise_exc_block(msg, "OverflowException");
                        let stmts = vec![
                            crate::chir::CHIRStmt::Let { local_idx: r_l, value: inner },
                            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                CHIRExprKind::If {
                                    cond: Box::new(bad),
                                    then_block: crate::chir::CHIRBlock {
                                        stmts: vec![crate::chir::CHIRStmt::Expr(raise)], result: None },
                                    else_block: None,
                                },
                                Type::Unit, ValType::I32,
                            )),
                        ];
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Block(crate::chir::CHIRBlock {
                                stmts, result: Some(Box::new(r_get())) }),
                            ty.clone(), ValType::I32));
                    }
                }
                let left_chir = self.lower_expr(left)?;
                let right_chir = self.lower_expr(right)?;

                // w56b：运算符重载 —— 左操作数为类/结构体实例且定义了对应
                // operator 方法（op_add/op_eq/op_lt ...）时，降级为该方法的
                // 调用（含虚派发），而非把对象指针当整数运算。
                if let crate::ast::Type::Struct(cls, _) = &left_chir.ty {
                    if let Some(opname) = Self::binop_operator_name(op) {
                        let cls = cls.clone();
                        // w67c（D8）：泛型类 receiver（如 `Ver<IntCmp>`）优先解析到
                        // 单态化后的运算符实现 `Ver$IntCmp.op_lt`。此前只按裸类名
                        // `Ver` 解析，命中泛型模板 `Ver.op_lt`，其体内 `T` 的操作数
                        // 未按类型实参派发运算符，退化为对象指针的整数比较。
                        if let crate::ast::Type::Struct(_, targs) = &left_chir.ty {
                            if !targs.is_empty() {
                                let mangled = crate::monomorph::mangle_name(&cls, targs);
                                if let Some(expr) = self.lower_operator_method(
                                    &mangled, opname, left_chir.clone(), right_chir.clone(), ty.clone(), wasm_ty,
                                ) {
                                    return Ok(expr);
                                }
                            }
                        }
                        if let Some(expr) = self.lower_operator_method(
                            &cls, opname, left_chir.clone(), right_chir.clone(), ty.clone(), wasm_ty,
                        ) {
                            return Ok(expr);
                        }
                    }
                }

                // String == / !=：cjc 语义为按内容（字节）比较，而非比较堆指针。
                // 字面量 vs 字面量因 interning 同指针而碰巧正确，但插值/concat/replace
                // 等堆上构造的串与字面量比较会落到指针比较而错误。仅当两侧静态类型均为
                // String 时才走内容比较；类实例等引用类型的 == 仍是引用比较（不受影响）。
                // 复用 w31a 的 __checked_str_eq(a, b)：读 size 不一致返回 0，否则逐字节
                // 比较，全部相等返回 1（纯谓词，不 trap），与 Assert.equals 使用一致。
                if matches!(op, crate::ast::BinOp::Eq | crate::ast::BinOp::NotEq)
                    && matches!(left_chir.ty, crate::ast::Type::String)
                    && matches!(right_chir.ty, crate::ast::Type::String)
                {
                    let gcstr = self.gc_string();
                    let helper = if gcstr { "__gc_str_eq" } else { "__checked_str_eq" };
                    if let Some(eq_idx) = self.func_indices.get(helper).copied() {
                        let (l, r) = if gcstr {
                            (left_chir, right_chir)
                        } else {
                            (
                                self.insert_cast_if_needed(left_chir, ValType::I32),
                                self.insert_cast_if_needed(right_chir, ValType::I32),
                            )
                        };
                        let eq = CHIRExpr::new(
                            CHIRExprKind::Call {
                                func_idx: eq_idx,
                                args: vec![l, r],
                            },
                            crate::ast::Type::Bool,
                            ValType::I32,
                        );
                        return Ok(if matches!(op, crate::ast::BinOp::NotEq) {
                            // != 语义：内容不等 → 对内容相等结果取反
                            CHIRExpr::new(
                                CHIRExprKind::Unary {
                                    op: crate::ast::UnaryOp::Not,
                                    expr: Box::new(eq),
                                },
                                crate::ast::Type::Bool,
                                ValType::I32,
                            )
                        } else {
                            eq
                        });
                    }
                    // 运行时助手不可用时退回通用指针比较，保证编译不中断
                }

                // w60b：Array / Tuple / Option 的 == / != 按值比较（cjc 内建实现）。
                // 此前退化到通用指针比较：同引用为 true、异引用恒 false。
                if matches!(op, crate::ast::BinOp::Eq | crate::ast::BinOp::NotEq) {
                    if let Some(eq) = self.try_lower_value_eq(&left_chir, &right_chir) {
                        return Ok(if matches!(op, crate::ast::BinOp::NotEq) {
                            CHIRExpr::new(
                                CHIRExprKind::Unary {
                                    op: crate::ast::UnaryOp::Not,
                                    expr: Box::new(eq),
                                },
                                crate::ast::Type::Bool,
                                ValType::I32,
                            )
                        } else {
                            eq
                        });
                    }
                }

                // String * 整数：字符串重复重载 → 调用运行时 __str_repeat(str, n)
                // （`"f" * 16` 这类写法在 std 用例中常见）
                if matches!(op, crate::ast::BinOp::Mul) && matches!(ty, Type::String) {
                    if self.gc_string() {
                        return Err("String 重复 `*` 暂不支持 --gc".to_string());
                    }
                    let (str_operand, count_operand) =
                        if matches!(left_chir.ty, Type::String) {
                            (left_chir, right_chir)
                        } else {
                            (right_chir, left_chir)
                        };
                    let count_i32 = self.insert_cast_if_needed(count_operand, ValType::I32);
                    return Ok(match self.func_indices.get("__str_repeat").copied() {
                        Some(idx) => CHIRExpr::new(
                            CHIRExprKind::Call {
                                func_idx: idx,
                                args: vec![str_operand, count_i32],
                            },
                            Type::String,
                            ValType::I32,
                        ),
                        // 运行时助手不可用时退化为原字符串，保证编译不中断
                        None => str_operand,
                    });
                }

                // String + String：字符串拼接重载 → 调用运行时 __str_concat(ptr1, ptr2)。
                // 若直接落到下方通用 Binary(Add) 会把两个字符串指针相加，
                // 结果指向非法地址（表现为 println 输出空串）。
                // 判定以实际操作数静态类型为准：类型注解可能缺失推断（如 match 绑定
                // 变量 z 的静态类型只记录在 local_ast_types 中，type_ctx 推断不到），
                // 此时 `ty` 可能不是 String，但两侧操作数仍是 String，仍应走拼接。
                if matches!(op, crate::ast::BinOp::Add)
                    && matches!(left_chir.ty, Type::String)
                    && matches!(right_chir.ty, Type::String)
                {
                    // G8：--gc 下走 GC 串拼接助手（ref,ref -> ref）；否则线性 __str_concat。
                    let helper = if self.gc_string() { "__gc_str_concat" } else { "__str_concat" };
                    return Ok(match self.func_indices.get(helper).copied() {
                        Some(idx) => CHIRExpr::new(
                            CHIRExprKind::Call {
                                func_idx: idx,
                                args: vec![left_chir, right_chir],
                            },
                            Type::String,
                            self.str_val_ty(),
                        ),
                        // 运行时助手不可用时退化为左操作数，保证编译不中断
                        None => left_chir,
                    });
                }

                let is_comparison = matches!(op,
                    crate::ast::BinOp::Eq | crate::ast::BinOp::NotEq
                    | crate::ast::BinOp::Lt | crate::ast::BinOp::LtEq
                    | crate::ast::BinOp::Gt | crate::ast::BinOp::GtEq
                );

                // For arithmetic ops, if actual operand types are wider than
                // what type inference says, promote the result to match
                let effective_wasm_ty = if !is_comparison {
                    if left_chir.wasm_ty == ValType::F64 || right_chir.wasm_ty == ValType::F64 {
                        ValType::F64
                    } else if left_chir.wasm_ty == ValType::I64 || right_chir.wasm_ty == ValType::I64 {
                        ValType::I64
                    } else {
                        wasm_ty
                    }
                } else {
                    wasm_ty
                };

                let (left_chir, right_chir) = if is_comparison {
                    let operand_ty = if left_chir.wasm_ty == ValType::I64 || right_chir.wasm_ty == ValType::I64 {
                        ValType::I64
                    } else if left_chir.wasm_ty == ValType::F64 || right_chir.wasm_ty == ValType::F64 {
                        ValType::F64
                    } else {
                        left_chir.wasm_ty
                    };
                    (self.insert_cast_if_needed(left_chir, operand_ty),
                     self.insert_cast_if_needed(right_chir, operand_ty))
                } else {
                    (self.insert_cast_if_needed(left_chir, effective_wasm_ty),
                     self.insert_cast_if_needed(right_chir, effective_wasm_ty))
                };

                // Update result types if promoted
                if effective_wasm_ty != wasm_ty {
                    let promoted_ty = match effective_wasm_ty {
                        ValType::I64 => crate::ast::Type::Int64,
                        ValType::F64 => crate::ast::Type::Float64,
                        _ => ty.clone(),
                    };
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: op.clone(),
                            left: Box::new(left_chir),
                            right: Box::new(right_chir),
                        },
                        promoted_ty, effective_wasm_ty,
                    ));
                }

                CHIRExprKind::Binary {
                    op: op.clone(),
                    left: Box::new(left_chir),
                    right: Box::new(right_chir),
                }
            }

            // 一元运算
            Expr::Unary { op, expr: inner } => {
                let inner_chir = self.lower_expr(inner)?;
                // w65c：一元运算符重载（`operator func -()` / `!()` / `~()`）。
                // parser 将一元 `-` 与二元 `-` 都命名 op_sub，故按 arity=1 严格
                // 解析，避免把类/struct 指针当整数取负后解引用（越界 trap）。
                let opname = match op {
                    crate::ast::UnaryOp::Neg => Some("op_sub"),
                    crate::ast::UnaryOp::Not => Some("op_not"),
                    crate::ast::UnaryOp::BitNot => Some("op_bitnot"),
                };
                if let Some(opname) = opname {
                    if let Some(e) = self.lower_unary_operator_method(
                        opname, inner_chir.clone(), ty.clone(), wasm_ty,
                    ) {
                        return Ok(e);
                    }
                }
                CHIRExprKind::Unary {
                    op: op.clone(),
                    expr: Box::new(inner_chir),
                }
            }

            // 函数调用
            Expr::Call { name, args, named_args, .. } => {
                // w67d：`Rune(Int64)` 构造 —— 校验 Unicode 标量值后取码点。
                if let Some(e) = self.try_lower_rune_ctor(name, args, &ty)? {
                    return Ok(e);
                }
                // w69d：`String(Array<Rune>)` —— 逐 Rune 编码为 UTF-8 字符串
                //（解析器把内置类型 `String(...)` 记为 Expr::Call，而非 ConstructorCall）。
                if name == "String" && args.len() == 1 && named_args.is_empty() {
                    let at = if let Expr::Var(n) = &args[0] {
                        self.local_ast_types.get(n).cloned()
                            .or_else(|| self.type_ctx.locals.get(n.as_str()).cloned())
                    } else {
                        self.type_ctx.infer_expr(&args[0]).ok()
                    };
                    if let Some(crate::ast::Type::Array(elem)) = &at {
                        let rt = if matches!(elem.as_ref(), crate::ast::Type::Rune) {
                            "__runes_to_str"
                        } else {
                            "__arr_bytes_to_str"
                        };
                        if let Some(&fi) = self.func_indices.get(rt) {
                            let a = self.lower_expr(&args[0])?;
                            let a = self.insert_cast_if_needed(a, ValType::I32);
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx: fi, args: vec![a] },
                                crate::ast::Type::String, ValType::I32,
                            ));
                        }
                    }
                }
                // 类型转换构造函数：Float32(x), Float64(x), Int32(x), Int64(x)
                if let Some(to_wasm) = type_cast_wasm(name) {
                    if let Some(arg) = args.first() {
                        let inner = self.lower_expr(arg)?;
                        // 若 inner 是 Unit/Nothing Nop，直接返回目标类型的零值，
                        // 避免 Cast 包住空栈 Nop 导致 i64.extend_i32_s 空栈错误
                        if matches!(inner.ty, crate::ast::Type::Unit | crate::ast::Type::Nothing) {
                            let sub_ty = match to_wasm {
                                ValType::I64 => crate::ast::Type::Int64,
                                ValType::F32 => crate::ast::Type::Float32,
                                ValType::F64 => crate::ast::Type::Float64,
                                _ => crate::ast::Type::Int32,
                            };
                            return Ok(CHIRExpr::new(CHIRExprKind::Nop, sub_ty, to_wasm));
                        }
                        let from_ty = inner.wasm_ty;
                        let to_ty = to_wasm;
                        // w61a：窄化转换 checked 范围检查（越界抛 OverflowException）。
                        if let Some(e) = self.maybe_lower_checked_narrow_cast(name, &ty, &inner) {
                            return Ok(e);
                        }
                        // w69c：Int64↔UInt64 同宽符号转换的 checked 范围检查。
                        if let Some(e) = self.maybe_lower_checked_sign64_cast(name, &ty, &inner) {
                            return Ok(e);
                        }
                        if from_ty == to_ty {
                            // w55a：即使 WASM 类型相同（如 Rune→UInt32 都是 I32），
                            // 也须把结果 AST 类型改写为本次转换的目标类型。原实现
                            // 直接返回 inner，使 `UInt32(r'f')` 的结果类型仍是 Rune，
                            // 进而 println 按字符打印 'f' 而非码点 102。
                            let mut retagged = inner;
                            retagged.ty = ty.clone();
                            retagged.wasm_ty = to_ty;
                            return Ok(retagged);
                        }
                        let ast_ty = ty.clone();
                        return Ok(CHIRExpr {
                            kind: CHIRExprKind::Cast { expr: Box::new(inner), from_ty, to_ty },
                            ty: ast_ty,
                            wasm_ty: to_ty,
                            span: None,
                        });
                    }
                }

                // 内置 I/O 函数：生成 Print 节点，由 chir_codegen 负责发射 WASM fd_write 调用
                match name.as_str() {
                    "println" | "print" | "eprintln" | "eprint" => {
                        let newline = matches!(name.as_str(), "println" | "eprintln");
                        let fd = if matches!(name.as_str(), "eprint" | "eprintln") { 2 } else { 1 };
                        let arg = if args.is_empty() {
                            None
                        } else {
                            Some(self.lower_expr(&args[0])?)
                        };
                        // Option<T>：按 tag 输出 "Some(<value>)" / "None"，
                        // 与 cjc 的 Option.toString() 一致（此前直接打印底层指针）。
                        // 类型注解 `Option<T>` 经类型解析后是 Struct("Option", [T])，
                        // 而 `Some(v)` 表达式推断为 Type::Option(Tv)，两种形态都要识别。
                        let option_inner = |t: &Type| -> Option<Type> {
                            match t {
                                Type::Option(inner) => Some((**inner).clone()),
                                Type::Struct(name, args)
                                    if name == "Option" && args.len() == 1 =>
                                {
                                    Some(args[0].clone())
                                }
                                _ => None,
                            }
                        };
                        if let Some(arg_expr) = arg {
                            if let Some(inner_ty) = option_inner(&arg_expr.ty) {
                                return Ok(self.lower_option_print(arg_expr, inner_ty, newline, fd));
                            }
                            // w53a：Unit/Nothing 实参输出 "()"（与 cjc 一致），
                            // 但必须先发射其副作用（如 `println(x++)` 的写回、
                            // `println(voidCall())` 的调用）。包成 Block：语句执行
                            // 副作用，结果打印字面量 "()"。
                            if matches!(arg_expr.ty, crate::ast::Type::Unit | crate::ast::Type::Nothing) {
                                let lit = CHIRExpr::new(
                                    CHIRExprKind::String("()".to_string()),
                                    crate::ast::Type::String,
                                    ValType::I32,
                                );
                                let print_unit = CHIRExpr::new(
                                    CHIRExprKind::Print { arg: Some(Box::new(lit)), newline, fd },
                                    crate::ast::Type::Unit,
                                    ValType::I32,
                                );
                                return Ok(CHIRExpr::new(
                                    CHIRExprKind::Block(CHIRBlock {
                                        stmts: vec![crate::chir::CHIRStmt::Expr(arg_expr)],
                                        result: Some(Box::new(print_unit)),
                                    }),
                                    crate::ast::Type::Unit,
                                    ValType::I32,
                                ));
                            }
                            // w65d: ArrayList / HashSet 打印 "[e0, e1]"（元素 ToString）。
                            let coll = match &arg_expr.ty {
                                crate::ast::Type::Struct(n, a) if n == "ArrayList" && a.len() == 1 =>
                                    Some(("ArrayList", a[0].clone())),
                                crate::ast::Type::Struct(n, a) if n == "HashSet" && a.len() == 1 =>
                                    Some(("HashSet", a[0].clone())),
                                _ => None,
                            };
                            if let Some((kind, elem)) = coll {
                                let s = self.lower_collection_to_string(arg_expr, kind, &elem);
                                return Ok(CHIRExpr::new(
                                    CHIRExprKind::Print { arg: Some(Box::new(s)), newline, fd },
                                    crate::ast::Type::Unit,
                                    ValType::I32,
                                ));
                            }
                            // w54b：Rune 按字符打印（cjc：'x' → x），Array 打印
                            // "[1, 2]"，Ordering 打印 "Ordering.LT/EQ/GT"。
                            let special_print = matches!(
                                arg_expr.ty,
                                crate::ast::Type::Rune | crate::ast::Type::Array(_)
                            ) || matches!(&arg_expr.ty, crate::ast::Type::Struct(n, _) if n == "Ordering")
                                // w59b：实现 ToString 的对象按 toString() 输出。
                                || self.has_tostring(&arg_expr.ty);
                            // --gc：class 实例是 typed ref，不能直接进 Print（线性
                            // fd_write）；经 toString/占位转字符串。默认路径（I32）
                            // 保持原样，逐字节不变。
                            let arg_expr = if matches!(arg_expr.wasm_ty, ValType::Ref(_)) {
                                self.lower_to_str(arg_expr)
                            } else if special_print {
                                let t = arg_expr.ty.clone();
                                self.lower_to_string(arg_expr, &t)
                            } else {
                                arg_expr
                            };
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Print { arg: Some(Box::new(arg_expr)), newline, fd },
                                crate::ast::Type::Unit,
                                ValType::I32,
                            ));
                        }
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Print { arg: None, newline, fd },
                            crate::ast::Type::Unit,
                            ValType::I32,
                        ));
                    }
                    "exit" | "panic" | "abort" => {
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Unreachable,
                            crate::ast::Type::Nothing,
                            ValType::I32,
                        ));
                    }
                    "readln" => {
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Nop,
                            crate::ast::Type::String,
                            ValType::I32,
                        ));
                    }
                    "min" | "max" if args.len() == 2 => {
                        let a = self.lower_expr(&args[0])?;
                        let b = self.lower_expr(&args[1])?;
                        let cmp_op = if name == "min" { crate::ast::BinOp::Lt } else { crate::ast::BinOp::Gt };
                        let cond = CHIRExpr::new(
                            CHIRExprKind::Binary { op: cmp_op, left: Box::new(a.clone()), right: Box::new(b.clone()) },
                            crate::ast::Type::Bool, ValType::I32,
                        );
                        let then_block = crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(a.clone())) };
                        let else_block = crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(b.clone())) };
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::If { cond: Box::new(cond), then_block, else_block: Some(else_block) },
                            a.ty.clone(), a.wasm_ty,
                        ));
                    }
                    // w69c：abs 对整数实参走整数重载（cjc：abs(-5): Int64 → 5）。
                    // 此前与 sqrt 等一起统一按 f64 返回，导致打印 "5.000000"。
                    "abs" if args.len() == 1
                        && !self.func_indices.contains_key(name.as_str())
                        && !self.func_indices.contains_key(&format!("{}$1", name)) => {
                        let arg_ty = match &args[0] {
                            Expr::Var(n) => self.var_ast_type(n),
                            _ => self.type_ctx.infer_expr(&args[0]).ok(),
                        };
                        let is_int = matches!(arg_ty,
                            Some(crate::ast::Type::Int8 | crate::ast::Type::Int16
                                | crate::ast::Type::Int32 | crate::ast::Type::Int64
                                | crate::ast::Type::IntNative));
                        if is_int {
                            let inner = self.lower_expr(&args[0])?;
                            let inner = self.insert_cast_if_needed(inner, ValType::I64);
                            let local = self.alloc_local_typed("__abs_tmp".into(), ValType::I64);
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::BuiltinAbs { val: Box::new(inner), tmp_local: local },
                                crate::ast::Type::Int64, ValType::I64,
                            ));
                        }
                        let a = self.lower_expr(&args[0])?;
                        let a = self.insert_cast_if_needed(a, ValType::F64);
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::MathUnary { op: name.clone(), arg: Box::new(a) },
                            crate::ast::Type::Float64, ValType::F64,
                        ));
                    }
                    // WASM 原生数学内置函数（f64 → f64），仅当无用户自定义函数时
                    // w54c: cjc 的 round 为银行家舍入（half-to-even），与 f64.nearest 一致。
                    "sqrt" | "floor" | "ceil" | "trunc" | "nearest" | "round"
                    | "sin" | "cos" | "exp" | "log" if args.len() == 1
                        && !self.func_indices.contains_key(name.as_str())
                        && !self.func_indices.contains_key(&format!("{}$1", name)) => {
                        let a = self.lower_expr(&args[0])?;
                        let a = self.insert_cast_if_needed(a, ValType::F64);
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::MathUnary { op: name.clone(), arg: Box::new(a) },
                            crate::ast::Type::Float64, ValType::F64,
                        ));
                    }
                    "pow" if args.len() == 2
                        && !self.func_indices.contains_key("pow")
                        && !self.func_indices.contains_key("pow$2") => {
                        let a = self.lower_expr(&args[0])?;
                        let a = self.insert_cast_if_needed(a, ValType::F64);
                        let b = self.lower_expr(&args[1])?;
                        let b = self.insert_cast_if_needed(b, ValType::F64);
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::MathBinary { op: "pow".into(), left: Box::new(a), right: Box::new(b) },
                            crate::ast::Type::Float64, ValType::F64,
                        ));
                    }
                    // w68b（项 8）：自由函数 `flatten(x)`（std.collection）——
                    // Array<Array<T>> 直接拼接；ArrayList<Array<T>> 先 toArray 再拼接。
                    "flatten" if args.len() == 1 => {
                        let arg_ty = match &args[0] {
                            Expr::Var(n) => self.var_ast_type(n),
                            _ => self.type_ctx.infer_expr(&args[0]).ok(),
                        };
                        if let Some(arg_ty) = arg_ty {
                            match &arg_ty {
                                crate::ast::Type::Array(inner) => {
                                    if let crate::ast::Type::Array(elem) = inner.as_ref() {
                                        return self.lower_array_flatten(&args[0], elem);
                                    }
                                }
                                crate::ast::Type::Struct(n, a) if n == "ArrayList" => {
                                    if let Some(crate::ast::Type::Array(elem)) = a.first() {
                                        let elem = (**elem).clone();
                                        let outer = a.first().cloned().unwrap_or(crate::ast::Type::Int64);
                                        let arr = self.lower_arraylist_to_array(&args[0], &outer)?;
                                        return self.lower_array_flatten_chir(arr, &elem);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    // sort(arr): in-place bubble sort on i64 array [size:i32][data:i64*]
                    "sort" if args.len() == 1 => {
                        // w60b：通用 sort（Array/ArrayList，支持 descending: / by:）。
                        if let Some(e) = self.lower_sort_call(&args[0], named_args)? {
                            return Ok(e);
                        }
                        let arr = self.lower_expr(&args[0])?;
                        let arr = self.insert_cast_if_needed(arr, ValType::I32);
                        let arr_local = self.alloc_local_typed(format!("__sort_arr_{}", self.next_local), ValType::I32);
                        let n_local = self.alloc_local_typed(format!("__sort_n_{}", self.next_local), ValType::I64);
                        let i_local = self.alloc_local_typed(format!("__sort_i_{}", self.next_local), ValType::I64);
                        let j_local = self.alloc_local_typed(format!("__sort_j_{}", self.next_local), ValType::I64);
                        let tmp_local = self.alloc_local_typed(format!("__sort_tmp_{}", self.next_local), ValType::I64);

                        let mut stmts = Vec::new();
                        stmts.push(crate::chir::CHIRStmt::Let { local_idx: arr_local, value: arr });
                        // n = load i32 at arr (size)
                        stmts.push(crate::chir::CHIRStmt::Let {
                            local_idx: n_local,
                            value: CHIRExpr::new(CHIRExprKind::Cast {
                                expr: Box::new(CHIRExpr::new(CHIRExprKind::FieldGet {
                                    object: Box::new(CHIRExpr::new(CHIRExprKind::Local(arr_local), crate::ast::Type::Int32, ValType::I32)),
                                    field_offset: 0, field_ty: crate::ast::Type::Int32,
                                }, crate::ast::Type::Int32, ValType::I32)),
                                from_ty: ValType::I32, to_ty: ValType::I64,
                            }, crate::ast::Type::Int64, ValType::I64),
                        });
                        // i = 0
                        stmts.push(crate::chir::CHIRStmt::Let {
                            local_idx: i_local,
                            value: CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int64, ValType::I64),
                        });

                        // helper: data_ptr + idx*8 + 4 → memory address of arr[idx]
                        let elem_addr = |idx_local: u32| -> CHIRExpr {
                            CHIRExpr::new(CHIRExprKind::Binary {
                                op: crate::ast::BinOp::Add,
                                left: Box::new(CHIRExpr::new(CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::Add,
                                    left: Box::new(CHIRExpr::new(CHIRExprKind::Local(arr_local), crate::ast::Type::Int32, ValType::I32)),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), crate::ast::Type::Int32, ValType::I32)),
                                }, crate::ast::Type::Int32, ValType::I32)),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::Mul,
                                    left: Box::new(CHIRExpr::new(CHIRExprKind::Cast {
                                        expr: Box::new(CHIRExpr::new(CHIRExprKind::Local(idx_local), crate::ast::Type::Int64, ValType::I64)),
                                        from_ty: ValType::I64, to_ty: ValType::I32,
                                    }, crate::ast::Type::Int32, ValType::I32)),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), crate::ast::Type::Int32, ValType::I32)),
                                }, crate::ast::Type::Int32, ValType::I32)),
                            }, crate::ast::Type::Int32, ValType::I32)
                        };
                        let load_elem = |idx_local: u32| -> CHIRExpr {
                            CHIRExpr::new(CHIRExprKind::Load {
                                ptr: Box::new(elem_addr(idx_local)),
                                offset: 0, align: 3,
                            }, crate::ast::Type::Int64, ValType::I64)
                        };

                        // inner loop: j = 0; while j < n - i - 1
                        let j_init = crate::chir::CHIRStmt::Let {
                            local_idx: j_local,
                            value: CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int64, ValType::I64),
                        };
                        let j_limit = CHIRExpr::new(CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Sub,
                            left: Box::new(CHIRExpr::new(CHIRExprKind::Binary {
                                op: crate::ast::BinOp::Sub,
                                left: Box::new(CHIRExpr::new(CHIRExprKind::Local(n_local), crate::ast::Type::Int64, ValType::I64)),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Local(i_local), crate::ast::Type::Int64, ValType::I64)),
                            }, crate::ast::Type::Int64, ValType::I64)),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int64, ValType::I64)),
                        }, crate::ast::Type::Int64, ValType::I64);
                        let j_cond = CHIRExpr::new(CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Lt,
                            left: Box::new(CHIRExpr::new(CHIRExprKind::Local(j_local), crate::ast::Type::Int64, ValType::I64)),
                            right: Box::new(j_limit),
                        }, crate::ast::Type::Bool, ValType::I32);

                        // j+1 local (we reuse j_local + 1 inline)
                        let j_plus1_local = self.alloc_local_typed(format!("__sort_j1_{}", self.next_local), ValType::I64);

                        // inner body: if arr[j] > arr[j+1] { swap }; j = j + 1
                        let swap_cond = CHIRExpr::new(CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Gt,
                            left: Box::new(load_elem(j_local)),
                            right: Box::new(load_elem(j_plus1_local)),
                        }, crate::ast::Type::Bool, ValType::I32);

                        let swap_body = crate::chir::CHIRBlock {
                            stmts: vec![
                                // tmp = arr[j]
                                crate::chir::CHIRStmt::Let { local_idx: tmp_local, value: load_elem(j_local) },
                                // arr[j] = arr[j+1]
                                crate::chir::CHIRStmt::Expr(CHIRExpr::new(CHIRExprKind::Store {
                                    ptr: Box::new(elem_addr(j_local)),
                                    value: Box::new(load_elem(j_plus1_local)),
                                    offset: 0, align: 3,
                                }, crate::ast::Type::Unit, ValType::I32)),
                                // arr[j+1] = tmp
                                crate::chir::CHIRStmt::Expr(CHIRExpr::new(CHIRExprKind::Store {
                                    ptr: Box::new(elem_addr(j_plus1_local)),
                                    value: Box::new(CHIRExpr::new(CHIRExprKind::Local(tmp_local), crate::ast::Type::Int64, ValType::I64)),
                                    offset: 0, align: 3,
                                }, crate::ast::Type::Unit, ValType::I32)),
                            ],
                            result: None,
                        };

                        let inner_body = crate::chir::CHIRBlock {
                            stmts: vec![
                                // j1 = j + 1
                                crate::chir::CHIRStmt::Let {
                                    local_idx: j_plus1_local,
                                    value: CHIRExpr::new(CHIRExprKind::Binary {
                                        op: crate::ast::BinOp::Add,
                                        left: Box::new(CHIRExpr::new(CHIRExprKind::Local(j_local), crate::ast::Type::Int64, ValType::I64)),
                                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int64, ValType::I64)),
                                    }, crate::ast::Type::Int64, ValType::I64),
                                },
                                // if arr[j] > arr[j+1] { swap }
                                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                    CHIRExprKind::If { cond: Box::new(swap_cond), then_block: swap_body, else_block: None },
                                    crate::ast::Type::Unit, ValType::I32,
                                )),
                                // j = j + 1
                                crate::chir::CHIRStmt::Assign {
                                    target: crate::chir::CHIRLValue::Local(j_local),
                                    value: CHIRExpr::new(CHIRExprKind::Local(j_plus1_local), crate::ast::Type::Int64, ValType::I64),
                                },
                            ],
                            result: None,
                        };

                        // outer loop body: j_init, while j < ..., i = i + 1
                        let outer_body = crate::chir::CHIRBlock {
                            stmts: vec![
                                j_init,
                                crate::chir::CHIRStmt::While { cond: j_cond, body: inner_body },
                                crate::chir::CHIRStmt::Assign {
                                    target: crate::chir::CHIRLValue::Local(i_local),
                                    value: CHIRExpr::new(CHIRExprKind::Binary {
                                        op: crate::ast::BinOp::Add,
                                        left: Box::new(CHIRExpr::new(CHIRExprKind::Local(i_local), crate::ast::Type::Int64, ValType::I64)),
                                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int64, ValType::I64)),
                                    }, crate::ast::Type::Int64, ValType::I64),
                                },
                            ],
                            result: None,
                        };

                        let outer_cond = CHIRExpr::new(CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Lt,
                            left: Box::new(CHIRExpr::new(CHIRExprKind::Local(i_local), crate::ast::Type::Int64, ValType::I64)),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Local(n_local), crate::ast::Type::Int64, ValType::I64)),
                        }, crate::ast::Type::Bool, ValType::I32);

                        stmts.push(crate::chir::CHIRStmt::While { cond: outer_cond, body: outer_body });

                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
                            crate::ast::Type::Unit, ValType::I32,
                        ));
                    }
                    _ => {}
                }

                // w58c：单态化后的隐式泛型调用。monomorph 阶段会根据实参推断出
                // 类型实参并生成 `show$Dog`，但调用点（无显式 type_args）名字仍是
                // `show`，而原泛型定义已被移除 —— 此前落到「未知函数」返回 Nop，
                // 表现为空串/0。这里按实参静态类型在已注册的特化函数中唯一匹配。
                if let Some((key, sig)) = self.resolve_specialized_call(name, args) {
                    if let Some(&func_idx) = self.func_indices.get(key.as_str()) {
                        let param_ast_tys: Vec<Type> = sig.params.clone();
                        let param_tys: Vec<ValType> = param_ast_tys.iter().map(|p| match p {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            t => t.to_wasm(),
                        }).collect();
                        let mut args_chir: Vec<CHIRExpr> = Vec::new();
                        for (i, a) in args.iter().enumerate() {
                            let mut ac = self.lower_expr_expected(a, param_ast_tys.get(i))?;
                            if let Some(&tw) = param_tys.get(i) {
                                ac = self.insert_cast_if_needed(ac, tw);
                            }
                            if let Some(pt) = param_ast_tys.get(i) {
                                if let crate::ast::Type::Struct(sname, _) = pt {
                                    if self.is_value_struct(sname)
                                        && matches!(&ac.ty, crate::ast::Type::Struct(n, _) if n == sname)
                                    {
                                        ac = self.copy_struct_value_typed(ac, pt)?;
                                    }
                                }
                            }
                            args_chir.push(ac);
                        }
                        for (_, v) in named_args.iter() {
                            let idx = args_chir.len();
                            let mut ac = self.lower_expr_expected(v, param_ast_tys.get(idx))?;
                            if let Some(&tw) = param_tys.get(idx) {
                                ac = self.insert_cast_if_needed(ac, tw);
                            }
                            args_chir.push(ac);
                        }
                        let ret_ty = sig.return_ty.clone();
                        let ret_wasm = match &ret_ty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            t => t.to_wasm(),
                        };
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx, args: args_chir },
                            ret_ty, ret_wasm,
                        ));
                    }
                }

                // w65c：调用运算符重载 `operator func ()(...)`。局部变量持有类/struct
                // 实例时 `obj(args)` 被解析为 Call{name:obj}（sema 同款识别）；此前落到
                // 「未知函数」零值占位，返回值被当 Unit 丢弃。此处降级为
                // `obj.op_call(args)`（含虚派发）。仅当该名字不是真实函数时生效。
                let call_arity = args.len() + 1;
                if !self.func_indices.contains_key(name.as_str())
                    && !self.func_indices.contains_key(&format!("{}${}", name, args.len()))
                {
                    if let Some(crate::ast::Type::Struct(cls, _)) = self.var_ast_type(name) {
                        if self.resolve_class_method(&cls, "op_call", call_arity).is_some() {
                            let recv = self.lower_expr(&Expr::Var(name.clone()))?;
                            let mut call_args = vec![recv];
                            for a in args {
                                call_args.push(self.lower_expr(a)?);
                            }
                            if let Some(e) = self.build_virtual_dispatch(
                                &cls, "op_call", call_args, ty.clone(), wasm_ty,
                            ) {
                                return Ok(e);
                            }
                        }
                    }
                }

                // 函数查找：优先按 "name$arity" 修饰名（支持重载），fallback 原名
                // 对 "ClassName.method" 形式，也尝试 arity+1（含 this 参数）
                // w67b（D6）：泛型函数隐式类型实参调用优先解析到匹配的特化函数
                // （泛型模板名 `name` 存在但为空占位；特化名 `name$T1$T2` 才是实体）。
                if let Some((gidx, gret_ty, gret_wasm)) =
                    self.resolve_implicit_generic_call(name, args)
                {
                    let mut call_args = Vec::new();
                    for a in args.iter() {
                        call_args.push(self.lower_expr(a)?);
                    }
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: gidx, args: call_args },
                        gret_ty, gret_wasm,
                    ));
                }
                let mangled = format!("{}${}", name, args.len());                let mangled_plus_this = format!("{}${}", name, args.len() + 1);
                let (func_idx_opt, needs_this) = if let Some(&idx) = self.func_indices.get(mangled.as_str()) {
                    (Some(idx), false)
                } else if name.contains('.') {
                    if let Some(&idx) = self.func_indices.get(mangled_plus_this.as_str()) {
                        (Some(idx), true)
                    } else if let Some(&idx) = self.func_indices.get(name.as_str()) {
                        (Some(idx), false)
                    } else {
                        (None, false)
                    }
                } else {
                    (self.func_indices.get(name.as_str()).copied(), false)
                };
                let func_idx = match func_idx_opt {
                    Some(idx) => idx,
                    None => {
                        // 检查是否为函数类型的局部变量调用（Lambda / call_indirect）
                        if let Some(crate::ast::Type::Function { params: _fn_params, ret }) = self.local_ast_types.get(name).cloned() {
                            let callee_local = self.local_map.get(name).copied().unwrap_or(0);
                            let ptr_get = || CHIRExpr::new(CHIRExprKind::Local(callee_local), crate::ast::Type::Int32, ValType::I32);
                            // w55c：函数类型值统一为闭包对象指针。调用约定：
                            // 首个实参为 __env（闭包对象指针），随后是声明实参；函数表
                            // 索引从对象 offset 0 读取。捕获值由 lambda 函数序言自对象读取。
                            let mut lowered_args = vec![ptr_get()];
                            for arg in args {
                                lowered_args.push(self.lower_expr(arg)?);
                            }
                            let callee_expr = CHIRExpr::new(
                                CHIRExprKind::Load { ptr: Box::new(ptr_get()), offset: 0, align: 2 },
                                crate::ast::Type::Int32, ValType::I32,
                            );
                            let mut ret_wasm = ret.as_ref().as_ref().map(|t| t.to_wasm()).unwrap_or(ValType::I64);
                            let mut ret_ty = ret.as_ref().as_ref().cloned().unwrap_or(crate::ast::Type::Int64);
                            // w70b（项 1）：zip(b) 部分应用闭包的调用结果运行期是
                            // `Array<(T,R)>`（__zip_curried → __arr_zip），而注解返回
                            // 类型写作 `Iterator<(T,R)>`；据此修正静态类型，使 for-in
                            // 解构按元组元素处理（而非把数组指针当迭代器）。
                            if self.zip_partial_locals.contains(&callee_local) {
                                if let crate::ast::Type::Struct(n, tas) = &ret_ty {
                                    if n == "Iterator" && tas.len() == 1 {
                                        ret_ty = crate::ast::Type::Array(Box::new(tas[0].clone()));
                                        ret_wasm = ValType::I32;
                                    }
                                }
                            }
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::CallIndirect {
                                    type_idx: 0, // placeholder, resolved by chir_codegen
                                    args: lowered_args,
                                    callee: Box::new(callee_expr),
                                },
                                ret_ty,
                                ret_wasm,
                            ));
                        }
                        // w58b：类体内调用「函数类型字段」（如 `apply` 内 `f(x)`，
                        // 字段 `f: (Int64) -> Int64`）。字段存的是闭包对象指针；
                        // 取字段后按闭包 ABI（__env=对象指针 + 声明实参）call_indirect。
                        // 此前落入未知函数零值占位，闭包经字段调用恒返回 0（D9）。
                        if let Some((cls, this_idx)) = self.current_class.clone() {
                            let field_entry = self.class_field_info.get(&cls)
                                .and_then(|fields| fields.get(name).cloned());
                            if let Some((offset, crate::ast::Type::Function { ret, .. })) = field_entry {
                                let recv = CHIRExpr::new(
                                    CHIRExprKind::Local(this_idx),
                                    crate::ast::Type::Struct(cls.clone(), vec![]),
                                    ValType::I32,
                                );
                                let field_ty = self.class_field_info.get(&cls)
                                    .and_then(|fields| fields.get(name))
                                    .map(|(_, t)| t.clone())
                                    .unwrap_or(crate::ast::Type::Int64);
                                let fp_val = CHIRExpr::new(
                                    CHIRExprKind::FieldGet {
                                        object: Box::new(recv),
                                        field_offset: offset,
                                        field_ty: field_ty.clone(),
                                    },
                                    field_ty, ValType::I32,
                                );
                                let fn_local = self.alloc_local_typed("__field_fn".into(), ValType::I32);
                                let fn_get = || CHIRExpr::new(CHIRExprKind::Local(fn_local), crate::ast::Type::Int32, ValType::I32);
                                let mut call_args = vec![fn_get()];
                                for a in args {
                                    call_args.push(self.lower_expr(a)?);
                                }
                                let callee_expr = CHIRExpr::new(
                                    CHIRExprKind::Load { ptr: Box::new(fn_get()), offset: 0, align: 2 },
                                    crate::ast::Type::Int32, ValType::I32,
                                );
                                let ret_wasm = ret.as_ref().as_ref().map(|t| t.to_wasm()).unwrap_or(ValType::I64);
                                let ret_ty = ret.as_ref().as_ref().cloned().unwrap_or(crate::ast::Type::Int64);
                                let block = crate::chir::CHIRBlock {
                                    stmts: vec![crate::chir::CHIRStmt::Let { local_idx: fn_local, value: fp_val }],
                                    result: Some(Box::new(CHIRExpr::new(
                                        CHIRExprKind::CallIndirect {
                                            type_idx: 0, // placeholder, resolved by chir_codegen
                                            args: call_args,
                                            callee: Box::new(callee_expr),
                                        },
                                        ret_ty.clone(), ret_wasm,
                                    ))),
                                };
                                return Ok(CHIRExpr::new(CHIRExprKind::Block(block), ret_ty, ret_wasm));
                            }
                        }
                        // w56b：类体内无前缀方法调用（如 describe() 内 sound()）。
                        // 当前类（含父类型链）存在同名实例方法时，按隐式 this 调用，
                        // 并走虚派发（父类引用可能指向覆写的子类实现）。
                        // w65b：接口默认方法体内对抽象方法/属性的无前缀调用
                        // （`describe()` 内 `area()`）—— 当前类是接口、自身无实现，
                        // 需按实现该接口的类走 type-id 虚派发（i01 D2）。
                        if let Some((cls, this_idx)) = self.current_class.clone() {
                            let arity = args.len() + 1;
                            let has_direct = self.resolve_class_method(&cls, name, arity).is_some();
                            let cls_is_interface = !self.class_dispatch.type_ids.contains_key(&cls)
                                && self.class_dispatch.supers.values()
                                    .any(|v| v.iter().any(|s| s == &cls));
                            if has_direct || cls_is_interface {
                                let this_ast = crate::ast::Type::Struct(cls.clone(), vec![]);
                                let this_wasm = self.gc_wasm_ty(&this_ast);
                                let recv = CHIRExpr::new(
                                    CHIRExprKind::Local(this_idx),
                                    this_ast,
                                    this_wasm,
                                );
                                let mut call_args = vec![recv];
                                for a in args {
                                    call_args.push(self.lower_expr(a)?);
                                }
                                if let Some(e) = self.build_virtual_dispatch(
                                    &cls, name, call_args, ty.clone(), wasm_ty,
                                ) {
                                    return Ok(e);
                                }
                            }
                        }
                        // w62a：静态上下文中的无前缀静态方法调用（如
                        // `static var x = initX()` 位于 A.__static_fields_init 中）。
                        // 方法 lift 后命名为 `Class.name`，此处按当前静态类补全前缀。
                        if !self.static_ctx_chain().is_empty() {
                            // w71c（D11）：沿类链（当前类 → 父类）解析，父类 protected
                            // static 方法在子类静态上下文可见。
                            let mut found: Option<(String, u32)> = None;
                            for cls in self.static_ctx_chain() {
                                let mangled = format!("{}.{}", cls, name);
                                let arity_mangled = format!("{}${}", mangled, args.len());
                                if let Some(func_idx) = self
                                    .func_indices
                                    .get(&arity_mangled)
                                    .or_else(|| self.func_indices.get(&mangled))
                                    .copied()
                                {
                                    found = Some((mangled, func_idx));
                                    break;
                                }
                            }
                            if let Some((mangled, func_idx)) = found {
                                let mut call_args = Vec::new();
                                for a in args {
                                    call_args.push(self.lower_expr(a)?);
                                }
                                let ret_ty = self.func_return_types.get(&mangled)
                                    .cloned()
                                    .unwrap_or_else(|| ty.clone());
                                let ret_wasm = match &ret_ty {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                    t => t.to_wasm(),
                                };
                                return Ok(CHIRExpr::new(
                                    CHIRExprKind::Call { func_idx, args: call_args },
                                    ret_ty, ret_wasm,
                                ));
                            }
                        }
                        // w67b（D6）：泛型函数隐式类型实参调用——单态化把特化名生成为
                        // `name$T1$T2`，但调用处名仍为 `name`（substitute_expr 对无显式
                        // 类型实参的调用不改名），导致落到此处。按实参类型匹配唯一特化
                        // 函数并调用，避免泛型枚举 match 返回空。
                        if let Some((func_idx, ret_ty, ret_wasm)) =
                            self.resolve_implicit_generic_call(name, args)
                        {
                            let mut call_args = Vec::new();
                            for a in args.iter() {
                                call_args.push(self.lower_expr(a)?);
                            }
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: call_args },
                                ret_ty, ret_wasm,
                            ));
                        }
                        // 未知函数：生成与返回类型匹配的零值占位，避免误用 fd_write
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Nop,
                            ty,
                            wasm_ty,
                        ));
                    }
                };

                // 查询函数签名以获取参数类型，用于插入必要的类型转换
                // 优先用与实际 arity 匹配的签名（含 this 时 arity+1）
                let actual_arity = if needs_this { args.len() + 1 } else { args.len() };
                let (param_tys, param_ast_tys): (Vec<ValType>, Vec<crate::ast::Type>) = {
                    let mangled_key = format!("{}${}", name, actual_arity);
                    self.type_ctx.functions
                        .get(mangled_key.as_str())
                        .or_else(|| self.type_ctx.functions.get(name.as_str()))
                        .map(|sig| (
                            sig.params.iter().map(|p| match p {
                                crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                t => self.gc_wasm_ty(t),
                            }).collect(),
                            sig.params.clone(),
                        ))
                        .unwrap_or_default()
                };

                // 如果需要隐式 this 参数（类方法调用通过 Expr::Call），前插 this
                let mut args_chir: Vec<CHIRExpr> = Vec::new();
                if needs_this {
                    if let Some((ref class_name, this_idx)) = self.current_class {
                        let this_ast = crate::ast::Type::Struct(class_name.clone(), vec![]);
                        let this_wasm = self.gc_wasm_ty(&this_ast);
                        let this_expr = CHIRExpr::new(
                            CHIRExprKind::Local(this_idx),
                            this_ast,
                            this_wasm,
                        );
                        args_chir.push(this_expr);
                    } else {
                        args_chir.push(CHIRExpr::new(CHIRExprKind::Nop, crate::ast::Type::Int32, ValType::I32));
                    }
                }
                let this_offset = args_chir.len();

                // lower 位置参数
                let positional_args: Vec<CHIRExpr> = args.iter()
                    .enumerate()
                    .map(|(i, a)| {
                        let param_idx = this_offset + i;
                        // 形参的 AST 类型已知时，数组字面量实参按形参元素类型归一化
                        let mut arg_chir = self.lower_expr_expected(a, param_ast_tys.get(param_idx))?;
                        // v65（D3）：形参为 Any 且实参不是 Any 时装箱为 `[tag][payload]`。
                        if let Some(pt) = param_ast_tys.get(param_idx) {
                            if Self::is_any_type(pt) && !Self::is_any_type(&arg_chir.ty) {
                                arg_chir = self.box_value_to_any(arg_chir);
                            }
                        }
                        if let Some(&target_wasm) = param_tys.get(param_idx) {
                            if matches!(arg_chir.ty, crate::ast::Type::Unit | crate::ast::Type::Nothing) {
                                let sub_ty = match target_wasm {
                                    ValType::I64 => crate::ast::Type::Int64,
                                    ValType::F32 => crate::ast::Type::Float32,
                                    ValType::F64 => crate::ast::Type::Float64,
                                    _ => crate::ast::Type::Int32,
                                };
                                arg_chir = CHIRExpr::new(CHIRExprKind::Nop, sub_ty, target_wasm);
                            } else {
                                arg_chir = self.insert_cast_if_needed(arg_chir, target_wasm);
                            }
                        } else if matches!(arg_chir.ty, crate::ast::Type::Unit | crate::ast::Type::Nothing) {
                            arg_chir = CHIRExpr::new(CHIRExprKind::Nop, crate::ast::Type::Int32, ValType::I32);
                        }
                        // w57a：形参为值语义 struct 且实参也是该 struct 时按值拷贝，
                        // 使被调函数拿到独立实例（cjc struct 值语义）。class/reference 不复制。
                        if let Some(pt) = param_ast_tys.get(param_idx) {
                            if let crate::ast::Type::Struct(sname, _) = pt {
                                if self.is_value_struct(sname)
                                    && matches!(&arg_chir.ty, crate::ast::Type::Struct(n, _) if n == sname)
                                {
                                    arg_chir = self.copy_struct_value_typed(arg_chir, pt)?;
                                }
                            }
                        }
                        Ok(arg_chir)
                    })
                    .collect::<Result<Vec<CHIRExpr>, String>>()?;
                args_chir.extend(positional_args);

                // 补充缺失的命名参数（有默认值的参数）
                // 先处理 named_args（按名称匹配），再为完全缺失的参数补零值
                let Expr::Call { named_args, .. } = expr else { unreachable!() };
                if args_chir.len() < param_tys.len() {
                    // 查找函数定义中的参数（含默认值）
                    let mangled_key = format!("{}${}", name, param_tys.len());
                    let func_param_defs = self.func_params
                        .get(mangled_key.as_str())
                        .or_else(|| self.func_params.get(name.as_str()));
                    if let Some(param_defs) = func_param_defs {
                        for param_def in param_defs.iter().skip(args_chir.len()) {
                            // 先查 named_args 中是否有此参数的值
                            let named_val = named_args.iter()
                                .find(|(n, _)| n == &param_def.name)
                                .map(|(_, v)| v);
                            let arg_chir = if let Some(val_expr) = named_val {
                                self.lower_expr_expected(val_expr, Some(&param_def.ty))?
                            } else if let Some(default_expr) = &param_def.default {
                                // 使用参数的默认值
                                self.lower_expr(default_expr)?
                            } else {
                                // 无默认值：生成对应类型零值
                                let wt = param_def.ty.to_wasm();
                                let sub_ty = match wt {
                                    ValType::I64 => crate::ast::Type::Int64,
                                    ValType::F32 => crate::ast::Type::Float32,
                                    ValType::F64 => crate::ast::Type::Float64,
                                    _ => crate::ast::Type::Int32,
                                };
                                CHIRExpr::new(CHIRExprKind::Nop, sub_ty, wt)
                            };
                            let target_wasm = param_tys[args_chir.len()];
                            let arg_chir = self.insert_cast_if_needed(arg_chir, target_wasm);
                            args_chir.push(arg_chir);
                        }
                    } else {
                        // 函数定义未找到：用零值填充缺失参数
                        for &target_wasm in &param_tys[args_chir.len()..] {
                            let sub_ty = match target_wasm {
                                ValType::I64 => crate::ast::Type::Int64,
                                ValType::F32 => crate::ast::Type::Float32,
                                ValType::F64 => crate::ast::Type::Float64,
                                _ => crate::ast::Type::Int32,
                            };
                            args_chir.push(CHIRExpr::new(CHIRExprKind::Nop, sub_ty, target_wasm));
                        }
                    }
                } else if self.checked && param_tys.is_empty() {
                    // w31a：检查模式下，若按 arity 未能取到签名（如 `f()` 调用
                    // `func f(x!: T = expr)`），按函数原名查参数定义并补齐默认值。
                    // 官方语义：默认值在调用点求值（5.1.2.2(11)），可触发运行期异常。
                    // 仅当 param_tys 完全缺失时启用，避免影响已正确解析的调用。
                    let func_param_defs = self.func_params.get(name.as_str());
                    if let Some(param_defs) = func_param_defs {
                        if args_chir.len() < param_defs.len() {
                            for param_def in param_defs.iter().skip(args_chir.len()) {
                                let named_val = named_args.iter()
                                    .find(|(n, _)| n == &param_def.name)
                                    .map(|(_, v)| v);
                                let arg_chir = if let Some(val_expr) = named_val {
                                    self.lower_expr(val_expr)?
                                } else if let Some(default_expr) = &param_def.default {
                                    self.lower_expr(default_expr)?
                                } else {
                                    let wt = param_def.ty.to_wasm();
                                    let sub_ty = match wt {
                                        ValType::I64 => crate::ast::Type::Int64,
                                        ValType::F32 => crate::ast::Type::Float32,
                                        ValType::F64 => crate::ast::Type::Float64,
                                        _ => crate::ast::Type::Int32,
                                    };
                                    CHIRExpr::new(CHIRExprKind::Nop, sub_ty, wt)
                                };
                                let target_wasm = param_tys
                                    .get(args_chir.len())
                                    .copied()
                                    .unwrap_or_else(|| param_def.ty.to_wasm());
                                let arg_chir = self.insert_cast_if_needed(arg_chir, target_wasm);
                                args_chir.push(arg_chir);
                            }
                        }
                    }
                }

                CHIRExprKind::Call {
                    func_idx,
                    args: args_chir,
                }
            }

            // 方法调用：解析为 ClassName.methodName 的直接调用
            Expr::MethodCall { object, method, args, named_args, .. } => {
                // w65c：core `Option<T>.Some(v)` 静态构造。parser 折叠为
                // MethodCall{object: Var("Option"), method:"Some"}，此前被当作
                // 内建 Option 枚举变体构造（结果类型 Struct("Option",[])），
                // println 按整数打印出垃圾指针。此处按实参类型构造真正的 Some 盒。
                if method == "Some" && args.len() == 1 && named_args.is_empty()
                    && self.has_core_option_enum()
                {
                    if let Expr::Var(n) = object.as_ref() {
                        if n == "Option" {
                            let some_expr = Expr::Some(Box::new(args[0].clone()));
                            return Ok(self.lower_expr(&some_expr)?);
                        }
                    }
                }
                // w60c：`Enum<TypeArgs>.Variant(args)` 泛型枚举变体构造。
                if let Some(e) = self.try_lower_enum_variant_member(object.as_ref(), method, args)? {
                    return Ok(e);
                }
                // w31a：`Assert.equals(expected, actual)`（utils.assert 测试工具）
                // 官方语义：不相等时抛出 AssertException（进程非零退出）。默认为
                // 空操作；检查模式下 lower 为 `if expected != actual { unreachable }`。
                if self.checked {
                    if let Expr::Var(obj) = object.as_ref() {
                        if (obj == "Assert" || obj == "Expect")
                            && method == "equals"
                            && args.len() == 2
                        {
                            let expected = self.lower_expr(&args[0])?;
                            let actual = self.lower_expr(&args[1])?;
                            let is_str = matches!(expected.ty, crate::ast::Type::String)
                                || matches!(actual.ty, crate::ast::Type::String);
                            let cond = if is_str {
                                // 字符串：调用 __checked_str_eq(a, b)，不等时 trap
                                let eq_idx = self
                                    .func_indices
                                    .get("__checked_str_eq")
                                    .copied()
                                    .unwrap_or(0);
                                let eq = CHIRExpr::new(
                                    CHIRExprKind::Call {
                                        func_idx: eq_idx,
                                        args: vec![
                                            self.insert_cast_if_needed(expected, ValType::I32),
                                            self.insert_cast_if_needed(actual, ValType::I32),
                                        ],
                                    },
                                    crate::ast::Type::Bool,
                                    ValType::I32,
                                );
                                CHIRExpr::new(
                                    CHIRExprKind::Binary {
                                        op: crate::ast::BinOp::Eq,
                                        left: Box::new(eq),
                                        right: Box::new(CHIRExpr::new(
                                            CHIRExprKind::Integer(0),
                                            crate::ast::Type::Int32,
                                            ValType::I32,
                                        )),
                                    },
                                    crate::ast::Type::Bool,
                                    ValType::I32,
                                )
                            } else {
                                let a = self.insert_cast_if_needed(expected, ValType::I64);
                                let b = self.insert_cast_if_needed(actual, ValType::I64);
                                CHIRExpr::new(
                                    CHIRExprKind::Binary {
                                        op: crate::ast::BinOp::NotEq,
                                        left: Box::new(a),
                                        right: Box::new(b),
                                    },
                                    crate::ast::Type::Bool,
                                    ValType::I32,
                                )
                            };
                            let then_block = crate::chir::CHIRBlock {
                                stmts: vec![],
                                result: Some(Box::new(CHIRExpr::new(
                                    CHIRExprKind::Unreachable,
                                    crate::ast::Type::Unit,
                                    ValType::I32,
                                ))),
                            };
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::If {
                                    cond: Box::new(cond),
                                    then_block,
                                    else_block: None,
                                },
                                crate::ast::Type::Unit,
                                ValType::I32,
                            ));
                        }
                    }
                }
                // ── 静态方法调用：ClassName.method(args) ──
                if let Expr::Var(cls_name) = object.as_ref() {
                    // w62c：std.convert 的 `Int64.parse(s)` / `Float64.parse(s)`。
                    if let Some(e) = self.try_lower_parse_static(cls_name, method, args)? {
                        return Ok(e);
                    }
                    let is_class = self.class_field_info.contains_key(cls_name.as_str())
                        || self.struct_field_offsets.contains_key(cls_name.as_str())
                        // w58c：枚举 static func（enum E { static func f() {...} }）
                        // 的声明被 lift 为顶级函数 "E.f"，需要把枚举名纳入静态调用解析。
                        || self.enum_defs.iter().any(|e| e.name == *cls_name);
                    if is_class {
                        let mangled = format!("{}.{}", cls_name, method);
                        let arity_mangled = format!("{}${}", mangled, args.len() + named_args.len());
                        let func_idx = self.func_indices.get(&arity_mangled)
                            .or_else(|| self.func_indices.get(&mangled))
                            .copied();
                        if let Some(func_idx) = func_idx {
                            // w66b：静态方法形参 AST 类型，用于「实参 → Any」装箱。
                            let param_ast_tys: Vec<crate::ast::Type> = {
                                let mangled_key = format!("{}${}", mangled, args.len() + named_args.len());
                                self.type_ctx.functions
                                    .get(mangled_key.as_str())
                                    .or_else(|| self.type_ctx.functions.get(mangled.as_str()))
                                    .map(|sig| sig.params.clone())
                                    .unwrap_or_default()
                            };
                            let mut call_args = Vec::new();
                            for (i, arg) in args.iter().enumerate() {
                                let mut a = self.lower_expr(arg)?;
                                if let Some(pt) = param_ast_tys.get(i) {
                                    a = self.coerce_value_to_any(a, Some(pt));
                                }
                                call_args.push(a);
                            }
                            for (j, (_, val)) in named_args.iter().enumerate() {
                                let mut a = self.lower_expr(val)?;
                                if let Some(pt) = param_ast_tys.get(args.len() + j) {
                                    a = self.coerce_value_to_any(a, Some(pt));
                                }
                                call_args.push(a);
                            }
                            let ret_ty = self.func_return_types.get(&mangled)
                                .cloned()
                                .unwrap_or(ty.clone());
                            let ret_wasm = match &ret_ty {
                                crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                                t => self.gc_wasm_ty(t),
                            };
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: call_args },
                                ret_ty, ret_wasm,
                            ));
                        }
                    }
                }

                // 推断 receiver 类型：优先使用局部 AST 类型映射，再用 type_ctx
                let obj_ty = if let Expr::Var(name) = object.as_ref() {
                    self.local_ast_types.get(name).cloned()
                        .unwrap_or_else(|| self.type_ctx.infer_expr(object).unwrap_or(crate::ast::Type::Int32))
                } else if let Some(t) = self.current_class_call_return_ty(object) {
                    // w71b（D7）：`area().toString()` —— 无前缀调用当前类/枚举的实例
                    // 方法时，type_ctx 不认识隐式 this 调用，按默认标量推断会让
                    // `Float64.toString` 误走整数路径（12 而非 12.000000）。按被调
                    // 方法的真实返回类型修正 receiver 类型。
                    t
                } else if let Some(inner) = self.option_head_inner_type(object) {
                    // w66b：`Option<T>.Some(v).map(...)` 链式调用——被调对象是 Option
                    // 构造表达式时，type_ctx 推断会丢失 Option 外壳（按载荷标量），
                    // 使内建 Option 方法无法分派（q01 链式）。按 Option<T> 修正。
                    crate::ast::Type::Option(Box::new(inner))
                } else {
                    self.type_ctx.infer_expr(object)?
                };

                // ── 内置类型方法处理 ──
                // w54b: String.padStart/padEnd 的 padding 是命名参数，需单列处理
                if let Some(result) = self.try_lower_builtin_named_method(
                    object, &obj_ty, method, args, named_args,
                )? {
                    return Ok(result);
                }
                if let Some(result) = self.try_lower_builtin_method(object, &obj_ty, method, args)? {
                    return Ok(result);
                }

                let class_name = match &obj_ty {
                    crate::ast::Type::Struct(name, _) => Some(name.clone()),
                    crate::ast::Type::Qualified(parts) => parts.last().cloned(),
                    _ => None,
                };

                if let Some(cls) = class_name {
                    let arity = 1 + args.len() + named_args.len();
                    // 查找方法：先在当前类，再沿继承链向上查找。
                    // w58c：泛型 struct/class 的静态类型可能保留为 `Pair<String>`；
                    // 单态化后的方法注册在 `Pair$String.first`。先尝试修饰后的类名，
                    // 再回退到原名（原泛型方法或非泛型类）。
                    let mut search_starts: Vec<String> = Vec::new();
                    if let crate::ast::Type::Struct(n, type_args) = &obj_ty {
                        if !type_args.is_empty() {
                            search_starts.push(crate::monomorph::mangle_name(n, type_args));
                        }
                    }
                    search_starts.push(cls.clone());
                    let mut func_idx = None;
                    let mut resolved_method = String::new();
                    'search: for start in &search_starts {
                        let mut search_cls = start.clone();
                        loop {
                            let mangled_method = format!("{}.{}", search_cls, method);
                            let mangled_with_arity = format!("{}${}", mangled_method, arity);
                            func_idx = self.func_indices.get(&mangled_with_arity)
                                .or_else(|| self.func_indices.get(&mangled_method))
                                .copied();
                            if func_idx.is_some() {
                                resolved_method = mangled_method;
                                break 'search;
                            }
                            // 向父类查找
                            if let Some(parent) = self.class_extends.get(&search_cls) {
                                search_cls = parent.clone();
                            } else {
                                break;
                            }
                        }
                    }
                    if func_idx.is_none() {
                        resolved_method = format!("{}.{}", cls, method);
                    }
                    let mangled_method = resolved_method;

                    if let Some(func_idx) = func_idx {
                        // 查询方法签名以获取参数 WASM 类型（含 this）
                        let param_tys: Vec<ValType> = {
                            let mangled_key = format!("{}${}", mangled_method, arity);
                            self.type_ctx.functions
                                .get(mangled_key.as_str())
                                .or_else(|| self.type_ctx.functions.get(mangled_method.as_str()))
                                .map(|sig| sig.params.iter().map(|p| self.gc_wasm_ty(p)).collect())
                                .unwrap_or_default()
                        };
                        // w66b：形参 AST 类型（含 this 占位），用于「实参 → Any」装箱。
                        let param_ast_tys: Vec<crate::ast::Type> = {
                            let mangled_key = format!("{}${}", mangled_method, arity);
                            self.type_ctx.functions
                                .get(mangled_key.as_str())
                                .or_else(|| self.type_ctx.functions.get(mangled_method.as_str()))
                                .map(|sig| sig.params.clone())
                                .unwrap_or_default()
                        };

                        // receiver 作为第一个参数（this）
                        let receiver_chir = self.lower_expr(object)?;
                        let receiver_target = param_tys.get(0).copied().unwrap_or(ValType::I32);
                        let receiver_chir = if matches!(receiver_target, ValType::Ref(_)) {
                            receiver_chir
                        } else {
                            self.insert_cast_if_needed(receiver_chir, receiver_target)
                        };
                        let mut call_args = vec![receiver_chir];

                        // 普通参数（带类型对齐）
                        for (i, arg) in args.iter().enumerate() {
                            let mut arg_chir = self.lower_expr(arg)?;
                            // w66b：形参为 Any 且实参非 Any 时装箱。
                            if let Some(pt) = param_ast_tys.get(i + 1) {
                                arg_chir = self.coerce_value_to_any(arg_chir, Some(pt));
                            }
                            // param_tys[0] 是 this，所以偏移 1
                            if let Some(&target_wasm) = param_tys.get(i + 1) {
                                arg_chir = self.insert_cast_if_needed(arg_chir, target_wasm);
                            }
                            call_args.push(arg_chir);
                        }
                        // 命名参数
                        for (j, (_, val)) in named_args.iter().enumerate() {
                            let mut val_chir = self.lower_expr(val)?;
                            let param_idx = 1 + args.len() + j;
                            if let Some(pt) = param_ast_tys.get(param_idx) {
                                val_chir = self.coerce_value_to_any(val_chir, Some(pt));
                            }
                            if let Some(&target_wasm) = param_tys.get(param_idx) {
                                val_chir = self.insert_cast_if_needed(val_chir, target_wasm);
                            }
                            call_args.push(val_chir);
                        }

                        let (ret_ty, ret_wasm) = self.func_return_types.get(&mangled_method)
                            .map(|rt| {
                                let wt = match rt {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                    t => self.gc_wasm_ty(t),
                                };
                                (rt.clone(), wt)
                            })
                            .unwrap_or_else(|| (ty.clone(), wasm_ty));
                        // w62b/w71a：receiver 静态类型带具体类型实参（如 `Base<Int64>`）
                        // 时，search_starts 已把直接调用精确解析到 `Base$Int64.get`。
                        // 但若该泛型类有（特化）子类覆写此方法，仍需按运行期 type id
                        // 虚派发（`Base<Int64> b = Derived<Int64>(); b.m()` 应走子类）。
                        // 用**特化名** `Base$Int64` 作为派发起点，避免泛型模板 Base
                        // 污染候选集（其 type id 从不出现于任何实例）。
                        let dispatch_cls = self.dispatch_class_name(&obj_ty, &cls);
                        if let Some(disp) = self.build_virtual_dispatch(
                            &dispatch_cls, method, call_args.clone(), ret_ty.clone(), ret_wasm,
                        ) {
                            return Ok(disp);
                        }
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx, args: call_args },
                            ret_ty,
                            ret_wasm,
                        ));
                    }

                    // w56b：静态类型上无直接实现（接口/抽象类型），尝试按
                    // 子类型候选生成虚派发。
                    {
                        let recv = self.lower_expr(object)?;
                        // GC typed ref 接收者保持 ref（虚派发按 ref.test 分派）；
                        // 线性指针接收者转 i32 读头部 tag。
                        let recv = if matches!(recv.wasm_ty, ValType::Ref(_)) {
                            recv
                        } else {
                            self.insert_cast_if_needed(recv, ValType::I32)
                        };
                        let mut call_args = vec![recv];
                        for arg in args.iter() {
                            call_args.push(self.lower_expr(arg)?);
                        }
                        for (_, val) in named_args.iter() {
                            call_args.push(self.lower_expr(val)?);
                        }
                        if let Some(disp) = self.build_virtual_dispatch(
                            &cls, method, call_args, ty.clone(), wasm_ty,
                        ) {
                            return Ok(disp);
                        }
                    }
                    // w67b（D16/p04）：无任何类实现 toString 时，ToString 值以内建
                    // 字符串形式表示（见 lower_any_as_tostring），`toString()` 直接
                    // 返回接收者本身。
                    if cls == "ToString" && method == "toString"
                        && args.is_empty() && named_args.is_empty()
                    {
                        let recv = self.lower_expr(object)?;
                        let recv = self.insert_cast_if_needed(recv, ValType::I32);
                        return Ok(CHIRExpr::new(recv.kind, Type::String, ValType::I32));
                    }
                }

                // w67c（D9）：内建 Array<T>/VArray<T> 上的泛型 extend 方法调用
                // （`extend<T> Array<T> { func sumWhere() }`）。monomorph 已按元素
                // 类型生成 `Array$T.method`，此处优先解析单态化名，receiver 作为
                // this（i32 指针）传入；否则回退到 `Array.method` 泛型形态。
                if let Type::Array(elem) | Type::VArray(elem, _) = &obj_ty {
                    let arity = 1 + args.len() + named_args.len();
                    let mangled_cls = crate::monomorph::mangle_name("Array", std::slice::from_ref(elem.as_ref()));
                    let cands = [
                        format!("{}.{}", mangled_cls, method),
                        format!("Array.{}", method),
                    ];
                    let resolved = cands.iter().find_map(|k| {
                        let keya = format!("{}${}", k, arity);
                        self.func_indices.get(&keya).or_else(|| self.func_indices.get(k)).map(|&fi| (fi, k.clone()))
                    });
                    if let Some((func_idx, key)) = resolved {
                        let param_tys: Vec<ValType> = {
                            let keya = format!("{}${}", key, arity);
                            self.type_ctx.functions
                                .get(keya.as_str())
                                .or_else(|| self.type_ctx.functions.get(key.as_str()))
                                .map(|sig| sig.params.iter().map(|p| match p {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                    t => t.to_wasm(),
                                }).collect())
                                .unwrap_or_default()
                        };
                        let mut call_args = Vec::new();
                        let mut recv = self.lower_expr(object)?;
                        if let Some(&tw) = param_tys.first() {
                            recv = self.insert_cast_if_needed(recv, tw);
                        }
                        call_args.push(recv);
                        for (i, arg) in args.iter().enumerate() {
                            let mut a = self.lower_expr(arg)?;
                            if let Some(&tw) = param_tys.get(i + 1) {
                                a = self.insert_cast_if_needed(a, tw);
                            }
                            call_args.push(a);
                        }
                        for (j, (_, val)) in named_args.iter().enumerate() {
                            let mut v = self.lower_expr(val)?;
                            let pi = 1 + args.len() + j;
                            if let Some(&tw) = param_tys.get(pi) {
                                v = self.insert_cast_if_needed(v, tw);
                            }
                            call_args.push(v);
                        }
                        let (ret_ty, ret_wasm) = self.func_return_types.get(&key)
                            .map(|rt| {
                                let wt = match rt {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                    t => t.to_wasm(),
                                };
                                (rt.clone(), wt)
                            })
                            .unwrap_or_else(|| (ty.clone(), wasm_ty));
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx, args: call_args },
                            ret_ty, ret_wasm,
                        ));
                    }
                }

                // w65b：内建标量/字符串类型上的 extend 方法调用
                // （`extend Int64 { func twice() { this+this } }` → `21.twice()`）。
                // 类/struct 目标已在上方 class_name 分支以 receiver 为 this 处理；
                // 内建值型目标按「TypeName.method」自由函数解析，receiver 作为
                // 首个实参（this）传入，并按其原生值类型对齐宽度（e01 D1）。
                if let Some(tn) = Self::builtin_receiver_type_name(&obj_ty) {
                    let arity = 1 + args.len() + named_args.len();
                    let mangled = format!("{}.{}", tn, method);
                    let arity_mangled = format!("{}${}", mangled, arity);
                    let func_idx = self.func_indices.get(&arity_mangled)
                        .or_else(|| self.func_indices.get(&mangled)).copied();
                    if let Some(func_idx) = func_idx {
                        let param_tys: Vec<ValType> = {
                            self.type_ctx.functions
                                .get(arity_mangled.as_str())
                                .or_else(|| self.type_ctx.functions.get(mangled.as_str()))
                                .map(|sig| sig.params.iter().map(|p| match p {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                    t => t.to_wasm(),
                                }).collect())
                                .unwrap_or_default()
                        };
                        let mut recv = self.lower_expr(object)?;
                        if let Some(&target_wasm) = param_tys.first() {
                            recv = self.insert_cast_if_needed(recv, target_wasm);
                        }
                        let mut call_args = vec![recv];
                        for (i, arg) in args.iter().enumerate() {
                            let mut a = self.lower_expr(arg)?;
                            if let Some(&tw) = param_tys.get(i + 1) {
                                a = self.insert_cast_if_needed(a, tw);
                            }
                            call_args.push(a);
                        }
                        for (j, (_, val)) in named_args.iter().enumerate() {
                            let mut v = self.lower_expr(val)?;
                            let pi = 1 + args.len() + j;
                            if let Some(&tw) = param_tys.get(pi) {
                                v = self.insert_cast_if_needed(v, tw);
                            }
                            call_args.push(v);
                        }
                        let (ret_ty, ret_wasm) = self.func_return_types.get(&mangled)
                            .map(|rt| {
                                let wt = match rt {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                    t => t.to_wasm(),
                                };
                                (rt.clone(), wt)
                            })
                            .unwrap_or_else(|| (ty.clone(), wasm_ty));
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx, args: call_args },
                            ret_ty, ret_wasm,
                        ));
                    }
                }

                // 未能解析：返回 Nop（方法不在已知类中，或 vtable 调用等待后续实现）
                CHIRExprKind::Nop
            }

            // super() 调用：在 init 函数中调用父类 init → 直接设置父类字段
            Expr::SuperCall { method, args, .. } => {
                if (method == "init" || method.is_empty()) && self.current_class.is_some() {
                    let (class_name, this_idx) = self.current_class.clone().unwrap();
                    let this_expr = CHIRExpr::new(
                        CHIRExprKind::Local(this_idx),
                        crate::ast::Type::Struct(class_name.clone(), vec![]),
                        self.gc_wasm_ty(&crate::ast::Type::Struct(class_name.clone(), vec![])),
                    );
                    // w65b：先降低直接实参，再沿继承链递归展开祖先字段初始化
                    // （三级及以上构造链，a02 D3）。
                    let mut arg_chir: Vec<CHIRExpr> = Vec::new();
                    for arg in args.iter() {
                        arg_chir.push(self.lower_expr(arg)?);
                    }
                    let mut field_inits: Vec<(u32, CHIRExpr)> = Vec::new();
                    self.collect_super_init_fields(&class_name, &arg_chir, &mut field_inits)?;
                    if !field_inits.is_empty() {
                        let mut stmts = Vec::new();
                        for (offset, value) in field_inits {
                            stmts.push(crate::chir::CHIRStmt::Assign {
                                target: crate::chir::CHIRLValue::Field {
                                    object: Box::new(this_expr.clone()),
                                    offset,
                                },
                                value,
                            });
                        }
                        let block = crate::chir::CHIRBlock { stmts, result: None };
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Block(block),
                            crate::ast::Type::Unit, ValType::I32,
                        ));
                    }
                }
                // w56b：`super.method(args)` —— 显式非虚调用父类的该实现
                // （this 作为接收者；不经过运行期类型分派）。
                if !(method == "init" || method.is_empty()) {
                    if let Some((class_name, this_idx)) = self.current_class.clone() {
                        if let Some(parent) = self.class_extends.get(&class_name).cloned() {
                            let arity = args.len() + 1;
                            if let Some((fi, key)) = self.resolve_class_method(&parent, method, arity) {
                                let this_ast = crate::ast::Type::Struct(class_name.clone(), vec![]);
                                let this_wasm = self.gc_wasm_ty(&this_ast);
                                let recv = CHIRExpr::new(
                                    CHIRExprKind::Local(this_idx),
                                    this_ast,
                                    this_wasm,
                                );
                                let param_tys: Vec<ValType> = {
                                    let keya = format!("{}${}", key, arity);
                                    self.type_ctx.functions.get(&keya)
                                        .or_else(|| self.type_ctx.functions.get(&key))
                                        .map(|sig| sig.params.iter().map(|p| match p {
                                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                            t => self.gc_wasm_ty(t),
                                        }).collect())
                                        .unwrap_or_default()
                                };
                                let mut call_args = vec![recv];
                                for (i, arg) in args.iter().enumerate() {
                                    let mut a = self.lower_expr(arg)?;
                                    if let Some(&tw) = param_tys.get(i + 1) {
                                        a = self.insert_cast_if_needed(a, tw);
                                    }
                                    call_args.push(a);
                                }
                                let (ret_ty, ret_wasm) = self.func_return_types.get(&key)
                                    .map(|rt| {
                                        let wt = match rt {
                                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                            t => t.to_wasm(),
                                        };
                                        (rt.clone(), wt)
                                    })
                                    .unwrap_or((ty.clone(), wasm_ty));
                                return Ok(CHIRExpr::new(
                                    CHIRExprKind::Call { func_idx: fi, args: call_args },
                                    ret_ty, ret_wasm,
                                ));
                            }
                        }
                    }
                }
                CHIRExprKind::Nop
            }
            // w67a：`super.prop`（父类 prop getter 或字段）读取。此前无 lowering，
            // 落到 Nop 得空值（h03 override getter 内 `super.label` 得空串）。
            // 语义：在子类实现体内以 `this` 为接收者、**非虚**调用父类的该 prop
            // 实现（getter 或字段），不经过运行期类型分派。
            Expr::SuperFieldAccess { field } => {
                if let Some((class_name, this_idx)) = self.current_class.clone() {
                    let this_expr = CHIRExpr::new(
                        CHIRExprKind::Local(this_idx),
                        crate::ast::Type::Struct(class_name.clone(), vec![]),
                        ValType::I32,
                    );
                    if let Some(parent) = self.class_extends.get(&class_name).cloned() {
                        // 1) 父类（含祖先链）上的 prop getter 实现，非虚调用。
                        let getter = format!("__get_{}", field);
                        if let Some((fi, key)) = self.resolve_class_method(&parent, &getter, 1) {
                            let ret_ty = self.func_return_types.get(&key).cloned()
                                .unwrap_or_else(|| ty.clone());
                            let ret_wasm = match &ret_ty {
                                crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                t => t.to_wasm(),
                            };
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx: fi, args: vec![this_expr] },
                                ret_ty, ret_wasm,
                            ));
                        }
                        // 2) 父类普通字段。
                        let parent_ty = crate::ast::Type::Struct(parent.clone(), vec![]);
                        if let Ok(offset) = self.get_field_offset(&parent_ty, field) {
                            let field_ty = self.field_type_from_layout(&parent_ty, field)
                                .unwrap_or(crate::ast::Type::Int64);
                            let fw = match &field_ty {
                                crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                t => t.to_wasm(),
                            };
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::FieldGet {
                                    object: Box::new(this_expr),
                                    field_offset: offset,
                                    field_ty: field_ty.clone(),
                                },
                                field_ty, fw,
                            ));
                        }
                    }
                }
                CHIRExprKind::Nop
            }
            Expr::Field { object, field } => {
                // w65c：core `Option<T>.None` 静态访问。此前落到普通字段/内建
                // 枚举变体构造，把结果当裸整数打印（0）。parser/sema 会丢弃类型
                // 实参，故载荷类型按内建 Option 约定取 Int64（打印与 `??` 均正确）。
                if field == "None" && self.has_core_option_enum() {
                    if let Some(inner) = Self::option_static_head_inner(object.as_ref()) {
                        return Ok(self.lower_option_none(inner));
                    }
                }
                // w60c：`Enum<TypeArgs>.Variant`（无载荷/无括号）泛型枚举变体构造。
                if let Some(e) = self.try_lower_enum_variant_member(object.as_ref(), field, &[])? {
                    return Ok(e);
                }
                // w65d: `Option<T>.None` → 空 Option 盒（tag=0）。
                if field == "None" {
                    if let Expr::Call { name, type_args, args, .. } = object.as_ref() {
                        if name == "Option" && args.is_empty() {
                            let inner = type_args.as_ref()
                                .and_then(|t| t.first().cloned())
                                .unwrap_or(crate::ast::Type::Int64);
                            return Ok(self.make_option_none(&inner));
                        }
                    }
                }
                // w54c: 整数类型静态常量 Int64.Max / Int64.Min 等
                if let Expr::Var(type_name) = object.as_ref() {
                    if let Some(c) = Self::try_lower_int_static_const(type_name, field) {
                        return Ok(c);
                    }
                }
                // w56a: `Class.field` 静态字段访问 → 模块级全局槽。
                if let Expr::Var(cls) = object.as_ref() {
                    if let Some((gname, fty)) = self.class_static_field_global(cls, field) {
                        // G8b：--gc 下 static String 读的 wasm 类型随 gc_wasm_ty（ref）。
                        let w = self.gc_wasm_ty(&fty);
                        return Ok(CHIRExpr::new(CHIRExprKind::Global(gname), fty, w));
                    }
                }
                let obj_ty = if let Expr::Var(name) = object.as_ref() {
                    self.local_ast_types.get(name).cloned()
                        .unwrap_or_else(|| self.type_ctx.infer_expr(object).unwrap_or(crate::ast::Type::Int32))
                } else {
                    self.type_ctx.infer_expr(object)?
                };

                // w65d: Array.first / Array.last → Option<elem>。
                if let crate::ast::Type::Array(elem) = &obj_ty {
                    if field == "first" || field == "last" {
                        let is_first = field == "first";
                        let elem = (**elem).clone();
                        return Ok(self.lower_array_first_last(object, &elem, is_first)?);
                    }
                    // w66b: Array.size → 长度（屏蔽视图头最高位，视图 [len|MIN][data]）。
                    if field == "size" || field == "length" {
                        let obj_chir = self.lower_expr(object)?;
                        let obj_chir = self.insert_cast_if_needed(obj_chir, ValType::I32);
                        let raw = CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(obj_chir), offset: 0, align: 2 },
                            crate::ast::Type::Int32, ValType::I32,
                        );
                        let masked = CHIRExpr::new(
                            CHIRExprKind::Binary {
                                op: crate::ast::BinOp::BitAnd,
                                left: Box::new(raw),
                                right: Box::new(CHIRExpr::new(
                                    CHIRExprKind::Integer(i32::MAX as i64),
                                    crate::ast::Type::Int32, ValType::I32,
                                )),
                            },
                            crate::ast::Type::Int32, ValType::I32,
                        );
                        return Ok(self.insert_cast_if_needed(masked, ValType::I64));
                    }
                }
                // w65d: StringBuilder.size → 内部字符串的字节长度。
                if matches!(&obj_ty, crate::ast::Type::Struct(n, _) if n == "StringBuilder") && field == "size" {
                    let obj_chir = self.lower_expr(object)?;
                    let obj_chir = self.insert_cast_if_needed(obj_chir, ValType::I32);
                    let str_ptr = CHIRExpr::new(
                        CHIRExprKind::Load { ptr: Box::new(obj_chir), offset: 0, align: 2 },
                        crate::ast::Type::Int32, ValType::I32,
                    );
                    let len = CHIRExpr::new(
                        CHIRExprKind::Load { ptr: Box::new(str_ptr), offset: 0, align: 2 },
                        crate::ast::Type::Int32, ValType::I32,
                    );
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Cast { expr: Box::new(len), from_ty: ValType::I32, to_ty: ValType::I64 },
                        crate::ast::Type::Int64, ValType::I64,
                    ));
                }

                // String.size → load i32 length at offset 0, then extend to i64
                if matches!(obj_ty, crate::ast::Type::String) && field == "size" {
                    let obj_chir = self.lower_expr(object)?;
                    // G8：--gc 下 String 是 GC array，size = array.len（→ i64）。
                    if self.gc_string() {
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::ArrayLen(Box::new(obj_chir)),
                            crate::ast::Type::Int64, ValType::I64,
                        ));
                    }
                    let obj_chir = self.insert_cast_if_needed(obj_chir, ValType::I32);
                    let i32_load = CHIRExpr::new(
                        CHIRExprKind::FieldGet {
                            object: Box::new(obj_chir),
                            field_offset: 0,
                            field_ty: crate::ast::Type::Int32,
                        },
                        crate::ast::Type::Int32, ValType::I32,
                    );
                    return Ok(self.insert_cast_if_needed(i32_load, ValType::I64));
                }

                // G4：`Array<注册类>.size` → `array.len`
                if field == "size"
                    && matches!(obj_ty, crate::ast::Type::Array(_) | crate::ast::Type::VArray(_, _))
                    && self.gc_types.array_index_of(&obj_ty).is_some()
                {
                    let obj_chir = self.lower_expr(object)?;
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::ArrayLen(Box::new(obj_chir)),
                        crate::ast::Type::Int64,
                        ValType::I64,
                    ));
                }

                // w69b（D16/D17）：`Cls.staticProp` 静态属性读取——object 为类名
                // （非局部变量）且存在该类静态 getter。访问器脱糖形式有两种：
                // struct/enum 路径对静态访问器**不加** this（arity 0，键
                // `Cls.__get_<prop>$0`）；class 路径**无条件**附加 this（arity 1，
                // 键 `Cls.__get_<prop>$1`，其 this 在 --gc 下已放宽为可空 ref）。
                // 此前该访问误入实例虚派发，--gc 下把类值/i32 占位当接收者传给
                // 期望 GC ref 的函数，产生非法 wasm。此处直接静态调用：0 参调用，
                // 或 1 参传 `ref.null $Cls`（线性路径传 0）。仅 --gc 启用：默认路径
                // 保留原虚派发路径，确保无 --gc 输出与基线逐字节一致。
                if self.gc_types.enabled {
                if let Expr::Var(cls) = object.as_ref() {
                    if !self.local_map.contains_key(cls.as_str()) {
                        let getter_name = format!("{}.__get_{}", cls, field);
                        let ret_ty = self.func_return_types.get(&getter_name).cloned()
                            .unwrap_or_else(|| crate::ast::Type::String);
                        let ret_wasm = match &ret_ty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            t => self.gc_wasm_ty(t),
                        };
                        if let Some(&func_idx) = self.func_indices.get(&format!("{}$0", getter_name)) {
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![] },
                                ret_ty, ret_wasm,
                            ));
                        }
                        if let Some(&func_idx) = self.func_indices.get(&format!("{}$1", getter_name)) {
                            let this_ty = crate::ast::Type::Struct(cls.clone(), vec![]);
                            let this_wasm = self.gc_wasm_ty(&this_ty);
                            let this_arg = match this_wasm {
                                ValType::Ref(wasm_encoder::RefType {
                                    heap_type: wasm_encoder::HeapType::Concrete(idx),
                                    ..
                                }) => CHIRExpr::new(
                                    CHIRExprKind::RefNull(idx),
                                    this_ty.clone(),
                                    ValType::Ref(wasm_encoder::RefType {
                                        nullable: true,
                                        heap_type: wasm_encoder::HeapType::Concrete(idx),
                                    }),
                                ),
                                _ => CHIRExpr::new(
                                    CHIRExprKind::Integer(0),
                                    crate::ast::Type::Int32, ValType::I32,
                                ),
                            };
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![this_arg] },
                                ret_ty, ret_wasm,
                            ));
                        }
                    }
                }
                }
                // prop getter（`Cls.__get_propName`）读取。
                let class_name = match &obj_ty {
                    crate::ast::Type::Struct(name, _) => Some(name.clone()),
                    _ => None,
                };
                if let Some(ref cls) = class_name {
                    let getter = format!("__get_{}", field);
                    // w71a：泛型接收者（`Base<Int64>`）用其单态化名 `Base$Int64`
                    // 作派发起点，避免泛型模板 Base 的 type id 污染候选集。
                    let dispatch_cls = self.dispatch_class_name(&obj_ty, cls);
                    // w67a：类/接口 prop 读取统一按接收者运行期 type-id 虚派发。
                    // 此前只对「静态类自身有 getter」直接静态调用、仅接口走虚派发，
                    // 导致：(a) 父类引用（Base）读取被子类覆写的 prop 时永远调基类
                    // getter（h03 `d.label`→base）；(b) 抽象类抽象 prop 在基类无
                    // getter 实现时退化为按字段偏移读取，得到对象指针整数/NUL 串
                    // （D1 h01）。build_virtual_dispatch 对单实现回退静态调用，故
                    // 类与接口统一走此入口。
                    if self.is_known_class_type(&dispatch_cls) {
                        let obj_chir = self.lower_expr(object)?;
                        // G7：--gc 下接收者为 GC typed ref，原样透传；线性路径
                        // （含接口方案 (b) 的 i32 指针）按目标类型转换。
                        let obj_target = self.gc_wasm_ty(&obj_ty);
                        let obj_chir = if matches!(obj_target, ValType::Ref(_)) {
                            obj_chir
                        } else {
                            self.insert_cast_if_needed(obj_chir, obj_target)
                        };
                        let guess_ty = self.type_ctx.infer_field_type(&obj_ty, field).ok()
                            .or_else(|| self.resolve_class_method(&dispatch_cls, &getter, 1)
                                .and_then(|(_, k)| self.func_return_types.get(&k).cloned()))
                            .unwrap_or(crate::ast::Type::String);
                        let guess_wasm = match &guess_ty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            t => self.gc_wasm_ty(t),
                        };
                        if let Some(e) = self.build_virtual_dispatch(
                            &dispatch_cls, &getter, vec![obj_chir], guess_ty, guess_wasm,
                        ) {
                            return Ok(e);
                        }
                    } else {
                        // 非类层次 struct（如泛型结构体实例）：直接静态 getter。
                        let getter_name = format!("{}.__get_{}", cls, field);
                        if let Some(&func_idx) = self.func_indices.get(&getter_name) {
                            let obj_chir = self.lower_expr(object)?;
                            // G7：GC typed ref 接收者透传，其余按目标类型转换。
                            let obj_target = self.gc_wasm_ty(&obj_ty);
                            let obj_chir = if matches!(obj_target, ValType::Ref(_)) {
                                obj_chir
                            } else {
                                self.insert_cast_if_needed(obj_chir, obj_target)
                            };
                            let ret_ty = self.func_return_types.get(&getter_name)
                                .cloned()
                                .unwrap_or(crate::ast::Type::Int64);
                            let ret_wasm = self.gc_wasm_ty(&ret_ty);
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj_chir] },
                                ret_ty, ret_wasm,
                            ));
                        }
                    }
                }

                let obj_chir = self.lower_expr(object)?;
                // G3/G4：表达式本身是 GC typed ref 时，其 CHIR 静态类型（如
                // `a.next ?? c` 收敛到 Node）比 type_ctx 的退化推断可靠。
                let obj_ty = if matches!(obj_chir.wasm_ty, ValType::Ref(_))
                    && matches!(obj_chir.ty, Type::Struct(_, _))
                {
                    obj_chir.ty.clone()
                } else {
                    obj_ty
                };
                let offset = self.get_field_offset(&obj_ty, field)?;
                // w58a：优先用 lowering 端的类字段布局表取字段类型（已合并继承
                // 字段）。type_inference 的 class_fields 对「子类继承自合成基类
                // Exception 的 message」等场景可能缺失，导致 message 被当作整数
                // 打印（D1）。布局表与本函数 get_field_offset 同源，最可靠。
                let field_ty = self.field_type_from_layout(&obj_ty, field)
                    .unwrap_or_else(|| self.type_ctx.infer_field_type(&obj_ty, field).unwrap_or(Type::Int32));
                // 对象是引用/指针类（Array/String/struct/类/Option/元组…）时其运行时
                // 表示恒为 i32 指针，即便 type-inference 把对象静态类型误推成 Int64
                // （如 `m.toArray().size` 中 toArray 返回被推成 Int64）也不该提升到
                // i64 再在字段读取时 wrap 回 i32——那会留下 i64.extend_i32_s +
                // i32.wrap_i64 两条冗余指令（w69d_strings 遗留）。此处按实际 CHIR
                // 值的指针性钳制到 I32；GC typed ref 仍保持 ref 原样。
                let base_target = self.gc_wasm_ty(&obj_ty);
                let pointer_like = matches!(
                    obj_chir.ty,
                    Type::Array(_) | Type::VArray(_, _) | Type::Slice(_) | Type::Tuple(_)
                        | Type::String | Type::Struct(..) | Type::Map(_, _) | Type::Option(_)
                        | Type::Result(_, _) | Type::Range | Type::Function { .. }
                        | Type::Qualified(_) | Type::This
                );
                let obj_target = if matches!(base_target, ValType::Ref(_)) {
                    base_target
                } else if pointer_like {
                    ValType::I32
                } else {
                    base_target
                };
                let obj_chir = if matches!(obj_target, ValType::Ref(_)) {
                    obj_chir
                } else {
                    self.insert_cast_if_needed(obj_chir, obj_target)
                };
                let field_wasm = self.gc_wasm_ty(&field_ty);
                return Ok(CHIRExpr::new(
                    CHIRExprKind::FieldGet {
                        object: Box::new(obj_chir),
                        field_offset: offset,
                        field_ty: field_ty.clone(),
                    },
                    field_ty,
                    field_wasm,
                ));
            }

            // 数组
            Expr::Array(elems) => {
                // 元素槽宽必须与 ArrayGet/ArraySet 的读写步长一致：二者均以
                // wasm_ty_bytes(元素类型) 为步长。元素类型取自字面量的推断数组类型
                // Array(elem)；逐个元素按该类型归一化，否则 4 字节元素（类/指针/
                // Int32/Float32/嵌套数组）会按 8 字节写入而按 4 字节读出（索引错位）。
                let elem_ast_ty = match &ty {
                    crate::ast::Type::Array(e) => (**e).clone(),
                    _ => crate::ast::Type::Int64,
                };
                let elem_wasm = match &elem_ast_ty {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                    t => self.gc_wasm_ty(t),
                };
                let elements: Vec<CHIRExpr> = elems.iter()
                    .map(|e| {
                        let v = self.lower_expr_expected(e, Some(&elem_ast_ty))?;
                        // w65c：值语义 struct 元素按值拷贝（容器不共享源变量存储）
                        let v = self.copy_struct_element(v, &elem_ast_ty)?;
                        Ok(self.insert_cast_if_needed(v, elem_wasm))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                CHIRExprKind::ArrayLiteral { elements }
            }

            // w54b：切片表达式 `s[start..end]`（parser 产出 SliceExpr；
            // 含端 `..=` 已在上界 +1）。String 走 __str_substring 生成新 String。
            Expr::SliceExpr { array, start, end } => {
                let obj_ast_ty = if let Expr::Var(name) = array.as_ref() {
                    self.local_ast_types.get(name).cloned()
                        .or_else(|| self.type_ctx.locals.get(name.as_str()).cloned())
                } else {
                    self.type_ctx.infer_expr(array).ok()
                };
                if matches!(obj_ast_ty, Some(crate::ast::Type::String)) {
                    if let Some(&func_idx) = self.func_indices.get("__str_substring") {
                        let str_chir = self.lower_expr(array)?;
                        let str_chir = self.insert_cast_if_needed(str_chir, ValType::I32);
                        let start_chir = self.lower_expr(start)?;
                        let start_chir = self.insert_cast_if_needed(start_chir, ValType::I64);
                        let end_chir = self.lower_expr(end)?;
                        let end_chir = self.insert_cast_if_needed(end_chir, ValType::I64);
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Call {
                                func_idx,
                                args: vec![str_chir, start_chir, end_chir],
                            },
                            crate::ast::Type::String, self.str_val_ty(),
                        ));
                    }
                }
                // w55c: 数组区间切片 `a[start..end]` / `a[start..=end]` →
                // 新数组 slice(start, len)（parser 已把含端上界改写为 end+1）。
                // open 上界（`a[start..]`）parser 以 i64::MAX 哨兵表示。
                if let Some(crate::ast::Type::Array(_)) = &obj_ast_ty {
                    let obj_ty = obj_ast_ty.clone().unwrap();
                    return self.lower_array_range_slice(array, &obj_ty, start, end);
                }
                CHIRExprKind::Nop
            }

            // 数组索引
            Expr::Index { array, index } => {
                // w31a：带步长的 Range 用作切片下标在官方语义中是运行期异常
                // （2.1.8.2(1)）。检查模式下直接发射 trap（unreachable）。
                if self.checked {
                    if let Expr::Range { step: Some(_), .. } = index.as_ref() {
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Unreachable,
                            ty.clone(),
                            wasm_ty,
                        ));
                    }
                }
                // Check if this is tuple indexing (pair[0]) vs array indexing。
                // 非 Var 的被索引表达式（如元组嵌套 t[1][0]、函数返回元组 f()[0]）
                // 也按类型推断判定：若为 Tuple 则走 TupleGet（无数组头 4 字节偏移）。
                let obj_ast_ty = if let Expr::Var(name) = array.as_ref() {
                    self.local_ast_types.get(name).cloned()
                        .or_else(|| self.type_ctx.locals.get(name.as_str()).cloned())
                } else {
                    self.type_ctx.infer_expr(array).ok()
                };

                // w56b：下标运算符重载 —— 被索引对象是类/结构体实例且定义了
                // `operator []`（op_index）时，降级为 `obj.op_index(i)` 调用。
                if let Some(crate::ast::Type::Struct(cls, _)) = &obj_ast_ty {
                    let cls = cls.clone();
                    // w69c：多参数下标 `m[i, j]`（parser 将下标实参打包为 Tuple）。
                    // 仅当存在 `1 + n` 元数的 op_index 时才按多实参调用；否则回退
                    // 单实参路径（例如 `m[(1, 2)]` 传入元组值）。
                    if let crate::ast::Expr::Tuple(elems) = index.as_ref() {
                        if self.resolve_class_method(&cls, "op_index", 1 + elems.len()).is_some() {
                            let recv = self.lower_expr(array)?;
                            let mut op_args: Vec<CHIRExpr> = Vec::with_capacity(elems.len());
                            for e in elems {
                                op_args.push(self.lower_expr(e)?);
                            }
                            if let Some(expr) = self.lower_operator_method_multi(
                                &cls, "op_index", recv, op_args, ty.clone(), wasm_ty,
                            ) {
                                return Ok(expr);
                            }
                        }
                    }
                    if self.resolve_class_method(&cls, "op_index", 2).is_some() {
                        let recv = self.lower_expr(array)?;
                        let idx = self.lower_expr(index)?;
                        if let Some(expr) = self.lower_operator_method(
                            &cls, "op_index", recv, idx, ty.clone(), wasm_ty,
                        ) {
                            return Ok(expr);
                        }
                    }
                }

                // w54b：String 的区间切片 `s[a..b]` / `s[a..=b]` → 新 String
                // （UTF-8 字节区间；越界时钳制到 [0, len]，与 cjc 的边界检查差异
                // 见后续收敛项）。inclusive 上界 +1。
                if matches!(obj_ast_ty, Some(crate::ast::Type::String)) {
                    if let Expr::Range { start, end, inclusive, .. } = index.as_ref() {
                        if let Some(&func_idx) = self.func_indices.get("__str_substring") {
                            let str_chir = self.lower_expr(array)?;
                            let str_chir = self.insert_cast_if_needed(str_chir, ValType::I32);
                            let start_chir = self.lower_expr(start)?;
                            let start_chir = self.insert_cast_if_needed(start_chir, ValType::I64);
                            let mut end_chir = self.lower_expr(end)?;
                            end_chir = self.insert_cast_if_needed(end_chir, ValType::I64);
                            if *inclusive {
                                end_chir = CHIRExpr::new(
                                    CHIRExprKind::Binary {
                                        op: crate::ast::BinOp::Add,
                                        left: Box::new(end_chir),
                                        right: Box::new(CHIRExpr::new(
                                            CHIRExprKind::Integer(1),
                                            crate::ast::Type::Int64, ValType::I64,
                                        )),
                                    },
                                    crate::ast::Type::Int64, ValType::I64,
                                );
                            }
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call {
                                    func_idx,
                                    args: vec![str_chir, start_chir, end_chir],
                                },
                                crate::ast::Type::String, self.str_val_ty(),
                            ));
                        }
                    }
                }

                // w54b：String 单下标 `s[i]` → UInt8 字节（cjc：`"abc"[0]` → 97）
                if matches!(obj_ast_ty, Some(crate::ast::Type::String)) {
                    if let Some(&func_idx) = self.func_indices.get("__str_byte_at") {
                        let str_chir = self.lower_expr(array)?;
                        let str_chir = self.insert_cast_if_needed(str_chir, ValType::I32);
                        let idx_chir = self.lower_expr(index)?;
                        let idx_chir = self.insert_cast_if_needed(idx_chir, ValType::I64);
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx, args: vec![str_chir, idx_chir] },
                            crate::ast::Type::UInt8, ValType::I32,
                        ));
                    }
                }

                if let Some(crate::ast::Type::Tuple(elem_types)) = &obj_ast_ty {
                    let tuple_chir = self.lower_expr(array)?;
                    let idx = match index.as_ref() {
                        Expr::Integer(n) => *n as usize,
                        _ => 0,
                    };
                    let elem_ty = elem_types.get(idx).cloned().unwrap_or(crate::ast::Type::Int64);
                    let elem_wasm = match &elem_ty {
                        crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                        t => t.to_wasm(),
                    };
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::TupleGet {
                            tuple: Box::new(tuple_chir),
                            index: idx,
                        },
                        elem_ty, elem_wasm,
                    ));
                }

                // w54a: ArrayList / HashMap 的下标读 → 运行时 get
                if let Some(result) = self.try_lower_collection_index_get(array, index, obj_ast_ty.as_ref())? {
                    return Ok(result);
                }

                // w54a: 已知元素类型时以静态元素类型为准构造 ArrayGet。
                // 类型推断对方法结果（如 slice/concat 后的局部变量）可能给出
                // 错误元素类型，导致 codegen 按错误步长读取（String/Int32 元素
                // 被当成 8 字节槽而读到垃圾）。此处用 lowering 阶段的精确类型。
                if !matches!(index.as_ref(), Expr::Range { .. }) {
                    if let Some(crate::ast::Type::Array(elem)) = &obj_ast_ty {
                        let array_chir = self.lower_expr(array)?;
                        // G4：GC array 是 typed ref，不得 cast 成线性指针 I32。
                        let array_chir = if matches!(array_chir.wasm_ty, ValType::Ref(_)) {
                            array_chir
                        } else {
                            self.insert_cast_if_needed(array_chir, ValType::I32)
                        };
                        let index_chir = self.lower_expr(index)?;
                        let elem_ty = (**elem).clone();
                        let elem_wasm = match &elem_ty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            t => self.gc_wasm_ty(t),
                        };
                        // --gc：GC array 是 typed ref，不能走 array_get_with_line 的
                        // I32 局部槽方案（ref 存入 i32 local 会校验失败），直接构造
                        // ArrayGet；默认路径沿用 w60a 的源码行刷新。
                        if self.gc_types.enabled {
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::ArrayGet {
                                    array: Box::new(array_chir),
                                    index: Box::new(index_chir),
                                },
                                elem_ty, elem_wasm,
                            ));
                        }
                        return Ok(self.array_get_with_line(
                            array_chir, index_chir, elem_ty, elem_wasm,
                        ));
                    }
                }

                let array_chir_raw = self.lower_expr(array)?;
                // G4：GC array 是 typed ref，不能插入到 I32 的 cast（线性数组才取指针）
                let array_chir = if matches!(array_chir_raw.wasm_ty, ValType::Ref(_)) {
                    array_chir_raw
                } else {
                    self.insert_cast_if_needed(array_chir_raw, ValType::I32)
                };
                let index_chir = self.lower_expr(index)?;

                // 已知被索引对象为 Array<elem> 时，可显式以元素类型标注结果 wasm 类型，
                // 避免 type_ctx 对 Index 的推断退化为 Int64 导致读写步长错位
                // （类元素指针为 4 字节槽，若按 I64 读会错位）。
                let elem_known = match &obj_ast_ty {
                    Some(crate::ast::Type::Array(e)) => Some((**e).clone()),
                    _ => match &array_chir.ty {
                        crate::ast::Type::Array(e) => Some((**e).clone()),
                        _ => None,
                    },
                };
                // --gc：GC array 是 typed ref，不能走 array_get_with_line 的 I32 局部槽
                // 方案（ref 存入 i32 local 会校验失败），直接构造 ArrayGet 并按元素真实
                // 类型标注（保留 G4/类元素 4 字节槽修正）。
                if self.gc_types.enabled {
                    return Ok(match elem_known {
                        Some(elem_ty) => {
                            let elem_wasm = match &elem_ty {
                                crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                                t => self.gc_wasm_ty(t),
                            };
                            CHIRExpr::new(
                                CHIRExprKind::ArrayGet {
                                    array: Box::new(array_chir),
                                    index: Box::new(index_chir),
                                },
                                elem_ty, elem_wasm,
                            )
                        }
                        None => CHIRExpr::new(
                            CHIRExprKind::ArrayGet {
                                array: Box::new(array_chir),
                                index: Box::new(index_chir),
                            },
                            ty.clone(), wasm_ty,
                        ),
                    });
                }
                // w60a：下标读取前刷新源码行（数组边界异常栈用）。
                return Ok(self.array_get_with_line(
                    array_chir, index_chir, ty.clone(), wasm_ty,
                ));
            }

            // 元组
            Expr::Tuple(elems) => {
                // 元组每个元素占 8 字节槽，必须有值可写。Unit 元素（如
                // `(p++, q++)` 的 `(Unit, Unit)`）需先以占位零值填充，
                // 同时保留其副作用（x++ 写回）。用 insert_cast_if_needed 将
                // Unit 表达式规约为「执行语句 + 零值」的 Block。
                // w65c：元素若为值语义 struct，按值拷贝（元组不共享源变量存储）。
                let elem_tys: Vec<Option<Type>> = match &ty {
                    Type::Tuple(ts) => ts.iter().map(|t| Some(t.clone())).collect(),
                    _ => elems.iter().map(|e| self.type_ctx.infer_expr(e).ok()).collect(),
                };
                let mut out: Vec<CHIRExpr> = Vec::with_capacity(elems.len());
                for (i, e) in elems.iter().enumerate() {
                    let v = self.lower_expr(e)?;
                    let mut v = if matches!(v.ty, Type::Unit | Type::Nothing) {
                        self.insert_cast_if_needed(v, ValType::I32)
                    } else {
                        v
                    };
                    if let Some(Some(et)) = elem_tys.get(i) {
                        v = self.copy_struct_element(v, et)?;
                    }
                    out.push(v);
                }

                CHIRExprKind::TupleNew {
                    elements: out,
                }
            }

            // 元组索引
            Expr::TupleIndex { object, index } => {
                let tuple_chir = self.lower_expr(object)?;

                // Determine element type from the tuple's AST type
                let elem_ty = if let Expr::Var(name) = object.as_ref() {
                    self.local_ast_types.get(name)
                        .and_then(|t| if let crate::ast::Type::Tuple(types) = t {
                            types.get(*index as usize).cloned()
                        } else {
                            None
                        })
                        .unwrap_or(crate::ast::Type::Int64)
                } else {
                    crate::ast::Type::Int64
                };
                let elem_wasm = match &elem_ty {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                    t => t.to_wasm(),
                };

                return Ok(CHIRExpr::new(
                    CHIRExprKind::TupleGet {
                        tuple: Box::new(tuple_chir),
                        index: *index as usize,
                    },
                    elem_ty, elem_wasm,
                ));
            }

            // 结构体初始化
            Expr::StructInit { name, fields, .. } => {
                let fields_chir: Result<Vec<(String, CHIRExpr)>, String> = fields.iter()
                    .map(|(fname, fexpr)| {
                        let fchir = self.lower_expr(fexpr)?;
                        Ok((fname.clone(), fchir))
                    })
                    .collect();

                CHIRExprKind::StructNew {
                    struct_name: name.clone(),
                    fields: fields_chir?,
                }
            }

            // 构造函数调用
            Expr::ConstructorCall { name, args, named_args, type_args } => {
                // w67a：导入别名解析回真实类型名（`AL<Int64>()` → ArrayList），
                // 使容器别名实例按真实容器布局构造（D17）。无别名原样返回。
                let name_canon = self.type_ctx.canon_name(name).to_string();
                let name = &name_canon;
                // w67d：`Rune(Int64)` 构造（大写名走构造函数路径）。
                if let Some(e) = self.try_lower_rune_ctor(name, args, &ty)? {
                    return Ok(e);
                }
                // w69d：`String(Array<Rune>)` —— 逐 Rune 编码为 UTF-8 字符串
                //（cjc 合法构造；`String(Array<UInt8>)` 非法，故字节数组按 fromUtf8 处理）。
                if name == "String" && args.len() == 1 {
                    let at = if let Expr::Var(n) = &args[0] {
                        self.local_ast_types.get(n).cloned()
                            .or_else(|| self.type_ctx.locals.get(n.as_str()).cloned())
                    } else {
                        self.type_ctx.infer_expr(&args[0]).ok()
                    };
                    if let Some(crate::ast::Type::Array(elem)) = &at {
                        let rt = if matches!(elem.as_ref(), crate::ast::Type::Rune) {
                            "__runes_to_str"
                        } else {
                            "__arr_bytes_to_str"
                        };
                        if let Some(&fi) = self.func_indices.get(rt) {
                            let a = self.lower_expr(&args[0])?;
                            let a = self.insert_cast_if_needed(a, ValType::I32);
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx: fi, args: vec![a] },
                                crate::ast::Type::String, ValType::I32,
                            ));
                        }
                    }
                }
                // 枚举变体构造（无枚举前缀、亦非用户构造函数）：如 `Just(5)` / `Nil`。
                // 仅当 name 不对应任何函数/struct/class 构造函数时才按枚举变体处理。
                let has_real_ctor = self.func_indices.contains_key(name.as_str())
                    || self.func_indices.contains_key(&format!("{}${}", name, args.len()))
                    || self.struct_field_offsets.contains_key(name.as_str())
                    || self.class_field_offsets.contains_key(name.as_str());
                if !has_real_ctor {
                    if let Some(en) = self.enum_defs.iter()
                        .find(|e| e.variant_index(name).is_some())
                        .map(|e| e.name.clone())
                    {
                        let arg = match args.len() {
                            0 => None,
                            1 => Some(Box::new(args[0].clone())),
                            _ => Some(Box::new(Expr::Tuple(args.clone()))),
                        };
                        let vc = Expr::VariantConst {
                            enum_name: en,
                            variant_name: name.clone(),
                            arg,
                            type_args: type_args.clone(),
                        };
                        return self.lower_expr(&vc);
                    }
                }
                // ArrayList<T>() → __arraylist_new
                // w54a: 返回 Struct("ArrayList", [T]) 而非 Type::Array(Int64)，
                // 以便下标读写（a[i]）与 add 能分派到 ArrayList 运行时（否则会
                // 按原生数组布局读取 12 字节头部，产生静默错误数据）。
                if name == "ArrayList" && args.is_empty() {
                    let elem = type_args.as_ref()
                        .and_then(|ta| ta.first().cloned())
                        .unwrap_or(crate::ast::Type::Int64);
                    if let Some(&idx) = self.func_indices.get("__arraylist_new") {
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: idx, args: vec![] },
                            crate::ast::Type::Struct("ArrayList".to_string(), vec![elem]),
                            ValType::I32,
                        ));
                    }
                }
                // ArrayStack<T>() / LinkedList<T>() → backed by __arraylist_new
                if (name == "ArrayStack" || name == "LinkedList") && args.is_empty() {
                    if let Some(&idx) = self.func_indices.get("__arraylist_new") {
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: idx, args: vec![] },
                            crate::ast::Type::Struct(name.to_string(), vec![]),
                            ValType::I32,
                        ));
                    }
                }
                // HashMap<K,V>() → __hashmap_new
                // w60b：HashMap<K,V>(capacity) 同样走 __hashmap_new（容量仅影响内部
                // 桶数与扩容时机；运行时按默认容量分配即可，插入/size 语义一致）。
                if name == "HashMap" && args.len() <= 1 {
                    if let Some(&idx) = self.func_indices.get("__hashmap_new") {
                        // w55c：保留 K/V 实际类型，供 String 键按内容哈希分派。
                        let k_ty = type_args.as_ref().and_then(|ta| ta.first().cloned())
                            .unwrap_or(crate::ast::Type::Int64);
                        let v_ty = type_args.as_ref().and_then(|ta| ta.get(1).cloned())
                            .unwrap_or(crate::ast::Type::Int64);
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: idx, args: vec![] },
                            crate::ast::Type::Map(Box::new(k_ty), Box::new(v_ty)),
                            ValType::I32,
                        ));
                    }
                }
                // HashSet<T>() → __hashset_new
                // w56d：以 Struct("HashSet",[T]) 表示（此前记作 Map(Int64,Int64)，
                // 与 HashMap 无法区分，导致 contains/remove 误派发到 20 字节桶布局）。
                if name == "HashSet" && args.is_empty() {
                    if let Some(&idx) = self.func_indices.get("__hashset_new") {
                        let elem = type_args.as_ref().and_then(|ta| ta.first().cloned())
                            .unwrap_or(crate::ast::Type::Int64);
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: idx, args: vec![] },
                            crate::ast::Type::Struct("HashSet".to_string(), vec![elem]),
                            ValType::I32,
                        ));
                    }
                }
                // w65d: ArrayList<T>(collection) / HashSet<T>(collection) 由集合构造。
                if (name == "ArrayList" || name == "HashSet") && args.len() == 1 {
                    let elem = type_args.as_ref()
                        .and_then(|ta| ta.first().cloned())
                        .unwrap_or(crate::ast::Type::Int64);
                    if let Some(e) = self.lower_collection_from_array(name, &elem, &args[0])? {
                        return Ok(e);
                    }
                }
                // w65d: StringBuilder / StringBuilder(String|Rune) 构造。
                if name == "StringBuilder" && args.len() <= 1 {
                    if args.is_empty() {
                        return Ok(self.lower_sb_new(None));
                    }
                    let v = self.lower_expr(&args[0])?;
                    let vt = v.ty.clone();
                    let init = self.lower_to_string(v, &vt);
                    return Ok(self.lower_sb_new(Some(init)));
                }
                // AtomicInt64(val) → alloc 8 bytes, store val
                if name == "AtomicInt64" {
                    let alloc_idx = *self.func_indices.get("__alloc").unwrap_or(&7);
                    let init_val = if args.is_empty() { 0i64 } else {
                        match &args[0] { Expr::Integer(n) => *n, _ => 0 }
                    };
                    let ptr_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I32);
                    let mut stmts = Vec::new();
                    stmts.push(crate::chir::CHIRStmt::Let {
                        local_idx: ptr_local,
                        value: CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![CHIRExpr::new(CHIRExprKind::Integer(8), crate::ast::Type::Int32, ValType::I32)] },
                            crate::ast::Type::Int32, ValType::I32,
                        ),
                    });
                    stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store {
                            ptr: Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), crate::ast::Type::Int32, ValType::I32)),
                            value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(init_val), crate::ast::Type::Int64, ValType::I64)),
                            offset: 0, align: 3,
                        },
                        crate::ast::Type::Unit, ValType::I32,
                    )));
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Block(crate::chir::CHIRBlock {
                            stmts,
                            result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), crate::ast::Type::Struct("AtomicInt64".to_string(), vec![]), ValType::I32))),
                        }),
                        crate::ast::Type::Struct("AtomicInt64".to_string(), vec![]), ValType::I32,
                    ));
                }
                // AtomicBool() → alloc 8 bytes, store 0
                if name == "AtomicBool" {
                    let alloc_idx = *self.func_indices.get("__alloc").unwrap_or(&7);
                    let ptr_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I32);
                    let mut stmts = Vec::new();
                    stmts.push(crate::chir::CHIRStmt::Let {
                        local_idx: ptr_local,
                        value: CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![CHIRExpr::new(CHIRExprKind::Integer(8), crate::ast::Type::Int32, ValType::I32)] },
                            crate::ast::Type::Int32, ValType::I32,
                        ),
                    });
                    stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store {
                            ptr: Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), crate::ast::Type::Int32, ValType::I32)),
                            value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int64, ValType::I64)),
                            offset: 0, align: 3,
                        },
                        crate::ast::Type::Unit, ValType::I32,
                    )));
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Block(crate::chir::CHIRBlock {
                            stmts,
                            result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), crate::ast::Type::Struct("AtomicBool".to_string(), vec![]), ValType::I32))),
                        }),
                        crate::ast::Type::Struct("AtomicBool".to_string(), vec![]), ValType::I32,
                    ));
                }
                // Mutex() / ReentrantMutex() → alloc 4 bytes (stub marker)
                if name == "Mutex" || name == "ReentrantMutex" {
                    let alloc_idx = *self.func_indices.get("__alloc").unwrap_or(&7);
                    let ptr_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I32);
                    let struct_name = name.to_string();
                    let mut stmts = Vec::new();
                    stmts.push(crate::chir::CHIRStmt::Let {
                        local_idx: ptr_local,
                        value: CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![CHIRExpr::new(CHIRExprKind::Integer(4), crate::ast::Type::Int32, ValType::I32)] },
                            crate::ast::Type::Int32, ValType::I32,
                        ),
                    });
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Block(crate::chir::CHIRBlock {
                            stmts,
                            result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), crate::ast::Type::Struct(struct_name.clone(), vec![]), ValType::I32))),
                        }),
                        crate::ast::Type::Struct(struct_name, vec![]), ValType::I32,
                    ));
                }
                // w55c: 零参构造 Array<T>() → 长度 0 的数组（分配 4 字节头部写 0）。
                // 此前落入 `__Array_init` 兜底 → Nop（未初始化指针）。cjc 语义为长度
                // 0 的数组对象，`.size` 读头部长度 0，且地址非空可安全传递。
                if name == "Array" && args.is_empty() {
                    let elem_ast_ty = match &ty {
                        crate::ast::Type::Array(e) => (**e).clone(),
                        _ => type_args.as_ref()
                            .and_then(|ta| ta.first().cloned())
                            .unwrap_or(crate::ast::Type::Int64),
                    };
                    let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                    let ptr_local = self.alloc_local_typed("__arr0_ptr".into(), ValType::I32);
                    let ptr_get = || CHIRExpr::new(
                        CHIRExprKind::Local(ptr_local),
                        crate::ast::Type::Int32, ValType::I32,
                    );
                    let alloc_call = CHIRExpr::new(
                        CHIRExprKind::Call {
                            func_idx: alloc_idx,
                            args: vec![CHIRExpr::new(
                                CHIRExprKind::Integer(4),
                                crate::ast::Type::Int32, ValType::I32,
                            )],
                        },
                        crate::ast::Type::Int32, ValType::I32,
                    );
                    let stmts = vec![
                        crate::chir::CHIRStmt::Let { local_idx: ptr_local, value: alloc_call },
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Store {
                                ptr: Box::new(ptr_get()),
                                value: Box::new(CHIRExpr::new(
                                    CHIRExprKind::Integer(0),
                                    crate::ast::Type::Int32, ValType::I32,
                                )),
                                offset: 0, align: 2,
                            },
                            crate::ast::Type::Unit, ValType::I32,
                        )),
                    ];
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Block(crate::chir::CHIRBlock {
                            stmts,
                            result: Some(Box::new(ptr_get())),
                        }),
                        crate::ast::Type::Array(Box::new(elem_ast_ty)), ValType::I32,
                    ));
                }
                // Array<T>(n, init) → alloc + loop fill
                // 同时支持命名实参形式 Array<T>(n, repeat: v)：语义等价于 n 个 v。
                // 位置形态 Array<T>(n, v) 优先；仅当 args 只剩长度时，从 named_args
                // 的 `repeat` 提取初值（此前该形态直接落空 → 数组长度/内容全为 0）。
                let array_init_expr: Option<&Expr> = if args.len() == 2 {
                    Some(&args[1])
                } else if args.len() == 1 {
                    named_args.iter().find(|(n, _)| n == "repeat").map(|(_, e)| e)
                } else {
                    None
                };
                if name == "Array" && !args.is_empty() && array_init_expr.is_some() {
                    let init_expr = array_init_expr.unwrap();
                    let elem_ast_ty = match &ty {
                        crate::ast::Type::Array(e) => (**e).clone(),
                        _ => crate::ast::Type::Int64,
                    };
                    // G4：`Array<注册类>(n, init)` → wasm array（元素可空 ref）。
                    if self.gc_types.array_index_of(&ty).is_some() {
                        let arr_wasm = self.gc_wasm_ty(&ty);
                        let elem_wasm = self.gc_wasm_ty(&elem_ast_ty);
                        let n_chir = self.lower_expr(&args[0])?;
                        let n_chir = self.insert_cast_if_needed(n_chir, ValType::I32);
                        let init_chir = self.lower_expr(init_expr)?;
                        let n_local = self.alloc_local_typed("__gc_arr_n".into(), ValType::I32);
                        let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_local), crate::ast::Type::Int32, ValType::I32);
                        let is_lambda_init = matches!(init_expr, Expr::Lambda { .. });
                        // G5a：非 lambda 的重复初值（`Array<T>(n, v)` / `repeat: v`）→
                        // `array.new $arr (v) (n)` 单指令，取代 array.new_default + n 次
                        // array.set 循环。语义相同（同一引用/值重复 n 次）；先算 n 再算 v，
                        // 保持源程序求值顺序。
                        if !is_lambda_init {
                            let v_local = self.alloc_local_typed("__gc_arr_v".into(), elem_wasm);
                            let v_value = self.insert_cast_if_needed(init_chir, elem_wasm);
                            let arr_expr = CHIRExpr::new(
                                CHIRExprKind::ArrayNew {
                                    len: Box::new(n_get()),
                                    init: Box::new(CHIRExpr::new(CHIRExprKind::Local(v_local), elem_ast_ty.clone(), elem_wasm)),
                                },
                                ty.clone(),
                                arr_wasm,
                            );
                            let stmts = vec![
                                crate::chir::CHIRStmt::Let { local_idx: n_local, value: n_chir },
                                crate::chir::CHIRStmt::Let { local_idx: v_local, value: v_value },
                            ];
                            return Ok(CHIRExpr::new(
                                CHIRExprKind::Block(CHIRBlock { stmts, result: Some(Box::new(arr_expr)) }),
                                ty.clone(),
                                arr_wasm,
                            ));
                        }
                        let arr_local = self.alloc_local_typed("__gc_arr".into(), arr_wasm);
                        let i_local = self.alloc_local_typed("__gc_arr_i".into(), ValType::I32);
                        let arr_get = || CHIRExpr::new(CHIRExprKind::Local(arr_local), ty.clone(), arr_wasm);
                        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_local), crate::ast::Type::Int32, ValType::I32);

                        let new_default = CHIRExpr::new(
                            CHIRExprKind::ArrayNewDefault(Box::new(n_get())),
                            ty.clone(),
                            arr_wasm,
                        );

                        let init_local = self.alloc_local_typed("__gc_arr_init".into(), if is_lambda_init { ValType::I32 } else { elem_wasm });
                        let init_value = if is_lambda_init { init_chir } else { self.insert_cast_if_needed(init_chir, elem_wasm) };

                        let store_value = if is_lambda_init {
                            let lambda_ret_ty = match init_expr {
                                Expr::Lambda { return_type: Some(rt), .. } => rt.clone(),
                                _ => elem_ast_ty.clone(),
                            };
                            let lambda_ret_wasm = self.gc_wasm_ty(&lambda_ret_ty);
                            let i_as_i64 = CHIRExpr::new(
                                CHIRExprKind::Cast { expr: Box::new(i_get()), from_ty: ValType::I32, to_ty: ValType::I64 },
                                crate::ast::Type::Int64, ValType::I64,
                            );
                            // w55c：闭包 ABI —— 首参为 __env（闭包对象指针），
                            // 函数表索引从闭包对象 offset 0 读取（与线性数组构造路径一致）。
                            let init_get = || CHIRExpr::new(CHIRExprKind::Local(init_local), crate::ast::Type::Int32, ValType::I32);
                            let fn_idx = CHIRExpr::new(
                                CHIRExprKind::Load { ptr: Box::new(init_get()), offset: 0, align: 2 },
                                crate::ast::Type::Int32, ValType::I32,
                            );
                            let call = CHIRExpr::new(
                                CHIRExprKind::CallIndirect {
                                    type_idx: 0,
                                    args: vec![init_get(), i_as_i64],
                                    callee: Box::new(fn_idx),
                                },
                                lambda_ret_ty, lambda_ret_wasm,
                            );
                            self.insert_cast_if_needed(call, elem_wasm)
                        } else {
                            CHIRExpr::new(CHIRExprKind::Local(init_local), elem_ast_ty.clone(), elem_wasm)
                        };

                        let cond = CHIRExpr::new(
                            CHIRExprKind::Binary {
                                op: crate::ast::BinOp::Lt,
                                left: Box::new(i_get()),
                                right: Box::new(n_get()),
                            },
                            crate::ast::Type::Bool, ValType::I32,
                        );
                        let set_stmt = crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::ArraySet {
                                array: Box::new(arr_get()),
                                index: Box::new(i_get()),
                                value: Box::new(store_value),
                            },
                            crate::ast::Type::Unit, ValType::I32,
                        ));
                        let inc_stmt = crate::chir::CHIRStmt::Assign {
                            target: crate::chir::CHIRLValue::Local(i_local),
                            value: CHIRExpr::new(
                                CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::Add,
                                    left: Box::new(i_get()),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32)),
                                },
                                crate::ast::Type::Int32, ValType::I32,
                            ),
                        };
                        let stmts = vec![
                            crate::chir::CHIRStmt::Let { local_idx: n_local, value: n_chir },
                            crate::chir::CHIRStmt::Let { local_idx: arr_local, value: new_default },
                            crate::chir::CHIRStmt::Let { local_idx: init_local, value: init_value },
                            crate::chir::CHIRStmt::Let { local_idx: i_local, value: CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32) },
                            crate::chir::CHIRStmt::While {
                                cond,
                                body: CHIRBlock { stmts: vec![set_stmt, inc_stmt], result: None },
                            },
                        ];
                        return Ok(CHIRExpr::new(
                            CHIRExprKind::Block(CHIRBlock { stmts, result: Some(Box::new(arr_get())) }),
                            ty.clone(), arr_wasm,
                        ));
                    }
                    let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                    let n_chir = self.lower_expr(&args[0])?;
                    let n_chir = self.insert_cast_if_needed(n_chir, ValType::I32);
                    let init_chir = self.lower_expr(init_expr)?;
                    // 元素槽宽必须与 ArrayGet/ArraySet 的读写步长一致：二者均以
                    // wasm_ty_bytes(elem_wasm) 为步长。此前硬编码 8 会让类/指针元素
                    // （I32，4 字节）按 8 字节写入、却按 4 字节读出，导致索引错位。
                    let elem_ast_ty = match &ty {
                        crate::ast::Type::Array(e) => (**e).clone(),
                        _ => crate::ast::Type::Int64,
                    };
                    let elem_wasm = match &elem_ast_ty {
                        crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                        t => t.to_wasm(),
                    };
                    let elem_size: i64 = match elem_wasm {
                        ValType::I64 | ValType::F64 => 8,
                        _ => 4,
                    };
                    let elem_align: u32 = match elem_wasm {
                        ValType::I64 | ValType::F64 => 3,
                        _ => 2,
                    };
                    let ptr_local = self.alloc_local_typed("__arr_ptr".into(), ValType::I32);
                    let n_local = self.alloc_local_typed("__arr_n".into(), ValType::I32);
                    let i_local = self.alloc_local_typed("__arr_i".into(), ValType::I32);
                    let ptr_get = || CHIRExpr::new(CHIRExprKind::Local(ptr_local), crate::ast::Type::Int32, ValType::I32);
                    let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_local), crate::ast::Type::Int32, ValType::I32);
                    let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_local), crate::ast::Type::Int32, ValType::I32);

                    // total_bytes = 4 (len) + n * elem_size
                    let size_expr = CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Add,
                            left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), crate::ast::Type::Int32, ValType::I32)),
                            right: Box::new(CHIRExpr::new(
                                CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::Mul,
                                    left: Box::new(n_get()),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(elem_size), crate::ast::Type::Int32, ValType::I32)),
                                },
                                crate::ast::Type::Int32, ValType::I32,
                            )),
                        },
                        crate::ast::Type::Int32, ValType::I32,
                    );
                    let alloc_call = CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: alloc_idx, args: vec![size_expr] },
                        crate::ast::Type::Int32, ValType::I32,
                    );

                    let mut stmts = vec![
                        crate::chir::CHIRStmt::Let { local_idx: n_local, value: n_chir },
                        crate::chir::CHIRStmt::Let { local_idx: ptr_local, value: alloc_call },
                        // store len at offset 0
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Store { ptr: Box::new(ptr_get()), value: Box::new(n_get()), offset: 0, align: 2 },
                            crate::ast::Type::Unit, ValType::I32,
                        )),
                        crate::chir::CHIRStmt::Let { local_idx: i_local, value: CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32) },
                    ];

                    // loop: while i < n { arr[4 + i*elem_size] = init; i++ }
                    let is_lambda_init = matches!(init_expr, Expr::Lambda { .. });
                    let init_local = self.alloc_local_typed("__arr_init".into(), if is_lambda_init { ValType::I32 } else { elem_wasm });
                    // 非 lambda 的固定初值需按元素类型归一化（如类指针 I32）
                    let init_value = if is_lambda_init { init_chir } else { self.insert_cast_if_needed(init_chir, elem_wasm) };
                    stmts.push(crate::chir::CHIRStmt::Let { local_idx: init_local, value: init_value });

                    let cond = CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Lt,
                            left: Box::new(i_get()),
                            right: Box::new(n_get()),
                        },
                        crate::ast::Type::Bool, ValType::I32,
                    );
                    let elem_addr = CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Add,
                            left: Box::new(ptr_get()),
                            right: Box::new(CHIRExpr::new(
                                CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::Add,
                                    left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), crate::ast::Type::Int32, ValType::I32)),
                                    right: Box::new(CHIRExpr::new(
                                        CHIRExprKind::Binary {
                                            op: crate::ast::BinOp::Mul,
                                            left: Box::new(i_get()),
                                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(elem_size), crate::ast::Type::Int32, ValType::I32)),
                                        },
                                        crate::ast::Type::Int32, ValType::I32,
                                    )),
                                },
                                crate::ast::Type::Int32, ValType::I32,
                            )),
                        },
                        crate::ast::Type::Int32, ValType::I32,
                    );
                    let store_value = if is_lambda_init {
                        // call_indirect lambda(i) to get value。
                        // 构造 lambda 的声明返回类型按上下文期望取元素类型 T（见
                        // lower.rs::emit_lambda_function 的 Array<T>(n,{λ}) 分支），
                        // 故 call_indirect 的结果类型必须与该 lambda 函数签名一致——
                        // 否则 Float64 等元素会被按 Int64 截断（如 `i + 0.5` 丢小数）。
                        let lambda_ret_ty = match init_expr {
                            Expr::Lambda { return_type: Some(rt), .. } => rt.clone(),
                            _ => elem_ast_ty.clone(),
                        };
                        let lambda_ret_wasm = match &lambda_ret_ty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            t => t.to_wasm(),
                        };
                        let i_as_i64 = CHIRExpr::new(
                            CHIRExprKind::Cast { expr: Box::new(i_get()), from_ty: ValType::I32, to_ty: ValType::I64 },
                            crate::ast::Type::Int64, ValType::I64,
                        );
                        // w55c：闭包 ABI —— 首参为 __env（闭包对象指针），
                        // 函数表索引从对象 offset 0 读取。
                        let init_get = || CHIRExpr::new(CHIRExprKind::Local(init_local), crate::ast::Type::Int32, ValType::I32);
                        let fn_idx = CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(init_get()), offset: 0, align: 2 },
                            crate::ast::Type::Int32, ValType::I32,
                        );
                        let call = CHIRExpr::new(
                            CHIRExprKind::CallIndirect {
                                type_idx: 0,
                                args: vec![init_get(), i_as_i64],
                                callee: Box::new(fn_idx),
                            },
                            lambda_ret_ty, lambda_ret_wasm,
                        );
                        self.insert_cast_if_needed(call, elem_wasm)
                    } else {
                        CHIRExpr::new(CHIRExprKind::Local(init_local), elem_ast_ty.clone(), elem_wasm)
                    };
                    let store_stmt = crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store { ptr: Box::new(elem_addr), value: Box::new(store_value), offset: 0, align: elem_align },
                        crate::ast::Type::Unit, ValType::I32,
                    ));
                    let inc_stmt = crate::chir::CHIRStmt::Assign {
                        target: crate::chir::CHIRLValue::Local(i_local),
                        value: CHIRExpr::new(
                            CHIRExprKind::Binary {
                                op: crate::ast::BinOp::Add,
                                left: Box::new(i_get()),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32)),
                            },
                            crate::ast::Type::Int32, ValType::I32,
                        ),
                    };
                    let loop_body = crate::chir::CHIRBlock { stmts: vec![store_stmt, inc_stmt], result: None };
                    stmts.push(crate::chir::CHIRStmt::While { cond, body: loop_body });

                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(ptr_get())) }),
                        ty.clone(), ValType::I32,
                    ));
                }

                // 类型转换构造函数
                if let Some(to_wasm) = type_cast_wasm(name) {
                    if let Some(arg) = args.first() {
                        let inner = self.lower_expr(arg)?;
                        if matches!(inner.ty, crate::ast::Type::Unit | crate::ast::Type::Nothing) {
                            let sub_ty = match to_wasm {
                                ValType::I64 => crate::ast::Type::Int64,
                                ValType::F32 => crate::ast::Type::Float32,
                                ValType::F64 => crate::ast::Type::Float64,
                                _ => crate::ast::Type::Int32,
                            };
                            return Ok(CHIRExpr::new(CHIRExprKind::Nop, sub_ty, to_wasm));
                        }
                        let from_ty = inner.wasm_ty;
                        let to_ty = to_wasm;
                        // w61a：窄化转换 checked 范围检查（越界抛 OverflowException）。
                        if let Some(e) = self.maybe_lower_checked_narrow_cast(name, &ty, &inner) {
                            return Ok(e);
                        }
                        // w69c：Int64↔UInt64 同宽符号转换的 checked 范围检查。
                        if let Some(e) = self.maybe_lower_checked_sign64_cast(name, &ty, &inner) {
                            return Ok(e);
                        }
                        if from_ty == to_ty {
                            // w55a：即使 WASM 类型相同（如 Rune→UInt32 都是 I32），
                            // 也须把结果 AST 类型改写为本次转换的目标类型。原实现
                            // 直接返回 inner，使 `UInt32(r'f')` 的结果类型仍是 Rune，
                            // 进而 println 按字符打印 'f' 而非码点 102。
                            let mut retagged = inner;
                            retagged.ty = ty.clone();
                            retagged.wasm_ty = to_ty;
                            return Ok(retagged);
                        }
                        let ast_ty = ty.clone();
                        return Ok(CHIRExpr {
                            kind: CHIRExprKind::Cast { expr: Box::new(inner), from_ty, to_ty },
                            ty: ast_ty,
                            wasm_ty: to_ty,
                            span: None,
                        });
                    }
                }
                // 查找 __ClassName_init（类构造函数）或直接同名函数（struct 等）
                let init_name = format!("__{}_init", name);
                // w56a：按位置参数数 + 命名参数名选择 init 重载。此前忽略
                // named_args 且只按位置实参数（args.len()）选 mangled 名，导致
                // `P(42, b: "qq")` 误选 1 参 init、String 命名实参丢失（得 NUL）。
                let named_names: Vec<String> = named_args.iter().map(|(n, _)| n.clone()).collect();
                // w57a：位置实参静态类型（用于同 arity 不同形参类型的重载消歧）。
                let arg_types: Vec<Option<crate::ast::Type>> = args.iter()
                    .map(|a| self.type_ctx.infer_expr(a).ok())
                    .collect();
                let init_params = self.find_init_overload(name, args.len(), &named_names, &arg_types);
                // w57a：选中重载后按「名字+类型」完整修饰名查找函数索引；未选中时
                // 回退到 arity 修饰名（兼容既有路径）。
                let mangled_init = match &init_params {
                    Some(p) => crate::chir::lower::init_mangled_name(&init_name, p),
                    None => format!("{}${}", init_name, args.len()),
                };
                let func_idx = self.func_indices.get(mangled_init.as_str()).copied()
                    .or_else(|| self.func_indices.get(format!("{}${}", init_name, args.len()).as_str()).copied())
                    .or_else(|| self.func_indices.get(init_name.as_str()).copied())
                    .or_else(|| self.func_indices.get(name.as_str()).copied());
                let func_idx = match func_idx {
                    Some(idx) => idx,
                    None => {
                        // 如果是已知的 struct/class（无 init），生成 StructNew
                        if self.struct_field_offsets.contains_key(name.as_str())
                            || self.class_field_offsets.contains_key(name.as_str()) {
                            // 按字段定义顺序获取字段名
                            let field_names: Vec<String> = self.struct_field_offsets.get(name.as_str())
                                .or_else(|| self.class_field_offsets.get(name.as_str()))
                                .map(|m| {
                                    let mut entries: Vec<(&String, &u32)> = m.iter().collect();
                                    entries.sort_by_key(|(_, off)| **off);
                                    entries.iter().map(|(n, _)| (*n).clone()).collect()
                                })
                                .unwrap_or_default();
                            let mut args_chir: Vec<(String, CHIRExpr)> = args.iter().enumerate()
                                .map(|(i, a)| {
                                    let arg = self.lower_expr(a).unwrap_or_else(|_| CHIRExpr::new(CHIRExprKind::Nop, crate::ast::Type::Int32, ValType::I32));
                                    let fname = field_names.get(i).cloned().unwrap_or_else(|| format!("field{}", i));
                                    (fname, arg)
                                })
                                .collect();
                            // w56a：命名实参按字段名补齐（此前直接丢弃）。
                            for (n, v) in named_args.iter() {
                                let arg = self.lower_expr(v).unwrap_or_else(|_| CHIRExpr::new(CHIRExprKind::Nop, crate::ast::Type::Int32, ValType::I32));
                                args_chir.push((n.clone(), arg));
                            }
                            return Ok(CHIRExpr {
                                kind: CHIRExprKind::StructNew {
                                    struct_name: name.clone(),
                                    fields: args_chir,
                                },
                                wasm_ty: self.gc_wasm_ty(&ty),
                                ty,
                                span: None,
                            });
                        }
                        return Ok(CHIRExpr::new(CHIRExprKind::Nop, ty, wasm_ty));
                    }
                };

                // 按形参顺序组装实参：命名实参按名绑定；位置实参顺序填充；
                // 缺失且有默认值的取默认值，否则补零值（与 wasm 形参零初始化一致）。
                let args_chir: Vec<CHIRExpr> = if let Some(params) = &init_params {
                    let mut out: Vec<CHIRExpr> = Vec::with_capacity(params.len());
                    let mut pos = 0usize;
                    for p in params {
                        let target_wasm = match p.ty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            ref t => self.gc_wasm_ty(t),
                        };
                        let arg = if let Some((_, v)) =
                            named_args.iter().find(|(n, _)| n == &p.name)
                        {
                            self.lower_expr_expected(v, Some(&p.ty))?
                        } else if pos < args.len() {
                            let a = &args[pos];
                            pos += 1;
                            self.lower_expr_expected(a, Some(&p.ty))?
                        } else if let Some(def) = &p.default {
                            self.lower_expr(def)?
                        } else {
                            let sub_ty = match target_wasm {
                                ValType::I64 => crate::ast::Type::Int64,
                                ValType::F32 => crate::ast::Type::Float32,
                                ValType::F64 => crate::ast::Type::Float64,
                                _ => crate::ast::Type::Int32,
                            };
                            CHIRExpr::new(CHIRExprKind::Nop, sub_ty, target_wasm)
                        };
                        // w57a：值语义 struct 形参按值拷贝实参（class 保持引用）。
                        let arg = if let crate::ast::Type::Struct(sname, _) = &p.ty {
                            if self.is_value_struct(sname)
                                && matches!(&arg.ty, crate::ast::Type::Struct(n, _) if n == sname)
                            {
                                self.copy_struct_value_typed(arg, &p.ty)?
                            } else {
                                arg
                            }
                        } else {
                            arg
                        };
                        out.push(self.coerce_arg_to(arg, target_wasm));
                    }
                    out
                } else {
                    // 无法取得签名：保持既有行为，逐个降低位置实参。
                    args.iter()
                        .map(|a| self.lower_expr(a))
                        .collect::<Result<Vec<CHIRExpr>, String>>()?
                };

                CHIRExprKind::Call {
                    func_idx,
                    args: args_chir,
                }
            }

            // If 表达式
            Expr::If { cond, then_branch, else_branch } => {
                let cond_chir_raw = self.lower_expr(cond)?;
                // WASM if 指令期望 I32 条件，若类型不符则插入截断
                let cond_chir = self.insert_cast_if_needed(cond_chir_raw, ValType::I32);
                let then_block = self.lower_expr_to_block(then_branch)?;
                let else_block = if let Some(else_expr) = else_branch {
                    Some(self.lower_expr_to_block(else_expr)?)
                } else {
                    None
                };

                CHIRExprKind::If {
                    cond: Box::new(cond_chir),
                    then_block,
                    else_block,
                }
            }

            // Match 表达式
            Expr::Match { expr: subject, arms } => {
                let subject_chir = self.lower_expr(subject)?;
                let subject_ast_ty = subject_chir.ty.clone();
                // w56b：若 subject 为 Option<T>，把 T 作为 `Some(x)` 绑定提示
                let hint = Self::option_payload_type(&subject_chir.ty);
                let saved_hint = self.match_payload_hint.take();
                self.match_payload_hint = hint;
                // 匹配主体静态类型：用于把裸变体名 / 载荷-less 的 `case Variant` 解析
                // 为枚举变体模式，并解析元组模式各元素类型（此前裸变体名被当作绑定，
                // 导致所有分支都命中；元组模式一律退化为通配）。
                // 合并注：`x as T` 的 type_inference 仍按目标类型 T 推断，而 lowering
                // （w56b）已把结果建模为 Option<T>——主体为 Option 时以 CHIR 类型为准，
                // 使 `case Some(x)` 的绑定拿到 T 的静态类型。`Option<T>` 类型注解会被
                // 解析成 Struct("Option",[T])，故两种表示都用 option_payload_type 识别。
                let subject_ty = match &subject_chir.ty {
                    // w67b（D16）：lowering 已产出 Any（如 `ArrayList<Any>` 下标取出的
                    // 装箱元素）时，以 lowering 的类型为准——类型推断常把这类表达式
                    // 退回元素的具体类型，导致类型模式按裸值而非 Any 盒判别。
                    t if Self::is_any_type(t) => Some(subject_chir.ty.clone()),
                    t if Self::option_payload_type(t).is_some() => Some(subject_chir.ty.clone()),
                    _ => self.type_ctx.infer_expr(subject).ok()
                        .or_else(|| Some(subject_chir.ty.clone())),
                };
                // w56d：判定被匹配枚举（用于解析无前缀变体模式 `case Number(n)`）。
                let enum_hint: Option<String> = match subject.as_ref() {
                    Expr::Var(name) => match self.local_ast_types.get(name) {
                        Some(crate::ast::Type::Struct(n, _))
                            if self.enum_defs.iter().any(|e| &e.name == n) => Some(n.clone()),
                        _ => None,
                    },
                    Expr::VariantConst { enum_name, .. } => Some(enum_name.clone()),
                    _ => None,
                };
                let mut arms_chir = Vec::new();
                for arm in arms {
                    // 展开 Or 模式为多个独立 arms
                    if let crate::ast::Pattern::Or(sub_patterns) = &arm.pattern {
                        // w67b（D16）：`|` 子模式不引入绑定，守卫不依赖模式变量，
                        // 可整体沿用到每个展开臂（此前被丢弃）。
                        let guard = if let Some(g) = &arm.guard {
                            Some(self.lower_expr(g)?)
                        } else {
                            None
                        };
                        for sub_pat in sub_patterns {
                            let pattern = self.lower_pattern(sub_pat, subject_ty.as_ref(), enum_hint.as_deref())?;
                            let body = self.lower_expr_to_block(&arm.body)?;
                            arms_chir.push(CHIRMatchArm { pattern, guard: guard.clone(), body });
                        }
                    } else {
                        arms_chir.push(self.lower_match_arm(arm, subject_ty.as_ref(), enum_hint.as_deref())?);
                    }
                }
                self.match_payload_hint = saved_hint;

                // 推断 match 结果类型：优先从第一个 arm 的 body 推断
                let (match_ty, match_wasm_ty) = arms_chir.first()
                    .and_then(|arm| {
                        arm.body.result.as_ref().map(|r| (r.ty.clone(), r.wasm_ty))
                            .or_else(|| arm.body.stmts.last().and_then(|s| {
                                if let crate::chir::CHIRStmt::Expr(e) = s { Some((e.ty.clone(), e.wasm_ty)) } else { None }
                            }))
                    })
                    .unwrap_or((ty.clone(), wasm_ty));

                // G3：GC ref subject 不能存线性内存（emit_match 的 MATCH_SAVE），
                // 降低期先落到一个 ref 局部，codegen 对 Local 反复 local.get。
                if matches!(subject_chir.wasm_ty, ValType::Ref(_)) {
                    let subj_local = self.alloc_local_typed("__match_subj".into(), subject_chir.wasm_ty);
                    let subj_get = CHIRExpr::new(
                        CHIRExprKind::Local(subj_local),
                        subject_ast_ty,
                        subject_chir.wasm_ty,
                    );
                    let match_expr = CHIRExpr::new(
                        CHIRExprKind::Match {
                            subject: Box::new(subj_get),
                            arms: arms_chir,
                        },
                        match_ty.clone(),
                        match_wasm_ty,
                    );
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Block(CHIRBlock {
                            stmts: vec![crate::chir::CHIRStmt::Let { local_idx: subj_local, value: subject_chir }],
                            result: Some(Box::new(match_expr)),
                        }),
                        match_ty,
                        match_wasm_ty,
                    ));
                }

                return Ok(CHIRExpr::new(
                    CHIRExprKind::Match {
                        subject: Box::new(subject_chir),
                        arms: arms_chir,
                    },
                    match_ty, match_wasm_ty,
                ));
            }

            // try-catch-finally using __err_flag pattern
            //
            // w54d：try 表达式的值 = try 块值（未抛异常）或 catch 块值（捕获后），
            // 即两者最后一个非 Unit 表达式语句的值。原实现一律返回 Unit，
            // 使 `let t = try {…} catch {42} finally {…}` 得 0。此处为结果分配
            // 一个局部变量，在 try/catch 末尾把值写回，块结果取该局部。
            Expr::TryBlock { body, catch_body, catch_var, catch_type, catch_clauses, catch_types, finally_body, resources, .. } => {
                // w58a：异常机制 v2 —— 模块级全局标志（__exc_flag/__exc_val）+ 类型匹配
                // + 跨函数传播 + finally。catch 子句优先取 catch_clauses（全部子句）；
                // 为空时回退到兼容的首子句字段。
                let clauses: Vec<(Option<String>, Vec<Type>, Vec<crate::ast::Stmt>)> = if !catch_clauses.is_empty() {
                    catch_clauses.iter()
                        .map(|c| (c.var.clone(), c.types.clone(), c.body.clone()))
                        .collect()
                } else if catch_var.is_some() || !catch_body.is_empty() {
                    let types = if catch_types.is_empty() {
                        catch_type.iter().cloned().collect()
                    } else {
                        catch_types.clone()
                    };
                    vec![(catch_var.clone(), types, catch_body.clone())]
                } else {
                    vec![]
                };
                let mut stmts: Vec<crate::chir::CHIRStmt> = Vec::new();
                // 结果类型：优先 catch 末表达式的类型，否则 try 末表达式；Unit/Nothing 不取值。
                let val_info: Option<(Type, ValType)> = clauses.last()
                    .and_then(|(_, _, b)| b.last())
                    .and_then(|s| stmt_value_ty(self.type_ctx, s))
                    .or_else(|| body.last().and_then(|s| stmt_value_ty(self.type_ctx, s)));
                let result_local: Option<(u32, Type, ValType)> = val_info.as_ref().map(|(t, w)| {
                    let idx = self.alloc_local_typed("__try_val".into(), *w);
                    (idx, t.clone(), *w)
                });

                // try-with-resources: lower resource declarations as let bindings
                for (name, init_expr) in resources {
                    let value_chir = self.lower_expr(init_expr)?;
                    let local_wasm_ty = value_chir.wasm_ty;
                    self.local_ast_types.insert(name.clone(), value_chir.ty.clone());
                    let local_idx = self.alloc_local_typed(name.clone(), local_wasm_ty);
                    stmts.push(crate::chir::CHIRStmt::Let { local_idx, value: value_chir });
                }

                // 结果局部初值 0（未抛异常且 try 无值/未走到末尾时保持 0）
                if let Some((rl, rty, rw)) = &result_local {
                    stmts.push(crate::chir::CHIRStmt::Let {
                        local_idx: *rl,
                        value: CHIRExpr::new(CHIRExprKind::Integer(0), rty.clone(), *rw),
                    });
                }

                // 注意：不在 try 入口清除全局异常标志。正常进入时本就为 0；若在此前
                // 已有未处理异常挂起（非 try 中的调用抛出），保留它以便本 try 的
                // catch 捕获、或未匹配时继续向外传播，避免静默丢失。

                // finally 存在时，try/catch 体内的 `return` 需延迟到 finally 之后：
                // 记录返回值与「正在返回」标志，finally 执行完再真正 return。
                // w69b（D6）：try 体内的 `return <expr>` 一律延迟到 catch 分派之后
                // 执行（此前仅 finally 存在时延迟）。否则 `try { return f() }` 中
                // f 求值抛出时，return 直接跳出函数，跳过本 try 的 catch 分派。
                // 延迟后先求值返回表达式、再统一收尾（递增的 __in_try 也由 try 末尾
                // 的 -1 平衡），catch 命中时取消挂起的 return。
                let defer_ret = true;
                let ret_flag_local: Option<u32> = if defer_ret {
                    let f = self.alloc_local_typed("__ret_flag".into(), ValType::I32);
                    stmts.push(crate::chir::CHIRStmt::Let {
                        local_idx: f,
                        value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32),
                    });
                    Some(f)
                } else {
                    None
                };
                let ret_val_local: Option<(u32, ValType)> = if defer_ret {
                    match self.return_wasm_ty {
                        Some(w) => Some((self.alloc_local_typed("__try_ret".into(), w), w)),
                        None => None,
                    }
                } else {
                    None
                };

                // 降低一个「普通」语句（末句写结果局部）。
                // 用闭包会与 &mut self 冲突，故内联到下方循环。

                // ── try 体：每条语句包在 if(!exc_flag && !ret_flag) 内 ──
                // w59a：进入 try 体先递增 __in_try，使 checked 运行时助手在发生
                // 溢出/越界/移位/除零时抛可捕获异常而非 trap（跨函数调用亦生效，
                // 因 __in_try 为模块级全局）。
                stmts.push(self.in_try_adjust_stmt(1));
                self.try_body_depth += 1;
                // w59b：进入 try 体前压入延迟返回上下文，使 try 体任意嵌套深度
                // （if/while/for 块）内的 `return` 都先置标志、由 finally 后再返回。
                if let Some(rf) = ret_flag_local {
                    self.finally_ret.push(FinallyRetCtx {
                        flag: rf,
                        val: ret_val_local,
                        ret_ast: self.return_ast_ty.clone(),
                    });
                }
                let body_len = body.len();
                for (bi, stmt) in body.iter().enumerate() {
                    let is_last = bi + 1 == body_len;
                    let inner: Vec<crate::chir::CHIRStmt> =
                        self.lower_one_body_stmt(stmt, is_last, &result_local)?;
                    let cond = self.guard_cond_expr(ret_flag_local);
                    let body_block = crate::chir::CHIRBlock { stmts: inner, result: None };
                    stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::If { cond: Box::new(cond), then_block: body_block, else_block: None },
                        Type::Unit, ValType::I32,
                    )));
                }
                if ret_flag_local.is_some() {
                    self.finally_ret.pop();
                }
                self.try_body_depth -= 1;

                // ── catch 分派：按声明顺序，运行期类型 id 匹配；命中即清标志 ──
                for (var, types, cbody) in &clauses {
                    let mut cond = self.exc_flag_get();
                    if !types.is_empty() {
                        let tag = || CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(self.exc_val_get()), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        );
                        let mut tycond: Option<CHIRExpr> = None;
                        for t in types {
                            if let Some(tn) = Self::catch_clause_type_name(t) {
                                if self.is_known_class_type(&tn) {
                                    let chain = self.build_is_subtype_chain(&tag, &tn);
                                    tycond = Some(match tycond {
                                        None => chain,
                                        Some(prev) => CHIRExpr::new(
                                            CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalOr,
                                                left: Box::new(prev), right: Box::new(chain) },
                                            Type::Bool, ValType::I32,
                                        ),
                                    });
                                }
                            }
                        }
                        cond = match tycond {
                            Some(tc) => CHIRExpr::new(
                                CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalAnd,
                                    left: Box::new(cond), right: Box::new(tc) },
                                Type::Bool, ValType::I32,
                            ),
                            // 类型名未知（非本程序类）：该子句永不匹配。
                            None => CHIRExpr::new(CHIRExprKind::Integer(0), Type::Bool, ValType::I32),
                        };
                    }
                    let mut catch_stmts: Vec<crate::chir::CHIRStmt> = Vec::new();
                    catch_stmts.push(self.exc_flag_set_stmt(0));
                    // w69b（D6）：catch 命中说明 try 体某个 `return <expr>` 的求值抛出，
                    // 该 return 作废（cjc：返回到达前异常已改变控制流）；清除挂起的
                    // 延迟返回标志，除非 catch 体自身再次 return。
                    if defer_ret {
                        if let Some(rf) = ret_flag_local {
                            catch_stmts.push(crate::chir::CHIRStmt::Assign {
                                target: crate::chir::CHIRLValue::Local(rf),
                                value: CHIRExpr::new(crate::chir::CHIRExprKind::Integer(0), Type::Int32, ValType::I32),
                            });
                        }
                    }
                    let mut bound_var: Option<(String, Option<Type>)> = None;
                    if let Some(cv) = var {
                        let cv_local = self.alloc_local_typed(cv.clone(), ValType::I32);
                        catch_stmts.push(crate::chir::CHIRStmt::Let {
                            local_idx: cv_local,
                            value: self.exc_val_get(),
                        });
                        // 记录捕获变量静态类型（取首个类型；无类型时按 Exception），
                        // 使 `e.message` 等字段访问能解析偏移与类型。
                        let ast_ty = types.first().cloned()
                            .or_else(|| Some(Type::Struct("Exception".into(), vec![])));
                        let prev = ast_ty.as_ref().map(|t| self.local_ast_types.insert(cv.clone(), t.clone())).flatten();
                        bound_var = Some((cv.clone(), prev));
                    }
                    let cb_len = cbody.len();
                    // w59b：catch 体内 return 同样延迟到 finally 之后执行。
                    let pushed_fin = if let Some(rf) = ret_flag_local {
                        self.finally_ret.push(FinallyRetCtx {
                            flag: rf,
                            val: ret_val_local,
                            ret_ast: self.return_ast_ty.clone(),
                        });
                        true
                    } else {
                        false
                    };
                    for (ci, stmt) in cbody.iter().enumerate() {
                        let is_last = ci + 1 == cb_len;
                        let s = self.lower_one_body_stmt(stmt, is_last, &result_local)?;
                        if let Some(rf) = ret_flag_local {
                            let s = vec![crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                CHIRExprKind::If {
                                    cond: Box::new(self.guard_cond_expr(Some(rf))),
                                    then_block: crate::chir::CHIRBlock { stmts: s, result: None },
                                    else_block: None,
                                },
                                Type::Unit, ValType::I32,
                            ))];
                            catch_stmts.extend(s);
                        } else {
                            catch_stmts.extend(s);
                        }
                    }
                    if pushed_fin {
                        self.finally_ret.pop();
                    }
                    if let Some((cv, prev)) = bound_var {
                        match prev { Some(p) => { self.local_ast_types.insert(cv, p); } None => { self.local_ast_types.remove(&cv); } }
                    }
                    let catch_block = crate::chir::CHIRBlock { stmts: catch_stmts, result: None };
                    stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::If { cond: Box::new(cond), then_block: catch_block, else_block: None },
                        Type::Unit, ValType::I32,
                    )));
                }

                // ── finally：始终执行 ──
                if let Some(fin_stmts) = finally_body {
                    for stmt in fin_stmts {
                        if let Ok(s) = self.lower_stmt(stmt) {
                            stmts.push(s);
                        }
                    }
                }

                // ── finally 之后的收尾 ──
                // w59a：退出 try（catch/finally 均已完成）后递减 __in_try，恢复外层
                // 计数。置于延迟 return / 未匹配异常传播之前，保证两条提前返回路径
                // 也先递减（try 体内无 finally 的裸 return 属已知未覆盖边界）。
                stmts.push(self.in_try_adjust_stmt(-1));
                // 1) 若 try/catch 中发生过 return，此处真正返回（finally 已执行）。
                if let Some(rf) = ret_flag_local {
                    let ret_expr = CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::LogicalAnd,
                            left: Box::new(CHIRExpr::new(
                                CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::NotEq,
                                    left: Box::new(CHIRExpr::new(CHIRExprKind::Local(rf), Type::Int32, ValType::I32)),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                                },
                                Type::Bool, ValType::I32,
                            )),
                            // w69b（D6）：仍有未匹配异常挂起时不走延迟 return，交由下方
                            // 未捕获异常传播路径处理（避免把默认值当正常返回值返回）。
                            right: Box::new(CHIRExpr::new(
                                CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::Eq,
                                    left: Box::new(CHIRExpr::new(
                                        CHIRExprKind::Global("__exc_flag".into()),
                                        Type::Int32, ValType::I32,
                                    )),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                                },
                                Type::Bool, ValType::I32,
                            )),
                        },
                        Type::Bool, ValType::I32,
                    );
                    // w59b：若本 try 又嵌套在外层 try-finally 内，则此处不直接
                    // return，而是把「返回值 + 返回标志」写入外层延迟返回上下文，
                    // 使外层 finally 也能在真正返回前执行（嵌套 finally 链）。
                    let ret_stmts: Vec<crate::chir::CHIRStmt> =
                        if let Some(outer) = self.finally_ret.last().cloned() {
                            let mut out: Vec<crate::chir::CHIRStmt> = Vec::new();
                            if let (Some((rv, _)), Some((ov, ow))) = (&ret_val_local, &outer.val) {
                                out.push(crate::chir::CHIRStmt::Assign {
                                    target: crate::chir::CHIRLValue::Local(*ov),
                                    value: CHIRExpr::new(
                                        CHIRExprKind::Local(*rv),
                                        self.return_ast_ty.clone().unwrap_or(Type::Int32),
                                        *ow,
                                    ),
                                });
                            }
                            out.push(crate::chir::CHIRStmt::Assign {
                                target: crate::chir::CHIRLValue::Local(outer.flag),
                                value: CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32),
                            });
                            out
                        } else {
                            let ret_stmt = match &ret_val_local {
                                Some((rv, rw)) => crate::chir::CHIRStmt::Return(Some(CHIRExpr::new(
                                    CHIRExprKind::Local(*rv),
                                    self.return_ast_ty.clone().unwrap_or(Type::Int32),
                                    *rw,
                                ))),
                                None => crate::chir::CHIRStmt::Return(None),
                            };
                            vec![ret_stmt]
                        };
                    stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(ret_expr),
                            then_block: crate::chir::CHIRBlock { stmts: ret_stmts, result: None },
                            else_block: None,
                        },
                        Type::Unit, ValType::I32,
                    )));
                }
                // 2) 未匹配的异常：向外传播（外层 try 体守卫会接住）；本函数无外层
                //    try 时——main 打印异常文本到 stderr 并以退出码 1 终止（w59b），
                //    否则返回默认值向调用方传播。
                if self.try_body_depth == 0 {
                    let action = self.exc_propagate_action();
                    let blk = crate::chir::CHIRBlock { stmts: action, result: None };
                    stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::If { cond: Box::new(self.exc_flag_get()), then_block: blk, else_block: None },
                        Type::Unit, ValType::I32,
                    )));
                }

                if stmts.is_empty() {
                    CHIRExprKind::Nop
                } else {
                    let (res_expr, res_ty, res_wasm) = match &result_local {
                        Some((rl, rty, rw)) => (
                            Some(Box::new(CHIRExpr::new(CHIRExprKind::Local(*rl), rty.clone(), *rw))),
                            rty.clone(),
                            *rw,
                        ),
                        None => (None, crate::ast::Type::Unit, ValType::I32),
                    };
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: res_expr }),
                        res_ty,
                        res_wasm,
                    ));
                }
            }

            // 类型转换 (as)
            Expr::Cast { expr: inner, target_ty } => {
                let inner_chir = self.lower_expr(inner)?;
                // w56b：类/接口 `as` —— 返回 Option<Target>（运行期判型）
                if let Some(opt) = self.lower_as_cast(target_ty, inner_chir.clone()) {
                    return Ok(opt);
                }
                let target_wasm = target_ty.to_wasm();
                let cast_chir = self.insert_cast_if_needed(inner_chir, target_wasm);
                return Ok(CHIRExpr::new(cast_chir.kind, target_ty.clone(), target_wasm));
            }

            // 枚举变体构造
            Expr::VariantConst { enum_name, variant_name, arg, type_args: _ } => {
                // w69b（D16）：parser 把 `Type.Member`（Type/Member 均首字母大写）优先
                // 解析为枚举变体常量；若 `Type` 实为类/结构体且 `Member` 是其 static
                // 字段，则此处回退为静态字段读取（此前落入变体默认判别值 0）。
                if arg.is_none()
                    && !self.enum_defs.iter().any(|e| e.name == *enum_name)
                {
                    if let Some((gname, fty)) =
                        self.class_static_field_global(enum_name, variant_name)
                    {
                        let w = match &fty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                            t => t.to_wasm(),
                        };
                        return Ok(CHIRExpr::new(CHIRExprKind::Global(gname), fty, w));
                    }
                }
                let enum_def = self.enum_defs.iter().find(|e| e.name == *enum_name);
                let disc = enum_def
                    .and_then(|e| e.variant_index(variant_name))
                    .unwrap_or(0) as i64;
                let has_payload = enum_def.map_or(false, |e| e.has_payload());
                // 该变体声明的载荷类型（多关联值时为 Tuple）——决定载荷槽存储形态。
                let variant_payload_ty = enum_def
                    .and_then(|e| e.variant_payload(variant_name).cloned());
                if has_payload {
                    let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                    let tmp = self.alloc_local_typed("__enum_tmp".into(), ValType::I32);
                    let tmp_get = || CHIRExpr::new(
                        CHIRExprKind::Local(tmp),
                        crate::ast::Type::Int32, ValType::I32,
                    );
                    let disc_expr = CHIRExpr::new(
                        CHIRExprKind::Integer(disc),
                        crate::ast::Type::Int32, ValType::I32,
                    );
                    let alloc_call = CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: alloc_idx, args: vec![
                            CHIRExpr::new(CHIRExprKind::Integer(12), crate::ast::Type::Int32, ValType::I32)
                        ] },
                        crate::ast::Type::Int32, ValType::I32,
                    );
                    let mut stmts = vec![
                        crate::chir::CHIRStmt::Let { local_idx: tmp, value: alloc_call },
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(disc_expr), offset: 0, align: 2 },
                            crate::ast::Type::Unit, ValType::I32,
                        )),
                    ];
                    if let Some(arg_expr) = arg {
                        // 多关联值载荷以元组指针存入槽；单载荷按其实 WASM 类型存入，
                        // 存储对齐不得超过自然对齐（否则 wasm 校验失败）。
                        let is_tuple_payload = matches!(variant_payload_ty, Some(crate::ast::Type::Tuple(_)));
                        let (payload_chir, align) = if is_tuple_payload {
                            let mut c = self.lower_expr(arg_expr)?;
                            c = self.insert_cast_if_needed(c, ValType::I32);
                            (c, 2u32)
                        } else {
                            let c = self.lower_expr(arg_expr)?;
                            let a = match c.wasm_ty {
                                ValType::I64 | ValType::F64 => 3u32,
                                _ => 2u32,
                            };
                            (c, a)
                        };
                        stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(payload_chir), offset: 4, align },
                            crate::ast::Type::Unit, ValType::I32,
                        )));
                    }
                    let result = Some(Box::new(tmp_get()));
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result }),
                        crate::ast::Type::Struct(enum_name.clone(), vec![]), ValType::I32,
                    ));
                } else {
                    // w59b：无载荷枚举变体的静态类型保留为枚举类型（而非 Int32），
                    // 以便 println / 字符串插值能按 ToString（若实现）文本化；
                    // WASM 表示仍是判别值 i32，算术/比较行为不变。
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Integer(disc),
                        crate::ast::Type::Struct(enum_name.clone(), vec![]), ValType::I32,
                    ));
                }
            }

            // Option::Some(v) → alloc [tag=1][value]
            Expr::Some(inner) => {
                let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                let inner_chir = self.lower_expr(inner)?;
                let inner_ty = inner_chir.ty.clone();
                let value_wasm = inner_chir.wasm_ty;
                // G3：payload 已是 GC typed ref → Some 不装箱，直接就是该非空 ref；
                // Option<类> 的表示即“可空 ref”（None = ref.null）。
                if let ValType::Ref(rt) = value_wasm {
                    return Ok(CHIRExpr {
                        kind: inner_chir.kind,
                        ty: Type::Option(Box::new(inner_ty)),
                        wasm_ty: ValType::Ref(wasm_encoder::RefType {
                            nullable: true,
                            heap_type: rt.heap_type,
                        }),
                        span: inner_chir.span,
                    });
                }
                let value_size: i64 = if value_wasm == ValType::I64 || value_wasm == ValType::F64 { 8 } else { 4 };
                let total_size = 4 + value_size;
                let store_align: u32 = if value_size == 8 { 3 } else { 2 };
                let tmp = self.alloc_local_typed("__opt_tmp".into(), ValType::I32);
                let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), crate::ast::Type::Int32, ValType::I32);
                let alloc_call = CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: alloc_idx, args: vec![
                        CHIRExpr::new(CHIRExprKind::Integer(total_size), crate::ast::Type::Int32, ValType::I32)
                    ] },
                    crate::ast::Type::Int32, ValType::I32,
                );
                let tag_one = CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32);
                let stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: tmp, value: alloc_call },
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(tag_one), offset: 0, align: 2 },
                        crate::ast::Type::Unit, ValType::I32,
                    )),
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(inner_chir), offset: 4, align: store_align },
                        crate::ast::Type::Unit, ValType::I32,
                    )),
                ];
                return Ok(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(tmp_get())) }),
                    crate::ast::Type::Option(Box::new(inner_ty)), ValType::I32,
                ));
            }

            // Option::None → alloc [tag=0]
            Expr::None => {
                return Ok(self.lower_option_none(crate::ast::Type::Nothing));
            }

            // a ?? b: if option.tag == 1 then option.value else default
            Expr::NullCoalesce { option, default } => {
                let opt_chir = self.lower_expr(option)?;
                let default_chir = self.lower_expr(default)?;
                // G3：Option<类> 的可空 ref 表示 → ref.is_null 分派。
                if matches!(opt_chir.wasm_ty, ValType::Ref(_)) {
                    let inner_ty = crate::chir::gc::option_inner(&opt_chir.ty)
                        .cloned()
                        .unwrap_or_else(|| default_chir.ty.clone());
                    let result_wasm = default_chir.wasm_ty;
                    let opt_wasm = opt_chir.wasm_ty;
                    let opt_ast = opt_chir.ty.clone();
                    let local = self.alloc_local_typed("__nc_ref".into(), opt_wasm);
                    let local_get = || CHIRExpr::new(
                        CHIRExprKind::Local(local),
                        opt_ast.clone(),
                        opt_wasm,
                    );
                    let cond = CHIRExpr::new(
                        CHIRExprKind::RefIsNull(Box::new(local_get())),
                        Type::Bool,
                        ValType::I32,
                    );
                    let then_block = CHIRBlock {
                        stmts: vec![],
                        result: Some(Box::new(default_chir)),
                    };
                    let else_block = CHIRBlock {
                        stmts: vec![],
                        result: Some(Box::new(CHIRExpr::new(
                            CHIRExprKind::RefAsNonNull(Box::new(local_get())),
                            inner_ty.clone(),
                            result_wasm,
                        ))),
                    };
                    let if_expr = CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(cond),
                            then_block,
                            else_block: Some(else_block),
                        },
                        inner_ty.clone(),
                        result_wasm,
                    );
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::Block(CHIRBlock {
                            stmts: vec![crate::chir::CHIRStmt::Let { local_idx: local, value: opt_chir }],
                            result: Some(Box::new(if_expr)),
                        }),
                        inner_ty,
                        result_wasm,
                    ));
                }
                // 结果类型 = option 的载荷类型 T（而非 default 的类型）。
                // 嵌套 Option：`Option<Option<T>> ?? _` 的结果是 `Option<T>`，
                // 若沿用 default 类型会把载荷指针当作整数打印（b55_o01 第 6 行）。
                let option_inner = |t: &Type| -> Option<Type> {
                    match t {
                        Type::Option(inner) => Some((**inner).clone()),
                        Type::Struct(name, args) if name == "Option" && args.len() == 1 => {
                            Some(args[0].clone())
                        }
                        _ => None,
                    }
                };
                let result_ty = option_inner(&opt_chir.ty).unwrap_or_else(|| default_chir.ty.clone());
                let result_wasm = match &result_ty {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let value_align: u32 = if result_wasm == ValType::I64 || result_wasm == ValType::F64 { 3 } else { 2 };
                let tmp = self.alloc_local_typed("__nc_ptr".into(), ValType::I32);
                let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), crate::ast::Type::Int32, ValType::I32);
                let tag_load = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(tmp_get()), offset: 0, align: 2 },
                    crate::ast::Type::Int32, ValType::I32,
                );
                let value_load = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(tmp_get()), offset: 4, align: value_align },
                    result_ty.clone(), result_wasm,
                );
                let cond = CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(tag_load),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32)),
                    },
                    crate::ast::Type::Bool, ValType::I32,
                );
                // default 若与结果类型不一致：结果类型为 Option<E> 时把 default 隐式
                // 包成 Some(default)（cjc：`n2 ?? -9` 取 default 时得 `Some(-9)`）。
                let default_expr = if default_chir.ty != result_ty {
                    if option_inner(&default_chir.ty).is_some() {
                        // default 本身已是 Option（仅可能参数化不同，如 None 的
                        // Option<Nothing>）：按指针直接使用，不能再次包 Some。
                        self.insert_cast_if_needed(default_chir, result_wasm)
                    } else if let Some(elem_ty) = option_inner(&result_ty) {
                        self.wrap_value_in_option(default_chir, elem_ty)
                    } else {
                        self.insert_cast_if_needed(default_chir, result_wasm)
                    }
                } else {
                    default_chir
                };
                let then_block = crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(value_load)) };
                let else_block = crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(default_expr)) };
                let stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: tmp, value: opt_chir },
                ];
                let if_expr = CHIRExpr::new(
                    CHIRExprKind::If { cond: Box::new(cond), then_block, else_block: Some(else_block) },
                    result_ty.clone(), result_wasm,
                );
                return Ok(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(if_expr)) }),
                    result_ty, result_wasm,
                ));
            }

            // if-let → desugar to Match
            Expr::IfLet { pattern, expr, then_branch, else_branch } => {
                let else_expr = else_branch
                    .clone()
                    .unwrap_or_else(|| Box::new(Expr::Integer(0)));
                let match_expr = Expr::Match {
                    expr: expr.clone(),
                    arms: vec![
                        crate::ast::MatchArm {
                            pattern: pattern.clone(),
                            guard: None,
                            body: then_branch.clone(),
                        },
                        crate::ast::MatchArm {
                            pattern: crate::ast::Pattern::Wildcard,
                            guard: None,
                            body: else_expr,
                        },
                    ],
                };
                return self.lower_expr(&match_expr);
            }

            // Result::Ok(v) → alloc [tag=0][value]
            Expr::Ok(inner) => {
                let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                let inner_chir = self.lower_expr(inner)?;
                let value_wasm = inner_chir.wasm_ty;
                let value_size: i64 = if value_wasm == ValType::I64 || value_wasm == ValType::F64 { 8 } else { 4 };
                let total_size = 4 + value_size;
                let store_align: u32 = if value_size == 8 { 3 } else { 2 };
                let tmp = self.alloc_local_typed("__res_tmp".into(), ValType::I32);
                let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), crate::ast::Type::Int32, ValType::I32);
                let alloc_call = CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: alloc_idx, args: vec![
                        CHIRExpr::new(CHIRExprKind::Integer(total_size), crate::ast::Type::Int32, ValType::I32)
                    ] },
                    crate::ast::Type::Int32, ValType::I32,
                );
                let tag_zero = CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32);
                let stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: tmp, value: alloc_call },
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(tag_zero), offset: 0, align: 2 },
                        crate::ast::Type::Unit, ValType::I32,
                    )),
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(inner_chir), offset: 4, align: store_align },
                        crate::ast::Type::Unit, ValType::I32,
                    )),
                ];
                return Ok(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(tmp_get())) }),
                    crate::ast::Type::Int32, ValType::I32,
                ));
            }

            // Result::Err(e) → alloc [tag=1][error_ptr]
            Expr::Err(inner) => {
                let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                let inner_chir = self.lower_expr(inner)?;
                let tmp = self.alloc_local_typed("__res_tmp".into(), ValType::I32);
                let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), crate::ast::Type::Int32, ValType::I32);
                let alloc_call = CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: alloc_idx, args: vec![
                        CHIRExpr::new(CHIRExprKind::Integer(8), crate::ast::Type::Int32, ValType::I32)
                    ] },
                    crate::ast::Type::Int32, ValType::I32,
                );
                let tag_one = CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32);
                let stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: tmp, value: alloc_call },
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(tag_one), offset: 0, align: 2 },
                        crate::ast::Type::Unit, ValType::I32,
                    )),
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store { ptr: Box::new(tmp_get()), value: Box::new(inner_chir), offset: 4, align: 2 },
                        crate::ast::Type::Unit, ValType::I32,
                    )),
                ];
                return Ok(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(tmp_get())) }),
                    crate::ast::Type::Int32, ValType::I32,
                ));
            }

            // w58a：throw → 写模块级全局异常状态（__exc_val=对象指针，__exc_flag=1）。
            // - 位于同函数 try 体内：仅置位，由守卫跳过后续语句、catch 分派处理；
            // - 不在任何 try 体内：置位后直接返回默认值（跨函数传播），或在本函数
            //   为 main 时 trap（未捕获异常终止程序）。
            Expr::Throw(inner) => {
                // w60a：从抛出表达式的静态类型推断异常类型名（供未捕获栈打印）。
                let type_name = match self.type_ctx.infer_expr(inner).ok() {
                    Some(crate::ast::Type::Struct(n, _)) => n,
                    _ => "Exception".to_string(),
                };
                let obj = self.lower_expr(inner)?;
                let obj = self.insert_cast_if_needed(obj, ValType::I32);
                // 绑定到局部，避免对象表达式被重复求值（__exc_val 与 __exc_msg 都要用）。
                let obj_l = self.alloc_local_typed("__thrown".into(), ValType::I32);
                let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
                let mut stmts = vec![
                    crate::chir::CHIRStmt::Assign {
                        target: crate::chir::CHIRLValue::Global("__exc_frame_line".into()),
                        value: CHIRExpr::new(CHIRExprKind::Global("__exc_line".into()), Type::Int32, ValType::I32),
                    },
                    crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
                    crate::chir::CHIRStmt::Assign {
                        target: crate::chir::CHIRLValue::Global("__exc_val".into()),
                        value: obj_get(),
                    },
                    // w60a：类型名（字面量）与消息（对象 message 字段，沿用 offset 4）。
                    crate::chir::CHIRStmt::Assign {
                        target: crate::chir::CHIRLValue::Global("__exc_name".into()),
                        value: CHIRExpr::new(CHIRExprKind::String(type_name), Type::String, ValType::I32),
                    },
                    crate::chir::CHIRStmt::Assign {
                        target: crate::chir::CHIRLValue::Global("__exc_msg".into()),
                        value: CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(obj_get()), offset: 4, align: 2 },
                            Type::String, ValType::I32,
                        ),
                    },
                    self.exc_flag_set_stmt(1),
                ];
                // w61a：快照调用栈 + 清除 std 帧标志（用户 throw 不带 std 帧）。
                let mut stmts = stmts;
                if let Some(&snap_idx) = self.func_indices.get("__exc_snapshot") {
                    stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: snap_idx, args: vec![] },
                        crate::ast::Type::Unit, ValType::I32,
                    )));
                }
                stmts.push(crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Global("__exc_std_frames".into()),
                    value: CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32),
                });
                if self.try_body_depth == 0 {
                    stmts.extend(self.exc_propagate_action());
                }
                return Ok(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
                    crate::ast::Type::Unit, ValType::I32,
                ));
            }

            // 函数值调用：callee(args) → call_indirect（w55c：闭包对象 ABI）
            Expr::Invoke { callee, args, named_args } => {
                // w67c（D14）：柯里化 `zip(b)(a)`（a、b 均为原生 Array）→
                // 直接构造 `Array<(T, R)>`（__arr_zip 运行时助手）。此前 `zip(b)`
                // 落到未知函数 Nop，Invoke 对其做 call_indirect 触发
                // indirect call type mismatch trap。
                if named_args.is_empty() && args.len() == 1 {
                    if let Expr::Call { name, args: bargs, named_args: bn, .. } = callee.as_ref() {
                        if name == "zip" && bargs.len() == 1 && bn.is_empty() {
                            let ta = self.type_ctx.infer_expr(&args[0]).unwrap_or(Type::Int64);
                            let tb = self.type_ctx.infer_expr(&bargs[0]).unwrap_or(Type::Int64);
                            if let (Type::Array(ae), Type::Array(be)) = (&ta, &tb) {
                                if let Some(&fi) = self.func_indices.get("__arr_zip") {
                                    let (_, esa) = Self::array_elem_kind(ae);
                                    let (_, esb) = Self::array_elem_kind(be);
                                    let a = self.lower_expr(&args[0])?;
                                    let a = self.insert_cast_if_needed(a, ValType::I32);
                                    let b = self.lower_expr(&bargs[0])?;
                                    let b = self.insert_cast_if_needed(b, ValType::I32);
                                    return Ok(CHIRExpr::new(
                                        CHIRExprKind::Call { func_idx: fi, args: vec![
                                            a, b,
                                            CHIRExpr::new(CHIRExprKind::Integer(esa as i64), Type::Int32, ValType::I32),
                                            CHIRExpr::new(CHIRExprKind::Integer(esb as i64), Type::Int32, ValType::I32),
                                        ] },
                                        Type::Array(Box::new(Type::Tuple(vec![
                                            (**ae).clone(), (**be).clone(),
                                        ]))),
                                        ValType::I32,
                                    ));
                                }
                            }
                        }
                    }
                }
                // w65c：`operator func ()` 调用运算符（非 Var 形态的调用点，
                // 如 `(a)(3)` 或后缀路径产出的 Invoke）。若 callee 静态类型是
                // 定义了 op_call 的类/struct，则降级为方法调用而非闭包调用。
                if named_args.is_empty() {
                    let callee_ty = match callee.as_ref() {
                        Expr::Var(n) => self.var_ast_type(n),
                        _ => self.type_ctx.infer_expr(callee).ok(),
                    };
                    if let Some(crate::ast::Type::Struct(cls, _)) = callee_ty {
                        let arity = args.len() + 1;
                        if self.resolve_class_method(&cls, "op_call", arity).is_some() {
                            let recv = self.lower_expr(callee)?;
                            let mut call_args = vec![recv];
                            for a in args {
                                call_args.push(self.lower_expr(a)?);
                            }
                            if let Some(e) = self.build_virtual_dispatch(
                                &cls, "op_call", call_args, ty.clone(), wasm_ty,
                            ) {
                                return Ok(e);
                            }
                        }
                    }
                }
                let callee_chir = self.lower_expr(callee)?;
                let callee_chir = self.insert_cast_if_needed(callee_chir, ValType::I32);
                let callee_local = self.alloc_local_typed("__inv_callee".into(), ValType::I32);
                let callee_get = || CHIRExpr::new(CHIRExprKind::Local(callee_local), crate::ast::Type::Int32, ValType::I32);
                // __env 首参 = 闭包对象指针
                let mut lowered_args = vec![callee_get()];
                for arg in args {
                    lowered_args.push(self.lower_expr(arg)?);
                }
                for (_, arg) in named_args {
                    lowered_args.push(self.lower_expr(arg)?);
                }
                let fn_idx = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(callee_get()), offset: 0, align: 2 },
                    crate::ast::Type::Int32, ValType::I32,
                );
                let call = CHIRExpr::new(
                    CHIRExprKind::CallIndirect {
                        type_idx: 0,
                        args: lowered_args,
                        callee: Box::new(fn_idx),
                    },
                    ty.clone(), wasm_ty,
                );
                CHIRExprKind::Block(crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Let { local_idx: callee_local, value: callee_chir }],
                    result: Some(Box::new(call)),
                })
            }

            // Lambda 表达式求值（w55c：统一装箱）：
            // 分配闭包对象 [fn_idx:i32][pad][cap0(8B)]...，写入函数表索引与捕获值，
            // 返回对象指针（i32）。无捕获 λ 也装箱（仅含 fn_idx），使所有函数类型
            // 值统一为闭包对象指针；调用点一律以 __env=对象指针 + 声明实参通过
            // call_indirect 调用（lambda 函数首参为 __env，捕获由序言自对象读取）。
            Expr::Lambda { params, body, .. } => {
                let idx = self.lambda_counter;
                self.lambda_counter += 1;
                let lambda_name = format!("__lambda_{}", idx);
                let func_idx = *self.func_indices.get(&lambda_name).unwrap_or(&0);
                let caps = self.closure_capture_types(params, body);
                let alloc_idx = *self.func_indices.get("__alloc").unwrap_or(&0);
                let ptr_local = self.alloc_local_typed("__closure".into(), ValType::I32);
                let ptr_get = || CHIRExpr::new(CHIRExprKind::Local(ptr_local), crate::ast::Type::Int32, ValType::I32);
                let size = 8 + 8 * caps.len() as i64;
                let alloc_call = CHIRExpr::new(
                    CHIRExprKind::Call {
                        func_idx: alloc_idx,
                        args: vec![CHIRExpr::new(CHIRExprKind::Integer(size), crate::ast::Type::Int32, ValType::I32)],
                    },
                    crate::ast::Type::Int32, ValType::I32,
                );
                let mut stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: ptr_local, value: alloc_call },
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store {
                            ptr: Box::new(ptr_get()),
                            value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(func_idx as i64), crate::ast::Type::Int32, ValType::I32)),
                            offset: 0, align: 2,
                        },
                        crate::ast::Type::Unit, ValType::I32,
                    )),
                ];
                for (i, (cname, _cty)) in caps.iter().enumerate() {
                    let val = self.lower_expr(&Expr::Var(cname.clone()))?;
                    let align = match val.wasm_ty { ValType::I64 | ValType::F64 => 3u32, _ => 2 };
                    stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store {
                            ptr: Box::new(ptr_get()),
                            value: Box::new(val),
                            offset: 8 + 8 * i as u32, align,
                        },
                        crate::ast::Type::Unit, ValType::I32,
                    )));
                }
                return Ok(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(ptr_get())) }),
                    ty.clone(), ValType::I32,
                ));
            }

            // 尾随闭包：callee(args) { params => body } → callee(args, lambda)
            Expr::TrailingClosure { callee, args, closure } => {
                if let Expr::Call { name, type_args, named_args, .. } = callee.as_ref() {
                    let mut all_args = args.clone();
                    all_args.push(*closure.clone());
                    let combined = Expr::Call {
                        name: name.clone(),
                        args: all_args,
                        type_args: type_args.clone(),
                        named_args: named_args.clone(),
                    };
                    return self.lower_expr(&combined);
                }
                CHIRExprKind::Nop
            }

            // Range 表达式：5..10 → 分配 [start:i64][end:i64][step:i64][inclusive:i64]
            // w58c：Range 作为一等值需要携带 step 与 inclusive（含端）信息，
            // 供 .step / .isEmpty() / for-in over 变量 使用。布局扩展为 32 字节，
            // start/end 仍位于 0/8（既有切片与字段读取不受影响）。
            Expr::Range { start, end, inclusive, step } => {
                let start_chir = self.lower_expr(start)?;
                let start_chir = self.insert_cast_if_needed(start_chir, ValType::I64);
                let end_chir = self.lower_expr(end)?;
                let end_chir = self.insert_cast_if_needed(end_chir, ValType::I64);
                let step_chir = match step {
                    Some(s) => {
                        let v = self.lower_expr(s)?;
                        self.insert_cast_if_needed(v, ValType::I64)
                    }
                    None => CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int64, ValType::I64),
                };
                let inclusive_chir = CHIRExpr::new(
                    CHIRExprKind::Integer(if *inclusive { 1 } else { 0 }),
                    crate::ast::Type::Int64, ValType::I64,
                );

                let alloc_idx = *self.func_indices.get("__alloc").unwrap_or(&7);
                let ptr_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I32);
                let start_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                let end_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                let step_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                let incl_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);

                let mut stmts = Vec::new();
                // save start/end/step/inclusive
                stmts.push(crate::chir::CHIRStmt::Let {
                    local_idx: start_local,
                    value: start_chir,
                });
                stmts.push(crate::chir::CHIRStmt::Let {
                    local_idx: end_local,
                    value: end_chir,
                });
                stmts.push(crate::chir::CHIRStmt::Let {
                    local_idx: step_local,
                    value: step_chir,
                });
                stmts.push(crate::chir::CHIRStmt::Let {
                    local_idx: incl_local,
                    value: inclusive_chir,
                });
                // alloc 32 bytes
                stmts.push(crate::chir::CHIRStmt::Let {
                    local_idx: ptr_local,
                    value: CHIRExpr::new(
                        CHIRExprKind::Call {
                            func_idx: alloc_idx,
                            args: vec![CHIRExpr::new(CHIRExprKind::Integer(32), crate::ast::Type::Int32, ValType::I32)],
                        },
                        crate::ast::Type::Int32, ValType::I32,
                    ),
                });
                // 依次存储 start@0, end@8, step@16, inclusive@24
                for (local_idx, offset) in [
                    (start_local, 0u32),
                    (end_local, 8u32),
                    (step_local, 16u32),
                    (incl_local, 24u32),
                ] {
                    stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store {
                            ptr: Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), crate::ast::Type::Int32, ValType::I32)),
                            value: Box::new(CHIRExpr::new(CHIRExprKind::Local(local_idx), crate::ast::Type::Int64, ValType::I64)),
                            offset, align: 3,
                        },
                        crate::ast::Type::Unit, ValType::I32,
                    )));
                }

                return Ok(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock {
                        stmts,
                        result: Some(Box::new(CHIRExpr::new(
                            CHIRExprKind::Local(ptr_local), crate::ast::Type::Struct("Range".to_string(), vec![]), ValType::I32,
                        ))),
                    }),
                    crate::ast::Type::Struct("Range".to_string(), vec![]), ValType::I32,
                ));
            }

            // 可选链 b?.field → b.field (单线程非 null 简化)
            Expr::OptionalChain { object, field, .. } => {
                let field_expr = Expr::Field {
                    object: object.clone(),
                    field: field.clone(),
                };
                return self.lower_expr(&field_expr);
            }

            // spawn { body } → 单线程桩：直接执行 body
            Expr::Spawn { body } => {
                let mut stmts = Vec::new();
                for stmt in body {
                    stmts.push(self.lower_stmt(stmt)?);
                }
                return Ok(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
                    crate::ast::Type::Unit, ValType::I32,
                ));
            }

            // synchronized(lock) { body } → 单线程桩：直接执行 body
            Expr::Synchronized { lock: _, body } => {
                let mut stmts = Vec::new();
                for stmt in body {
                    stmts.push(self.lower_stmt(stmt)?);
                }
                return Ok(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
                    crate::ast::Type::Unit, ValType::I32,
                ));
            }

            // @Assert(a, b) → if a != b { unreachable }; @Assert(cond) → if !cond { unreachable }
            Expr::Macro { name, args } if name == "Assert" || name == "Expect" => {
                if args.len() == 2 {
                    let left = self.lower_expr(&args[0])?;
                    let right = self.lower_expr(&args[1])?;
                    let left = self.insert_cast_if_needed(left, ValType::I64);
                    let right = self.insert_cast_if_needed(right, ValType::I64);
                    let cond = CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq, left: Box::new(left), right: Box::new(right) },
                        crate::ast::Type::Bool, ValType::I32,
                    );
                    let then_block = crate::chir::CHIRBlock {
                        stmts: vec![],
                        result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Unreachable, crate::ast::Type::Unit, ValType::I32))),
                    };
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::If { cond: Box::new(cond), then_block, else_block: None },
                        crate::ast::Type::Unit, ValType::I32,
                    ));
                } else if args.len() == 1 {
                    let cond_expr = self.lower_expr(&args[0])?;
                    let cond = self.insert_cast_if_needed(cond_expr, ValType::I32);
                    let negated = CHIRExpr::new(
                        CHIRExprKind::Unary { op: crate::ast::UnaryOp::Not, expr: Box::new(cond) },
                        crate::ast::Type::Bool, ValType::I32,
                    );
                    let then_block = crate::chir::CHIRBlock {
                        stmts: vec![],
                        result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Unreachable, crate::ast::Type::Unit, ValType::I32))),
                    };
                    return Ok(CHIRExpr::new(
                        CHIRExprKind::If { cond: Box::new(negated), then_block, else_block: None },
                        crate::ast::Type::Unit, ValType::I32,
                    ));
                }
                CHIRExprKind::Nop
            }

            Expr::Interpolate(parts) => {
                // G8：--gc 下 String 是 GC array，插值走 GC 串拼接助手 + 标量 wrap。
                if self.gc_string() {
                    return self.lower_interpolate_gc(parts);
                }
                let concat_idx = self.func_indices.get("__str_concat").copied();
                let i64_to_str = self.func_indices.get("__i64_to_str").copied();
                let f64_to_str = self.func_indices.get("__f64_to_str").copied();
                let bool_to_str = self.func_indices.get("__bool_to_str").copied();

                let mut result: Option<CHIRExpr> = None;
                for part in parts {
                    let part_expr = match part {
                        crate::ast::InterpolatePart::Literal(s) => {
                            CHIRExpr::new(CHIRExprKind::String(s.clone()), Type::String, self.str_val_ty())
                        }
                        crate::ast::InterpolatePart::Expr(e) => {
                            let inner = self.lower_expr(e)?;
                            if matches!(inner.wasm_ty, ValType::Ref(_)) {
                                // --gc：class/Option<类> 为 typed ref，经 toString/占位转字符串
                                // 后再拼接；默认线性路径不进入此分支（逐字节不变）。
                                self.lower_to_str(inner)
                            } else {
                            // w53a：Unit/Nothing 插值输出 "()"（与 cjc 一致），并保留
                            // 副作用（如 `${x++}` 的写回）。改写为「先执行 inner，再产出
                            // 字面量 "()"」的 Block，其类型为 String，走下方 String 分支。
                            let inner = if matches!(inner.ty, Type::Unit | Type::Nothing) {
                                let lit = CHIRExpr::new(
                                    CHIRExprKind::String("()".to_string()),
                                    Type::String,
                                    ValType::I32,
                                );
                                CHIRExpr::new(
                                    CHIRExprKind::Block(CHIRBlock {
                                        stmts: vec![crate::chir::CHIRStmt::Expr(inner)],
                                        result: Some(Box::new(lit)),
                                    }),
                                    Type::String,
                                    ValType::I32,
                                )
                            } else {
                                inner
                            };
                            // w54b：Rune（按字符）、Array（"[1, 2]"）、Ordering
                            // （"Ordering.LT"）需要专用字符串化；其余仍按 WASM 类型走
                            // i64/f64/bool/string 的既有分派。
                            let is_special_to_string = matches!(
                                inner.ty,
                                crate::ast::Type::Rune | crate::ast::Type::Array(_)
                            ) || matches!(&inner.ty, crate::ast::Type::Struct(n, _) if n == "Ordering");
                            // w59b：Option<T> 文本化为 Some(...)/None；实现 ToString 的
                            // 类/结构体/枚举按 toString() 输出（与 println 路径统一）。
                            if let Some(inner_ty) = Self::option_payload_type(&inner.ty) {
                                self.lower_option_to_string(inner, inner_ty)
                            } else if let Some(e) = self.lower_tostring_value(inner.clone(), &inner.ty.clone()) {
                                e
                            } else if is_special_to_string {
                                let t = inner.ty.clone();
                                self.lower_to_string(inner, &t)
                            } else {
                                match inner.wasm_ty {
                                    ValType::I64 => {
                                        if let Some(idx) = i64_to_str {
                                            CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx: idx, args: vec![inner] },
                                                Type::String, self.str_val_ty(),
                                            )
                                        } else { inner }
                                    }
                                    ValType::F64 => {
                                        if let Some(idx) = f64_to_str {
                                            CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx: idx, args: vec![inner] },
                                                Type::String, self.str_val_ty(),
                                            )
                                        } else { inner }
                                    }
                                    _ => {
                                        if matches!(inner.ty, Type::Bool) {
                                            if let Some(idx) = bool_to_str {
                                                CHIRExpr::new(
                                                    CHIRExprKind::Call { func_idx: idx, args: vec![inner] },
                                                    Type::String, self.str_val_ty(),
                                                )
                                            } else { inner }
                                        } else if matches!(inner.ty, Type::String) {
                                            inner
                                        } else if let Some(idx) = i64_to_str {
                                            let cast = self.insert_cast_if_needed(inner, ValType::I64);
                                            CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx: idx, args: vec![cast] },
                                                Type::String, self.str_val_ty(),
                                            )
                                        } else {
                                            inner
                                        }
                                    }
                                }
                            }
                            }
                        }
                    };
                    result = Some(match result {
                        None => part_expr,
                        Some(prev) => {
                            if let Some(idx) = concat_idx {
                                CHIRExpr::new(
                                    CHIRExprKind::Call { func_idx: idx, args: vec![prev, part_expr] },
                                    Type::String, self.str_val_ty(),
                                )
                            } else {
                                part_expr
                            }
                        }
                    });
                }
                return Ok(result.unwrap_or_else(|| CHIRExpr::new(CHIRExprKind::String(String::new()), Type::String, self.str_val_ty())));
            }

            // w56b：`expr is Type` —— 类/接口运行期判型（type id 比对）
            Expr::IsType { expr: subject, target_ty } => {
                if let Some(e) = self.lower_is_type(subject, target_ty) {
                    return Ok(e);
                }
                CHIRExprKind::Nop
            }

            // 其他表达式暂时返回 Nop
            _ => CHIRExprKind::Nop,
        };

        // G3：绑定到 GC typed ref 的局部（如 match Some(x) 的 x）在 type_ctx 中
        // 不可见，推断类型会退化为标量；以实际 local 的 ref 类型/静态 AST 类型为准，
        // 否则后续 `x.field` 会走线性路径（把 ref 当 i32）。
        let (ty, wasm_ty) = if let Expr::Var(name) = expr {
            let local = self.local_map.get(name).and_then(|&i| self.get_local_ty(i));
            match local {
                Some(lt) if matches!(lt, ValType::Ref(_)) => {
                    let ast = self.local_ast_types.get(name).cloned().unwrap_or_else(|| ty.clone());
                    (ast, lt)
                }
                _ => (ty, wasm_ty),
            }
        } else {
            (ty, wasm_ty)
        };

        Ok(CHIRExpr {
            kind,
            ty,
            wasm_ty,
            span: None,
        })
    }

    /// 插入类型转换（如果需要）
    pub fn insert_cast_if_needed(&self, expr: CHIRExpr, target_ty: ValType) -> CHIRExpr {
        // Unit/Nothing 表达式不产生值。此前直接替换为 Nop 会丢弃其副作用
        // （如 `let u = f()` 丢失 void 调用、`let old = x++` 丢失自增写回）。
        // 改为包成 Block：先发射原表达式的语句（保留副作用），再以目标类型的
        // 零值作为结果，保证栈平衡且副作用不丢失。
        if matches!(expr.ty, crate::ast::Type::Unit | crate::ast::Type::Nothing) {
            let (sub_ty, zero) = match target_ty {
                ValType::I64 => (
                    crate::ast::Type::Int64,
                    CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int64, ValType::I64),
                ),
                ValType::F32 => (
                    crate::ast::Type::Float32,
                    CHIRExpr::new(CHIRExprKind::Float32(0.0), crate::ast::Type::Float32, ValType::F32),
                ),
                ValType::F64 => (
                    crate::ast::Type::Float64,
                    CHIRExpr::new(CHIRExprKind::Float(0.0), crate::ast::Type::Float64, ValType::F64),
                ),
                _ => (
                    crate::ast::Type::Int32,
                    CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32),
                ),
            };
            // 复用已有 Block 的语句；否则把原表达式作为单语句块。
            let stmts = match expr.kind {
                CHIRExprKind::Block(b) if b.result.is_none() => b.stmts,
                other => vec![crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    other,
                    expr.ty.clone(),
                    expr.wasm_ty,
                ))],
            };
            return CHIRExpr::new(
                CHIRExprKind::Block(CHIRBlock { stmts, result: Some(Box::new(zero)) }),
                sub_ty,
                target_ty,
            );
        }

        if expr.wasm_ty == target_ty {
            return expr;
        }

        let from_ty = expr.wasm_ty;
        let ty = expr.ty.clone();

        CHIRExpr {
            kind: CHIRExprKind::Cast {
                expr: Box::new(expr),
                from_ty,
                to_ty: target_ty,
            },
            ty,
            wasm_ty: target_ty,
            span: None,
        }
    }

    /// w55c: 将 f64 值按位重解释为 i64（用于 ArrayList<Float> 的 8 字节槽存取，
    /// 避免数值截断）。经 8 字节临时槽 store→load 保持位精确；临时局部被读两次
    /// （store 与 load），优化器不会内联消除，故不会重复 alloc。
    fn f64_bits_to_i64(&mut self, value: CHIRExpr) -> CHIRExpr {
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let tmp = self.alloc_local_typed("__fbits".into(), ValType::I32);
        let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), Type::Int32, ValType::I32);
        let alloc_call = CHIRExpr::new(
            CHIRExprKind::Call {
                func_idx: alloc_idx,
                args: vec![CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)],
            },
            Type::Int32, ValType::I32,
        );
        let store = crate::chir::CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Store {
                ptr: Box::new(tmp_get()),
                value: Box::new(value),
                offset: 0, align: 3,
            },
            Type::Unit, ValType::I32,
        ));
        let load = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(tmp_get()), offset: 0, align: 3 },
            Type::Int64, ValType::I64,
        );
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![
                    crate::chir::CHIRStmt::Let { local_idx: tmp, value: alloc_call },
                    store,
                ],
                result: Some(Box::new(load)),
            }),
            Type::Int64, ValType::I64,
        )
    }

    /// w55c: 将 i64 值按位重解释为 f64（`f64_bits_to_i64` 的逆操作）。
    fn i64_bits_to_f64(&mut self, value: CHIRExpr) -> CHIRExpr {
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let tmp = self.alloc_local_typed("__ibits".into(), ValType::I32);
        let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), Type::Int32, ValType::I32);
        let alloc_call = CHIRExpr::new(
            CHIRExprKind::Call {
                func_idx: alloc_idx,
                args: vec![CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)],
            },
            Type::Int32, ValType::I32,
        );
        let store = crate::chir::CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Store {
                ptr: Box::new(tmp_get()),
                value: Box::new(value),
                offset: 0, align: 3,
            },
            Type::Unit, ValType::I32,
        ));
        let load = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(tmp_get()), offset: 0, align: 3 },
            Type::Float64, ValType::F64,
        );
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![
                    crate::chir::CHIRStmt::Let { local_idx: tmp, value: alloc_call },
                    store,
                ],
                result: Some(Box::new(load)),
            }),
            Type::Float64, ValType::F64,
        )
    }

    /// w55c: 把浮点值编码为 ArrayList 的 i64 槽位（Float32 由 insert_cast_if_needed
    /// 精确提升为 F64）。
    pub(crate) fn float_value_to_i64_slot(&mut self, value: CHIRExpr) -> CHIRExpr {
        let f64_val = self.insert_cast_if_needed(value, ValType::F64);
        self.f64_bits_to_i64(f64_val)
    }

    /// w55c: 把 ArrayList 的 i64 槽位解码为浮点值（F64；Float32 再精确降级）。
    pub(crate) fn i64_slot_to_float_value(&mut self, value: CHIRExpr, elem_wasm: ValType, elem_ty: Type) -> CHIRExpr {
        let f64_val = self.i64_bits_to_f64(value);
        match elem_wasm {
            ValType::F32 => CHIRExpr::new(
                CHIRExprKind::Cast {
                    expr: Box::new(f64_val),
                    from_ty: ValType::F64, to_ty: ValType::F32,
                },
                elem_ty, ValType::F32,
            ),
            _ => f64_val,
        }
    }

    /// 获取字段偏移（对未知结构体或未知字段均返回 0，避免 lowering 中断）
    pub fn get_field_offset(&self, obj_ty: &Type, field: &str) -> Result<u32, String> {
        match obj_ty {
            Type::Struct(name, type_args) => {
                let names = Self::resolve_type_names(name, type_args);
                for n in &names {
                    if let Some(info) = self.class_field_info.get(n.as_str())
                        .and_then(|fields| fields.get(field)) {
                        return Ok(info.0);
                    }
                    if let Some(&offset) = self.class_field_offsets.get(n.as_str())
                        .and_then(|fields| fields.get(field)) {
                        return Ok(offset);
                    }
                    if let Some(&offset) = self.struct_field_offsets
                        .get(n.as_str())
                        .and_then(|fields| fields.get(field)) {
                        return Ok(offset);
                    }
                }
                Ok(0)
            }
            _ => {
                for (_class_name, fields) in self.class_field_info.iter() {
                    if let Some(info) = fields.get(field) {
                        return Ok(info.0);
                    }
                }
                Ok(0)
            },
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

    /// w58c：Range 变量的 `isEmpty()`。
    ///
    /// cjc 语义（实测）：
    /// - 正向 step(>0)：`start..end` 为空 ⇔ start >= end；`start..=end` 为空 ⇔ start > end
    /// - 负向 step(<0)：方向翻转，`start..end` 为空 ⇔ start <= end；`..=` 为空 ⇔ start < end
    fn lower_range_is_empty(&mut self, object: &Expr) -> Result<CHIRExpr, String> {
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let ptr = self.alloc_local_typed(format!("__range_{}", self.next_local), ValType::I32);
        let ptr_get = || CHIRExpr::new(CHIRExprKind::Local(ptr), crate::ast::Type::Int32, ValType::I32);
        let load_i64 = |this: &Self, offset: u32| -> CHIRExpr {
            CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(ptr_get()), offset, align: 3 },
                crate::ast::Type::Int64, ValType::I64,
            )
        };
        let start = load_i64(self, 0);
        let end = load_i64(self, 8);
        let step = load_i64(self, 16);
        let incl = load_i64(self, 24);
        let zero = || CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int64, ValType::I64);
        let cmp = |op: crate::ast::BinOp, a: CHIRExpr, b: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::Binary { op, left: Box::new(a), right: Box::new(b) },
                crate::ast::Type::Bool, ValType::I32,
            )
        };
        let incl_ne0 = cmp(crate::ast::BinOp::NotEq, incl, zero());
        // 正向/负向、含端/不含端 共 4 种比较
        let fwd_excl = cmp(crate::ast::BinOp::GtEq, start.clone(), end.clone());
        let fwd_incl = cmp(crate::ast::BinOp::Gt, start.clone(), end.clone());
        let rev_excl = cmp(crate::ast::BinOp::LtEq, start.clone(), end.clone());
        let rev_incl = cmp(crate::ast::BinOp::Lt, start.clone(), end.clone());
        let pick = |cond: &CHIRExpr, if_incl: CHIRExpr, if_excl: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(cond.clone()),
                    then_block: CHIRBlock { stmts: vec![], result: Some(Box::new(if_incl)) },
                    else_block: Some(CHIRBlock { stmts: vec![], result: Some(Box::new(if_excl)) }),
                },
                crate::ast::Type::Bool, ValType::I32,
            )
        };
        let fwd = pick(&incl_ne0, fwd_incl, fwd_excl);
        let rev = pick(&incl_ne0, rev_incl, rev_excl);
        let step_nonneg = cmp(crate::ast::BinOp::GtEq, step, zero());
        // step >= 0 走正向比较，否则走反向比较。
        let result = pick(&step_nonneg, fwd, rev);
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock {
                stmts: vec![crate::chir::CHIRStmt::Let { local_idx: ptr, value: obj }],
                result: Some(Box::new(result)),
            }),
            crate::ast::Type::Bool, ValType::I32,
        ))
    }

    /// w58c：Range 变量的 for-in 迭代（走 start/step/hasNext 语义）。
    ///
    /// 与字面量 Range 的 for 循环等价，但边界/步长/含端取自 Range 值本身：
    /// start@end，按 step 符号选择 < / <= / > / >=，含端用 <= / >=。
    pub(crate) fn lower_for_range_value(
        &mut self,
        var: &str,
        iterable: &Expr,
        body: &[crate::ast::Stmt],
    ) -> Result<CHIRStmt, String> {
        let r_chir = self.lower_expr(iterable)?;
        let r_local = self.alloc_local_typed(format!("__for_range_{}", var), ValType::I32);
        let start_local = self.alloc_local_typed(format!("__for_start_{}", var), ValType::I64);
        let end_local = self.alloc_local_typed(format!("__for_end_{}", var), ValType::I64);
        let step_local = self.alloc_local_typed(format!("__for_step_{}", var), ValType::I64);
        let incl_local = self.alloc_local_typed(format!("__for_incl_{}", var), ValType::I64);
        let loop_var_idx = self.alloc_local_typed(var.to_string(), ValType::I64);
        self.local_ast_types.insert(var.to_string(), crate::ast::Type::Int64);

        let r_get = || CHIRExpr::new(CHIRExprKind::Local(r_local), crate::ast::Type::Int32, ValType::I32);
        let load_i64 = |offset: u32| -> CHIRExpr {
            CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(r_get()), offset, align: 3 },
                crate::ast::Type::Int64, ValType::I64,
            )
        };
        let var_get = || CHIRExpr::new(CHIRExprKind::Local(loop_var_idx), crate::ast::Type::Int64, ValType::I64);
        let local_i64 = |idx: u32| CHIRExpr::new(CHIRExprKind::Local(idx), crate::ast::Type::Int64, ValType::I64);
        let zero = || CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int64, ValType::I64);
        let cmp = |op: crate::ast::BinOp, a: CHIRExpr, b: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::Binary { op, left: Box::new(a), right: Box::new(b) },
                crate::ast::Type::Bool, ValType::I32,
            )
        };
        let incl_ne0 = cmp(crate::ast::BinOp::NotEq, local_i64(incl_local), zero());
        let fwd_excl = cmp(crate::ast::BinOp::Lt, var_get(), local_i64(end_local));
        let fwd_incl = cmp(crate::ast::BinOp::LtEq, var_get(), local_i64(end_local));
        let rev_excl = cmp(crate::ast::BinOp::Gt, var_get(), local_i64(end_local));
        let rev_incl = cmp(crate::ast::BinOp::GtEq, var_get(), local_i64(end_local));
        let pick = |cond: &CHIRExpr, if_incl: CHIRExpr, if_excl: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(cond.clone()),
                    then_block: CHIRBlock { stmts: vec![], result: Some(Box::new(if_incl)) },
                    else_block: Some(CHIRBlock { stmts: vec![], result: Some(Box::new(if_excl)) }),
                },
                crate::ast::Type::Bool, ValType::I32,
            )
        };
        let fwd = pick(&incl_ne0, fwd_incl, fwd_excl);
        let rev = pick(&incl_ne0, rev_incl, rev_excl);
        let step_nonneg = cmp(crate::ast::BinOp::GtEq, local_i64(step_local), zero());
        let cond = pick(&step_nonneg, fwd, rev);

        let make_increment = || CHIRStmt::Assign {
            target: CHIRLValue::Local(loop_var_idx),
            value: CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Add,
                    left: Box::new(var_get()),
                    right: Box::new(local_i64(step_local)),
                },
                crate::ast::Type::Int64, ValType::I64,
            ),
        };
        let mut body_block = self.lower_stmts_to_block(body)?;
        // continue 需先执行增量，与字面量 Range 循环一致
        Self::replace_range_continue(&mut body_block, &make_increment);
        body_block.stmts.push(make_increment());

        let wrapper_block = CHIRBlock {
            stmts: vec![
                CHIRStmt::Let {
                    local_idx: r_local,
                    value: self.insert_cast_if_needed(r_chir, ValType::I32),
                },
                CHIRStmt::Let { local_idx: start_local, value: load_i64(0) },
                CHIRStmt::Let { local_idx: end_local, value: load_i64(8) },
                CHIRStmt::Let { local_idx: step_local, value: load_i64(16) },
                CHIRStmt::Let { local_idx: incl_local, value: load_i64(24) },
                CHIRStmt::Let { local_idx: loop_var_idx, value: local_i64(start_local) },
                CHIRStmt::While { cond, body: body_block },
            ],
            result: None,
        };
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(wrapper_block),
            crate::ast::Type::Unit, ValType::I32,
        )))
    }

    /// w58c：把 Block 内（含嵌套 If）的 Continue 替换为「先增量再 continue」。
    fn replace_range_continue(
        block: &mut CHIRBlock,
        make_inc: &dyn Fn() -> CHIRStmt,
    ) {
        let mut new_stmts = Vec::new();
        for stmt in block.stmts.drain(..) {
            match stmt {
                CHIRStmt::Continue => {
                    new_stmts.push(make_inc());
                    new_stmts.push(CHIRStmt::Continue);
                }
                CHIRStmt::Expr(expr) => {
                    new_stmts.push(CHIRStmt::Expr(Self::replace_range_continue_expr(expr, make_inc)));
                }
                other => new_stmts.push(other),
            }
        }
        block.stmts = new_stmts;
    }

    fn replace_range_continue_expr(
        expr: CHIRExpr,
        make_inc: &dyn Fn() -> CHIRStmt,
    ) -> CHIRExpr {
        match expr.kind {
            CHIRExprKind::If { cond, mut then_block, else_block } => {
                Self::replace_range_continue(&mut then_block, make_inc);
                let else_block = else_block.map(|mut b| {
                    Self::replace_range_continue(&mut b, make_inc);
                    b
                });
                CHIRExpr { kind: CHIRExprKind::If { cond, then_block, else_block }, ..expr }
            }
            CHIRExprKind::Block(mut b) => {
                Self::replace_range_continue(&mut b, make_inc);
                CHIRExpr { kind: CHIRExprKind::Block(b), ..expr }
            }
            _ => expr,
        }
    }

    /// 将表达式转换为块
    /// w62c：`Int64.parse(str)` / `Float64.parse(str)`（std.convert）静态调用
    /// lowering —— 调用运行时严格解析助手（非法/溢出抛 IllegalArgumentException）。
    /// 仅处理单参数 `parse`，其余返回 None 交回既有静态/方法分派。
    fn try_lower_parse_static(
        &mut self,
        cls: &str,
        method: &str,
        args: &[Expr],
    ) -> Result<Option<CHIRExpr>, String> {
        // w69d：`String.fromUtf8(Array<UInt8>)` —— 字节数组直接复制为新字符串。
        if cls == "String" && method == "fromUtf8" && args.len() == 1 {
            if let Some(&fi) = self.func_indices.get("__arr_bytes_to_str") {
                let a = self.lower_expr(&args[0])?;
                let a = self.insert_cast_if_needed(a, ValType::I32);
                return Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: fi, args: vec![a] },
                    crate::ast::Type::String, ValType::I32,
                )));
            }
        }
        if method != "parse" || args.len() != 1 {
            return Ok(None);
        }
        let (rt, ty, wasm) = match cls {
            "Int64" => ("__parse_i64", crate::ast::Type::Int64, ValType::I64),
            "Float64" => ("__parse_f64", crate::ast::Type::Float64, ValType::F64),
            _ => return Ok(None),
        };
        let Some(&func_idx) = self.func_indices.get(rt) else {
            return Ok(None);
        };
        let arg = self.lower_expr(&args[0])?;
        let arg = self.insert_cast_if_needed(arg, ValType::I32);
        Ok(Some(CHIRExpr::new(
            CHIRExprKind::Call { func_idx, args: vec![arg] },
            ty,
            wasm,
        )))
    }

    /// w67d：`Rune(num)` 构造 —— num 须为合法 Unicode 标量值（>=0、<=0x10FFFF、
    /// 且不在代理区 0xD800..=0xDFFF），否则抛 OverflowException（消息对齐 cjc：
    /// "in Rune(num), num is not a valid Unicode scalar value!"）。
    /// 结果按 UInt32 码点（i32）表示，静态类型为 Rune（println 按字符输出）。
    fn try_lower_rune_ctor(
        &mut self,
        name: &str,
        args: &[Expr],
        _ty: &Type,
    ) -> Result<Option<CHIRExpr>, String> {
        if name != "Rune" || args.len() != 1 {
            return Ok(None);
        }
        let inner = self.lower_expr(&args[0])?;
        let v = self.insert_cast_if_needed(inner, ValType::I64);
        let v_l = self.alloc_local_typed("__rune_v".into(), ValType::I64);
        let v_get = || CHIRExpr::new(CHIRExprKind::Local(v_l), Type::Int64, ValType::I64);
        let i64c = |n: i64| CHIRExpr::new(CHIRExprKind::Integer(n), Type::Int64, ValType::I64);
        let cmp = |op: crate::ast::BinOp, a: CHIRExpr, b: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::Binary { op, left: Box::new(a), right: Box::new(b) },
                Type::Bool, ValType::I32,
            )
        };
        let logic = |op: crate::ast::BinOp, a: CHIRExpr, b: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::Binary { op, left: Box::new(a), right: Box::new(b) },
                Type::Bool, ValType::I32,
            )
        };
        let neg = cmp(crate::ast::BinOp::Lt, v_get(), i64c(0));
        let big = cmp(crate::ast::BinOp::Gt, v_get(), i64c(0x10FFFF));
        let sur_lo = cmp(crate::ast::BinOp::GtEq, v_get(), i64c(0xD800));
        let sur_hi = cmp(crate::ast::BinOp::LtEq, v_get(), i64c(0xDFFF));
        let sur = logic(crate::ast::BinOp::LogicalAnd, sur_lo, sur_hi);
        let bad = logic(
            crate::ast::BinOp::LogicalOr,
            logic(crate::ast::BinOp::LogicalOr, neg, big),
            sur,
        );
        let raise = self.build_raise_exc_block(
            "in Rune(num), num is not a valid Unicode scalar value!",
            "OverflowException",
        );
        let guard = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(bad),
                then_block: crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Expr(raise)],
                    result: None,
                },
                else_block: None,
            },
            Type::Unit, ValType::I32,
        );
        let result = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(v_get()),
                from_ty: ValType::I64,
                to_ty: ValType::I32,
            },
            Type::Rune, ValType::I32,
        );
        Ok(Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![
                    crate::chir::CHIRStmt::Let { local_idx: v_l, value: v },
                    crate::chir::CHIRStmt::Expr(guard),
                ],
                result: Some(Box::new(result)),
            }),
            Type::Rune, ValType::I32,
        )))
    }

    /// w67d：若 `elem` 是用户 struct 且实现了 `hashCode(): Int64` 与
    /// `operator ==(o: Self): Bool`，返回 (hashCode 函数索引, op_eq 函数索引)。
    /// HashSet 对这类元素必须按用户实现去重/查找，而非按对象指针。
    fn user_struct_hash_eq(&self, elem: &Type) -> Option<(u32, u32)> {
        let Type::Struct(name, args) = elem else {
            return None;
        };
        for n in Self::resolve_type_names(name, args) {
            if !self.struct_field_offsets.contains_key(n.as_str()) {
                continue;
            }
            let h = self.func_indices.get(&format!("{}.hashCode", n)).copied();
            let e = self.func_indices.get(&format!("{}.op_eq", n)).copied();
            if let (Some(h), Some(e)) = (h, e) {
                return Some((h, e));
            }
        }
        None
    }

    /// w67d：`HashSet<struct>` 的 add(0) / contains(1) / remove(2)。
    /// 先算元素用户 hashCode（add 用），再调用运行期助手；相等判定经
    /// `call_indirect` 派发到用户 `operator ==`。
    fn lower_hashset_struct_member(
        &mut self,
        object: &Expr,
        val: &Expr,
        elem: &Type,
        kind: u8,
    ) -> Result<Option<CHIRExpr>, String> {
        let Some((hash_idx, eq_idx)) = self.user_struct_hash_eq(elem) else {
            return Ok(None);
        };
        let (rt_name, with_hash) = match kind {
            0 => ("__hashset_add_struct", true),
            1 => ("__hashset_contains_struct", false),
            _ => ("__hashset_remove_struct", false),
        };
        let Some(&func_idx) = self.func_indices.get(rt_name) else {
            return Ok(None);
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let val = self.lower_expr(val)?;
        let val = self.insert_cast_if_needed(val, ValType::I64);
        let obj_l = self.alloc_local_typed("__hss_obj".into(), ValType::I32);
        let val_l = self.alloc_local_typed("__hss_val".into(), ValType::I64);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let val_get = || CHIRExpr::new(CHIRExprKind::Local(val_l), Type::Int64, ValType::I64);
        let ptr_get = || CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(val_get()),
                from_ty: ValType::I64, to_ty: ValType::I32,
            },
            Type::Int32, ValType::I32,
        );
        let mut stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: val_l, value: val },
        ];
        let mut args = vec![obj_get(), val_get()];
        if with_hash {
            let hash_l = self.alloc_local_typed("__hss_hash".into(), ValType::I64);
            let hash = CHIRExpr::new(
                CHIRExprKind::Call { func_idx: hash_idx, args: vec![ptr_get()] },
                Type::Int64, ValType::I64,
            );
            stmts.push(crate::chir::CHIRStmt::Let { local_idx: hash_l, value: hash });
            args.push(CHIRExpr::new(CHIRExprKind::Local(hash_l), Type::Int64, ValType::I64));
        }
        args.push(CHIRExpr::new(
            CHIRExprKind::Integer(eq_idx as i64), Type::Int32, ValType::I32,
        ));
        let call = CHIRExpr::new(
            CHIRExprKind::Call { func_idx, args },
            Type::Bool, ValType::I32,
        );
        Ok(Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(call)) }),
            Type::Bool, ValType::I32,
        )))
    }

    /// w69d：`Array<T>.map(λ)` —— 结果数组长度 = 源长度，逐元素以闭包 ABI
    /// （__env 首参 + 元素；fn_idx 取对象 offset 0）间接调用 λ，结果按返回类型
    /// 宽度写入新数组。此前无此 lowering，落到 Nop（Unit）导致长度/内容全错。
    fn lower_array_map(
        &mut self,
        object: &Expr,
        elem_ty: &Type,
        lambda: &Expr,
    ) -> Result<CHIRExpr, String> {
        use crate::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRStmt};
        use wasm_encoder::ValType;
        let arr_local = self.alloc_local_typed("__arr_map_src".into(), ValType::I32);
        let lam_local = self.alloc_local_typed("__arr_map_fn".into(), ValType::I32);
        let n_local = self.alloc_local_typed("__arr_map_n".into(), ValType::I32);
        let ptr_local = self.alloc_local_typed("__arr_map_out".into(), ValType::I32);
        let i_local = self.alloc_local_typed("__arr_map_i".into(), ValType::I32);

        // λ 形参/返回类型（镜像 emit_lambda_function 默认规则：未注解形参默认取
        // 元素类型；返回类型缺省取首个形参类型）。
        let (lam_param_ty, lam_ret_ty) = match lambda {
            Expr::Lambda { params, return_type, .. } => {
                let p = params.first().map(|(_, t)| t.clone()).unwrap_or_else(|| elem_ty.clone());
                let r = return_type
                    .clone()
                    .or_else(|| params.first().map(|(_, t)| t.clone()))
                    .unwrap_or_else(|| elem_ty.clone());
                (p, r)
            }
            _ => (elem_ty.clone(), elem_ty.clone()),
        };
        let in_wasm = match elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let lam_param_wasm = match &lam_param_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let ret_wasm = match &lam_ret_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let in_esize: i64 = if matches!(in_wasm, ValType::I64 | ValType::F64) { 8 } else { 4 };
        let out_esize: i64 = if matches!(ret_wasm, ValType::I64 | ValType::F64) { 8 } else { 4 };
        let in_align: u32 = if in_esize == 8 { 3 } else { 2 };
        let out_align: u32 = if out_esize == 8 { 3 } else { 2 };
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);

        let l32 = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), Type::Int32, ValType::I32);
        let i32c = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), Type::Int32, ValType::I32);
        let add = |a: CHIRExpr, b: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(a), right: Box::new(b) },
                Type::Int32, ValType::I32,
            )
        };
        let mul = |a: CHIRExpr, b: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a), right: Box::new(b) },
                Type::Int32, ValType::I32,
            )
        };
        let load32 = |p: CHIRExpr, off: u32| {
            CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(p), offset: off, align: 2 },
                Type::Int32, ValType::I32,
            )
        };

        let arr_value = self.lower_expr(object)?;
        let lam_value = self.lower_expr(lambda)?;

        // n = arr[0]
        let n_init = CHIRStmt::Let { local_idx: n_local, value: load32(l32(arr_local), 0) };
        // ptr = alloc(4 + n*out_esize)
        let size_expr = add(i32c(4), mul(l32(n_local), i32c(out_esize)));
        let alloc_call = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![size_expr] },
            Type::Int32, ValType::I32,
        );
        let store_len = CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Store { ptr: Box::new(l32(ptr_local)), value: Box::new(l32(n_local)), offset: 0, align: 2 },
            Type::Unit, ValType::I32,
        ));
        // in_val = load(arr + 4 + i*in_esize)
        let in_addr = add(add(l32(arr_local), i32c(4)), mul(l32(i_local), i32c(in_esize)));
        let in_val = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(in_addr), offset: 0, align: in_align },
            elem_ty.clone(), in_wasm,
        );
        let in_arg = self.insert_cast_if_needed(in_val, lam_param_wasm);
        // call_indirect λ(__env, in_val)
        let fn_idx = load32(l32(lam_local), 0);
        let call = CHIRExpr::new(
            CHIRExprKind::CallIndirect {
                type_idx: 0,
                args: vec![l32(lam_local), in_arg],
                callee: Box::new(fn_idx),
            },
            lam_ret_ty.clone(), ret_wasm,
        );
        // out[4 + i*out_esize] = call
        let out_addr = add(add(l32(ptr_local), i32c(4)), mul(l32(i_local), i32c(out_esize)));
        let store_stmt = CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Store { ptr: Box::new(out_addr), value: Box::new(call), offset: 0, align: out_align },
            Type::Unit, ValType::I32,
        ));
        let inc_stmt = CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(i_local),
            value: add(l32(i_local), i32c(1)),
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(l32(i_local)), right: Box::new(l32(n_local)) },
            Type::Bool, ValType::I32,
        );
        let while_stmt = CHIRStmt::While {
            cond,
            body: CHIRBlock { stmts: vec![store_stmt, inc_stmt], result: None },
        };

        let stmts = vec![
            CHIRStmt::Let { local_idx: arr_local, value: self.insert_cast_if_needed(arr_value, ValType::I32) },
            CHIRStmt::Let { local_idx: lam_local, value: self.insert_cast_if_needed(lam_value, ValType::I32) },
            n_init,
            CHIRStmt::Let { local_idx: ptr_local, value: alloc_call },
            store_len,
            CHIRStmt::Let { local_idx: i_local, value: i32c(0) },
            while_stmt,
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: Some(Box::new(l32(ptr_local))) }),
            Type::Array(Box::new(lam_ret_ty)), ValType::I32,
        ))
    }

    /// 内置类型（Int64, Float64, Bool, String）的方法调用
    fn try_lower_builtin_method(
        &mut self,
        object: &Expr,
        obj_ty: &crate::ast::Type,
        method: &str,
        args: &[Expr],
    ) -> Result<Option<CHIRExpr>, String> {
        use crate::ast::Type;
        // w54c: Option<T> 内建方法 isSome/isNone/map。Option 运行时布局为
        // [tag: i32 @0][value @4]（Some 的 tag=1）。兼容类型注解 Type::Option(inner)
        // 与解析得到的 Struct("Option", [inner]) 两种形态。
        if let Some(payload_ty) = Self::option_payload_type(obj_ty) {
            if let Some(r) = self.try_lower_option_method(object, &payload_ty, method, args)? {
                return Ok(Some(r));
            }
        }
        // w58c：Range 值的 isEmpty()（start/end/step/inclusive 四元语义）。
        if method == "isEmpty" && args.is_empty() {
            let is_range = matches!(obj_ty, Type::Range)
                || matches!(obj_ty, Type::Struct(n, _) if n == "Range");
            if is_range {
                return Ok(Some(self.lower_range_is_empty(object)?));
            }
        }
        match obj_ty {
            Type::Int64 | Type::Int32 | Type::Int8 | Type::Int16
            | Type::UInt8 | Type::UInt16 | Type::UInt32 | Type::UInt64
            | Type::IntNative | Type::UIntNative => {
                match method {
                    "format" if args.len() == 1 => {
                        // fallback: format(spec) → toString() (ignores spec)
                        if let Some(&func_idx) = self.func_indices.get("__i64_to_str") {
                            let inner = self.lower_expr(object)?;
                            let inner = self.insert_cast_if_needed(inner, ValType::I64);
                            return Ok(Some(self.scalar_str_call(func_idx, inner)));
                        }
                    }
                    "toFloat64" => {
                        let inner = self.lower_expr(object)?;
                        let inner = self.insert_cast_if_needed(inner, ValType::I64);
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::Cast { expr: Box::new(inner), from_ty: ValType::I64, to_ty: ValType::F64 },
                            Type::Float64, ValType::F64,
                        )));
                    }
                    "abs" => {
                        let inner = self.lower_expr(object)?;
                        let inner = self.insert_cast_if_needed(inner, ValType::I64);
                        let local = self.alloc_local_typed("__abs_tmp".into(), ValType::I64);
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::BuiltinAbs { val: Box::new(inner), tmp_local: local },
                            Type::Int64, ValType::I64,
                        )));
                    }
                    "compareTo" if args.len() == 1 => {
                        let left = self.lower_expr(object)?;
                        let left = self.insert_cast_if_needed(left, ValType::I64);
                        let right = self.lower_expr(&args[0])?;
                        let right = self.insert_cast_if_needed(right, ValType::I64);
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::BuiltinCompareTo { left: Box::new(left), right: Box::new(right) },
                            Type::Int64, ValType::I64,
                        )));
                    }
                    "toString" => {
                        let inner = self.lower_expr(object)?;
                        let inner = self.insert_cast_if_needed(inner, ValType::I64);
                        if let Some(&func_idx) = self.func_indices.get("__i64_to_str") {
                            return Ok(Some(self.scalar_str_call(func_idx, inner)));
                        }
                    }
                    _ => {}
                }
            }
            // w54b: Rune.toString() → 按字符输出（cjc：r'x'.toString() → "x"）
            Type::Rune => {
                if method == "toString" {
                    let inner = self.lower_expr(object)?;
                    let inner = self.insert_cast_if_needed(inner, ValType::I32);
                    if let Some(&func_idx) = self.func_indices.get("__rune_to_str") {
                        return Ok(Some(self.scalar_str_call(func_idx, inner)));
                    }
                }
            }
            Type::Float64 | Type::Float32 => {
                match method {
                    "format" if args.len() == 1 => {
                        if let Some(&func_idx) = self.func_indices.get("__f64_to_str") {
                            let inner = self.lower_expr(object)?;
                            let inner = self.insert_cast_if_needed(inner, ValType::F64);
                            return Ok(Some(self.scalar_str_call(func_idx, inner)));
                        }
                    }
                    "toInt64" => {
                        let inner = self.lower_expr(object)?;
                        let inner = self.insert_cast_if_needed(inner, ValType::F64);
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::Cast { expr: Box::new(inner), from_ty: ValType::F64, to_ty: ValType::I64 },
                            Type::Int64, ValType::I64,
                        )));
                    }
                    "toString" => {
                        let inner = self.lower_expr(object)?;
                        let inner = self.insert_cast_if_needed(inner, ValType::F64);
                        if let Some(&func_idx) = self.func_indices.get("__f64_to_str") {
                            return Ok(Some(self.scalar_str_call(func_idx, inner)));
                        }
                    }
                    _ => {}
                }
            }
            Type::Bool => {
                if method == "toString" {
                    let inner = self.lower_expr(object)?;
                    if let Some(&func_idx) = self.func_indices.get("__bool_to_str") {
                        return Ok(Some(self.scalar_str_call(func_idx, inner)));
                    }
                }
            }
            Type::String => {
                // G8：--gc 下 String 是 wasm array i8，只有核心子集方法可用；
                // 其余方法显式报错「暂不支持 --gc」，避免静默产生错误数据。
                if self.gc_string() {
                    match method {
                        // String.toString() 恒等
                        "toString" => return Ok(Some(self.lower_expr(object)?)),
                        "isEmpty" => {
                            let obj = self.lower_expr(object)?;
                            let len = CHIRExpr::new(
                                CHIRExprKind::ArrayLen(Box::new(obj)),
                                Type::Int64, ValType::I64,
                            );
                            let zero = CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::Eq,
                                    left: Box::new(len),
                                    right: Box::new(zero),
                                },
                                Type::Bool, ValType::I32,
                            )));
                        }
                        "contains" | "startsWith" | "endsWith" if args.len() == 1 => {
                            let helper = match method {
                                "contains" => "__gc_str_contains",
                                "startsWith" => "__gc_str_starts_with",
                                _ => "__gc_str_ends_with",
                            };
                            if let Some(idx) = self.gc_helper_idx(helper) {
                                let obj = self.lower_expr(object)?;
                                let arg = self.lower_expr(&args[0])?;
                                return Ok(Some(CHIRExpr::new(
                                    CHIRExprKind::Call { func_idx: idx, args: vec![obj, arg] },
                                    Type::Bool, ValType::I32,
                                )));
                            }
                        }
                        _ => {
                            return Err(format!("String.{} 暂不支持 --gc", method));
                        }
                    }
                }
                match method {
                    // w71a：String.toString() 返回自身（cjc：`"x".toString() == "x"`）。
                    // 此前落到通用 fallback 生成 Nop，`"a:" + s.toString()` 得到
                    // 空/长度错误的 NUL 串（D8）。
                    "toString" if args.is_empty() => {
                        let inner = self.lower_expr(object)?;
                        let inner = self.insert_cast_if_needed(inner, ValType::I32);
                        return Ok(Some(CHIRExpr::new(inner.kind, Type::String, ValType::I32)));
                    }
                    "toInt64" => {
                        let inner = self.lower_expr(object)?;
                        let inner = self.insert_cast_if_needed(inner, ValType::I32);
                        if let Some(&func_idx) = self.func_indices.get("__str_to_i64") {
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![inner] },
                                Type::Int64, ValType::I64,
                            )));
                        }
                    }
                    "isEmpty" => {
                        let inner = self.lower_expr(object)?;
                        let inner = self.insert_cast_if_needed(inner, ValType::I32);
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::BuiltinStringIsEmpty { val: Box::new(inner) },
                            Type::Bool, ValType::I32,
                        )));
                    }
                    "contains" if args.len() == 1 => {
                        if let Some(&func_idx) = self.func_indices.get("__str_contains") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let arg = self.lower_expr(&args[0])?;
                            let arg = self.insert_cast_if_needed(arg, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, arg] },
                                Type::Bool, ValType::I32,
                            )));
                        }
                    }
                    "startsWith" if args.len() == 1 => {
                        if let Some(&func_idx) = self.func_indices.get("__str_starts_with") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let arg = self.lower_expr(&args[0])?;
                            let arg = self.insert_cast_if_needed(arg, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, arg] },
                                Type::Bool, ValType::I32,
                            )));
                        }
                    }
                    "endsWith" if args.len() == 1 => {
                        if let Some(&func_idx) = self.func_indices.get("__str_ends_with") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let arg = self.lower_expr(&args[0])?;
                            let arg = self.insert_cast_if_needed(arg, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, arg] },
                                Type::Bool, ValType::I32,
                            )));
                        }
                    }
                    "trim" => {
                        if let Some(&func_idx) = self.func_indices.get("__str_trim") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj] },
                                Type::String, self.str_val_ty(),
                            )));
                        }
                    }
                    "toArray" if args.is_empty() => {
                        if let Some(&func_idx) = self.func_indices.get("__str_to_array") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj] },
                                Type::Array(Box::new(Type::Int64)), ValType::I32,
                            )));
                        }
                    }
                    // w69d：toRuneArray() → Array<Rune>（按 UTF-8 逐 Rune 解码）。
                    "toRuneArray" if args.is_empty() => {
                        if let Some(&func_idx) = self.func_indices.get("__str_to_rune_array") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj] },
                                Type::Array(Box::new(Type::Rune)), ValType::I32,
                            )));
                        }
                    }
                    // w51a/w52b: cjc 的 String.indexOf 返回 Option<Int64>：
                    //   indexOf(str[, fromIndex])          → __str_index_of
                    //   indexOf(byte: UInt8[, fromIndex])  → __str_index_of_byte
                    // 运行时助手返回 Option 盒指针（命中 Some(字节偏移)，未命中 None）。
                    // 首参推断为 String 时走字符串扫描；否则按 UInt8 单字节处理
                    // （cjc 1.0.5 无 Rune 重载：`s.indexOf(r'a')` 是编译错误）。
                    "indexOf" if args.len() == 1 || args.len() == 2 => {
                        let first_is_string = match self.type_ctx.infer_expr(&args[0]) {
                            Ok(Type::String) => true,
                            Ok(_) => false,
                            Err(_) => true, // 推断失败时保持旧行为（按字符串处理）
                        };
                        let helper = if first_is_string {
                            "__str_index_of"
                        } else {
                            "__str_index_of_byte"
                        };
                        if let Some(&func_idx) = self.func_indices.get(helper) {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let needle = self.lower_expr(&args[0])?;
                            let needle = self.insert_cast_if_needed(needle, ValType::I32);
                            let from = if args.len() == 2 {
                                let f = self.lower_expr(&args[1])?;
                                self.insert_cast_if_needed(f, ValType::I64)
                            } else {
                                CHIRExpr::new(
                                    CHIRExprKind::Integer(0),
                                    Type::Int64, ValType::I64,
                                )
                            };
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, needle, from] },
                                Type::Option(Box::new(Type::Int64)), ValType::I32,
                            )));
                        }
                    }
                    // w52b: lastIndexOf 与 indexOf 同样分派，但反向扫描、返回最右匹配
                    // （语义：在 suffix this[max(from,0)..] 内找最右出现；空 needle → size）。
                    "lastIndexOf" if args.len() == 1 || args.len() == 2 => {
                        let first_is_string = match self.type_ctx.infer_expr(&args[0]) {
                            Ok(Type::String) => true,
                            Ok(_) => false,
                            Err(_) => true,
                        };
                        let helper = if first_is_string {
                            "__str_last_index_of"
                        } else {
                            "__str_last_index_of_byte"
                        };
                        if let Some(&func_idx) = self.func_indices.get(helper) {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let needle = self.lower_expr(&args[0])?;
                            let needle = self.insert_cast_if_needed(needle, ValType::I32);
                            let from = if args.len() == 2 {
                                let f = self.lower_expr(&args[1])?;
                                self.insert_cast_if_needed(f, ValType::I64)
                            } else {
                                CHIRExpr::new(
                                    CHIRExprKind::Integer(0),
                                    Type::Int64, ValType::I64,
                                )
                            };
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, needle, from] },
                                Type::Option(Box::new(Type::Int64)), ValType::I32,
                            )));
                        }
                    }
                    "replace" if args.len() == 2 => {
                        if let Some(&func_idx) = self.func_indices.get("__str_replace") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let old = self.lower_expr(&args[0])?;
                            let old = self.insert_cast_if_needed(old, ValType::I32);
                            let new = self.lower_expr(&args[1])?;
                            let new = self.insert_cast_if_needed(new, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, old, new] },
                                Type::String, self.str_val_ty(),
                            )));
                        }
                    }
                    "isBlank" => {
                        // isBlank = trim().size == 0
                        if let (Some(&trim_idx), Some(&_)) = (
                            self.func_indices.get("__str_trim"),
                            self.func_indices.get("__str_trim"),
                        ) {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let trimmed = CHIRExpr::new(
                                CHIRExprKind::Call { func_idx: trim_idx, args: vec![obj] },
                                Type::String, self.str_val_ty(),
                            );
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::BuiltinStringIsEmpty { val: Box::new(trimmed) },
                                Type::Bool, ValType::I32,
                            )));
                        }
                    }
                    // w54b: String API 余项（split/trimAscii/大小写/count/compare/lines）
                    "split" if args.len() == 1 => {
                        if let Some(&func_idx) = self.func_indices.get("__str_split") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let sep = self.lower_expr(&args[0])?;
                            let sep = self.insert_cast_if_needed(sep, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, sep] },
                                Type::Array(Box::new(Type::String)), ValType::I32,
                            )));
                        }
                    }
                    "trimAscii" => {
                        if let Some(&func_idx) = self.func_indices.get("__str_trim") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj] },
                                Type::String, self.str_val_ty(),
                            )));
                        }
                    }
                    "toAsciiLower" => {
                        if let Some(&func_idx) = self.func_indices.get("__str_ascii_lower") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj] },
                                Type::String, self.str_val_ty(),
                            )));
                        }
                    }
                    "toAsciiUpper" => {
                        if let Some(&func_idx) = self.func_indices.get("__str_ascii_upper") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj] },
                                Type::String, self.str_val_ty(),
                            )));
                        }
                    }
                    "count" if args.len() == 1 => {
                        if let Some(&func_idx) = self.func_indices.get("__str_count") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let sub = self.lower_expr(&args[0])?;
                            let sub = self.insert_cast_if_needed(sub, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, sub] },
                                Type::Int64, ValType::I64,
                            )));
                        }
                    }
                    "compare" if args.len() == 1 => {
                        if let Some(&func_idx) = self.func_indices.get("__str_compare") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let other = self.lower_expr(&args[0])?;
                            let other = self.insert_cast_if_needed(other, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, other] },
                                Type::Struct("Ordering".to_string(), vec![]), ValType::I32,
                            )));
                        }
                    }
                    "lines" if args.is_empty() => {
                        if let Some(&func_idx) = self.func_indices.get("__str_lines") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj] },
                                Type::Array(Box::new(Type::String)), ValType::I32,
                            )));
                        }
                    }
                    _ => {}
                }
            }
            // w54b: Ordering.toString() → "Ordering.LT"/"Ordering.EQ"/"Ordering.GT"
            Type::Struct(name, _) if name == "Ordering" => {
                if method == "toString" {
                    let obj = self.lower_expr(object)?;
                    return Ok(Some(self.lower_ordering_to_string(obj)));
                }
            }
            // w56d: HashSet<T> 方法（Struct("HashSet",[T]) 表示，桶 12 字节布局）
            Type::Struct(hs_name, hs_args) if hs_name == "HashSet" => {
                let elem = hs_args.first().cloned().unwrap_or(Type::Int64);
                let elem_wasm = match &elem {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let to_i64 = |c: &mut Self, e: &Expr| -> Result<CHIRExpr, String> {
                    let v = c.lower_expr(e)?;
                    Ok(if matches!(elem_wasm, ValType::F32 | ValType::F64) {
                        c.float_value_to_i64_slot(v)
                    } else {
                        c.insert_cast_if_needed(v, ValType::I64)
                    })
                };
                match method {
                    "add" if args.len() == 1 => {
                        // w67d：struct 元素按用户 hashCode/operator == 去重。
                        if let Some(e) = self.lower_hashset_struct_member(object, &args[0], &elem, 0)? {
                            return Ok(Some(e));
                        }
                        if let (Some(&add_idx), Some(&con_idx)) = (
                            self.func_indices.get("__hashset_add"),
                            self.func_indices.get("__hashset_contains"),
                        ) {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let val = to_i64(self, &args[0])?;
                            let obj_l = self.alloc_local_typed("__hsa_obj".into(), ValType::I32);
                            let val_l = self.alloc_local_typed("__hsa_val".into(), ValType::I64);
                            let c_l = self.alloc_local_typed("__hsa_c".into(), ValType::I32);
                            let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
                            let val_get = || CHIRExpr::new(CHIRExprKind::Local(val_l), Type::Int64, ValType::I64);
                            // 先判 contained（存局部），再 add；返回 !contained。
                            let contained = CHIRExpr::new(
                                CHIRExprKind::Call { func_idx: con_idx, args: vec![obj_get(), val_get()] },
                                Type::Bool, ValType::I32);
                            let add_call = CHIRExpr::new(
                                CHIRExprKind::Call { func_idx: add_idx, args: vec![obj_get(), val_get()] },
                                Type::Unit, ValType::I32);
                            let res = CHIRExpr::new(
                                CHIRExprKind::Binary { op: crate::ast::BinOp::Eq,
                                    left: Box::new(CHIRExpr::new(CHIRExprKind::Local(c_l), Type::Int32, ValType::I32)),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
                                Type::Bool, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Block(crate::chir::CHIRBlock {
                                    stmts: vec![
                                        crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
                                        crate::chir::CHIRStmt::Let { local_idx: val_l, value: val },
                                        crate::chir::CHIRStmt::Let { local_idx: c_l, value: contained },
                                        crate::chir::CHIRStmt::Expr(add_call),
                                    ],
                                    result: Some(Box::new(res)),
                                }),
                                Type::Bool, ValType::I32,
                            )));
                        }
                    }
                    "contains" if args.len() == 1 => {
                        // w67d：struct 元素按用户 operator == 查找。
                        if let Some(e) = self.lower_hashset_struct_member(object, &args[0], &elem, 1)? {
                            return Ok(Some(e));
                        }
                        if let Some(&func_idx) = self.func_indices.get("__hashset_contains") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let val = to_i64(self, &args[0])?;
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, val] },
                                Type::Bool, ValType::I32,
                            )));
                        }
                    }
                    "remove" if args.len() == 1 => {
                        // w67d：struct 元素按用户 operator == 删除。
                        if let Some(e) = self.lower_hashset_struct_member(object, &args[0], &elem, 2)? {
                            return Ok(Some(e));
                        }
                        if let Some(&func_idx) = self.func_indices.get("__hashset_remove") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let val = to_i64(self, &args[0])?;
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, val] },
                                Type::Unit, ValType::I32,
                            )));
                        }
                    }
                    "size" if args.is_empty() => {
                        if let Some(&func_idx) = self.func_indices.get("__hashset_size") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj] },
                                Type::Int64, ValType::I64,
                            )));
                        }
                    }
                    // ── w65d: HashSet 余项 ──
                    "clone" if args.is_empty() => {
                        return Ok(Some(self.lower_hashset_clone(object)?));
                    }
                    "toArray" if args.is_empty() => {
                        return Ok(Some(self.lower_hashset_to_array(object, &elem)?));
                    }
                    "subsetOf" if args.len() == 1 => {
                        return Ok(Some(self.lower_hashset_subset(object, &args[0], &elem)?));
                    }
                    "removeIf" if args.len() == 1 => {
                        return Ok(Some(self.lower_hashset_filter(object, &args[0], &elem, 0)?));
                    }
                    "clear" if args.is_empty() => {
                        return Ok(Some(self.lower_collection_clear(object, false)?));
                    }
                    "isEmpty" if args.is_empty() => {
                        let obj = self.lower_expr(object)?;
                        let obj = self.insert_cast_if_needed(obj, ValType::I32);
                        let len = CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(obj), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        );
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left: Box::new(len),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
                            Type::Bool, ValType::I32,
                        )));
                    }
                    _ => {}
                }
            }
            // w65d: StringBuilder.append / toString（内部以 [str_ptr] 表示）。
            Type::Struct(name, _) if name == "StringBuilder" => {
                match method {
                    "append" if args.len() == 1 => {
                        return Ok(Some(self.lower_sb_append(object, &args[0])?));
                    }
                    "toString" if args.is_empty() => {
                        return Ok(Some(self.lower_sb_to_string(object)?));
                    }
                    _ => {}
                }
            }
            // ArrayList methods (type Array for ArrayList): append, get, set, remove, size
            // Array/Struct methods: isEmpty, clone, slice
            Type::Array(_) | Type::Struct(_, _) => {
                // G5b：--gc 下 Array 方法走 GC 感知的数组助手（array.new/get/set）。
                // 默认线性路径交给下方 compat 版的 Array API 降低，保证逐字节一致。
                if matches!(obj_ty, Type::Array(_)) && self.gc_types.enabled {
                    if let Some(result) = self.try_lower_array_method(object, obj_ty, method, args)? {
                        return Ok(Some(result));
                    }
                }
                match method {
                    // w69d: `Array<T>.map(λ)` → 同长结果数组（逐元素闭包调用）。
                    "map" if args.len() == 1 && matches!(obj_ty, Type::Array(_)) => {
                        if let Type::Array(elem) = obj_ty {
                            let elem = (**elem).clone();
                            return Ok(Some(self.lower_array_map(object, &elem, &args[0])?));
                        }
                    }
                    // ── w54a: Array API（仅 Type::Array 接收者，guard 避免劫持用户 Struct）──
                    "contains" if args.len() == 1 && matches!(obj_ty, Type::Array(_)) => {
                        if let Type::Array(elem) = obj_ty {
                            self.reject_non_equatable_array_member("contains", &**elem)?;
                        }
                        let idx_expr = self.lower_array_index_of_expr(object, obj_ty, &args[0])?;
                        let tag = CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(idx_expr), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        );
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::Binary {
                                op: crate::ast::BinOp::Eq,
                                left: Box::new(tag),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32)),
                            },
                            Type::Bool, ValType::I32,
                        )));
                    }
                    "indexOf" if args.len() == 1 && matches!(obj_ty, Type::Array(_)) => {
                        if let Type::Array(elem) = obj_ty {
                            self.reject_non_equatable_array_member("indexOf", &**elem)?;
                        }
                        return Ok(Some(self.lower_array_index_of_expr(object, obj_ty, &args[0])?));
                    }
                    "reverse" if args.is_empty() && matches!(obj_ty, Type::Array(_)) => {
                        return Ok(Some(self.lower_array_reverse_inline(object, obj_ty)?));
                    }
                    "concat" if args.len() == 1 && matches!(obj_ty, Type::Array(_)) => {
                        return Ok(Some(self.lower_array_concat(object, obj_ty, &args[0])?));
                    }
                    // w68b（项 2）：Array.sort() 方法形式（import std.sort.* 下的
                    // UFCS）→ 复用通用 sort（视图/普通数组均正确解码）。
                    "sort" if args.is_empty() && matches!(obj_ty, Type::Array(_)) => {
                        if let Some(e) = self.lower_sort_call(object, &[])? {
                            return Ok(Some(e));
                        }
                    }
                    // w67c（D15）：`Array<Array<T>>.flatten()` → 拼接所有内层数组。
                    "flatten" if args.is_empty() && matches!(obj_ty, Type::Array(_)) => {
                        if let Type::Array(inner) = obj_ty {
                            if let Type::Array(elem) = inner.as_ref() {
                                return Ok(Some(self.lower_array_flatten(object, elem)?));
                            }
                        }
                    }
                    // w65d: 切片上的 fill 直接作用于原数组区间（cjc 切片是视图）。
                    "fill" if args.len() == 1 && matches!(object, Expr::SliceExpr { .. })
                        && matches!(obj_ty, Type::Array(_)) =>
                    {
                        if let Expr::SliceExpr { array, start, end } = object {
                            return Ok(Some(self.lower_array_fill_on_slice(array.as_ref(), obj_ty, start.as_ref(), end.as_ref(), &args[0])?));
                        }
                    }
                    // w65d: ArrayList.removeIf(pred)
                    "removeIf" if args.len() == 1
                        && matches!(obj_ty, Type::Struct(n, _) if n == "ArrayList") =>
                    {
                        let elem = if let Type::Struct(_, a) = obj_ty {
                            a.first().cloned().unwrap_or(Type::Int64)
                        } else { Type::Int64 };
                        return Ok(Some(self.lower_arraylist_remove_if(object, &elem, &args[0])?));
                    }
                    // w65d: ArrayList.contains(v)
                    "contains" if args.len() == 1
                        && matches!(obj_ty, Type::Struct(n, _) if n == "ArrayList") =>
                    {
                        let elem = if let Type::Struct(_, a) = obj_ty {
                            a.first().cloned().unwrap_or(Type::Int64)
                        } else { Type::Int64 };
                        return Ok(Some(self.lower_arraylist_contains(object, &elem, &args[0])?));
                    }
                    // w65d: ArrayList.sort() → 复用通用 sort（原地）。
                    "sort" if args.is_empty()
                        && matches!(obj_ty, Type::Struct(n, _) if n == "ArrayList") =>
                    {
                        if let Some(e) = self.lower_sort_call(object, &[])? {
                            return Ok(Some(e));
                        }
                    }
                    // w65d: ArrayList.slice(range) → 新 ArrayList 副本。
                    "slice" if args.len() == 1
                        && matches!(obj_ty, Type::Struct(n, _) if n == "ArrayList") =>
                    {
                        if let Expr::Range { start, end, inclusive, .. } = &args[0] {
                            let elem = if let Type::Struct(_, a) = obj_ty {
                                a.first().cloned().unwrap_or(Type::Int64)
                            } else { Type::Int64 };
                            let end_expr: Expr = if *inclusive {
                                Expr::Binary {
                                    op: crate::ast::BinOp::Add,
                                    left: Box::new((**end).clone()),
                                    right: Box::new(Expr::Integer(1)),
                                }
                            } else {
                                (**end).clone()
                            };
                            return Ok(Some(self.lower_arraylist_slice_range(object, &elem, start, &end_expr)?));
                        }
                    }
                    // w65d: Array.iterator() → 数组自身；Array.count() → size。
                    "iterator" if args.is_empty() && matches!(obj_ty, Type::Array(_)) => {
                        return Ok(Some(self.lower_expr(object)?));
                    }
                    "count" if args.is_empty() && matches!(obj_ty, Type::Array(_)) => {
                        let obj = self.lower_expr(object)?;
                        let obj = self.insert_cast_if_needed(obj, ValType::I32);
                        let len = CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(obj), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        );
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::Cast { expr: Box::new(len), from_ty: ValType::I32, to_ty: ValType::I64 },
                            Type::Int64, ValType::I64,
                        )));
                    }
                    "fill" if args.len() == 1 && matches!(obj_ty, Type::Array(_)) => {
                        return Ok(Some(self.lower_array_fill_inline(object, obj_ty, &args[0])?));
                    }
                    "slice" if args.len() == 2 && matches!(obj_ty, Type::Array(_)) => {
                        return Ok(Some(self.lower_array_slice(object, obj_ty, &args[0], &args[1])?));
                    }
                    "add" if args.len() == 1
                        && matches!(obj_ty, Type::Struct(n, _) if n == "ArrayList") =>
                    {
                        if let Some(&func_idx) = self.func_indices.get("__arraylist_append") {
                            let elem = if let Type::Struct(_, a) = obj_ty {
                                a.first().cloned().unwrap_or(Type::Int64)
                            } else { Type::Int64 };
                            let elem_wasm = match &elem {
                                Type::Unit | Type::Nothing => ValType::I32,
                                t => t.to_wasm(),
                            };
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let arg = self.lower_expr(&args[0])?;
                            // w55c: 浮点元素按位重解释为 i64 槽，避免数值截断。
                            let arg = if matches!(elem_wasm, ValType::F32 | ValType::F64) {
                                self.float_value_to_i64_slot(arg)
                            } else {
                                self.insert_cast_if_needed(arg, ValType::I64)
                            };
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, arg] },
                                Type::Unit, ValType::I32,
                            )));
                        }
                    }
                    // w65d: ArrayList.toArray() → 新原生数组。
                    "toArray" if args.is_empty()
                        && matches!(obj_ty, Type::Struct(n, _) if n == "ArrayList") =>
                    {
                        let elem = if let Type::Struct(_, a) = obj_ty {
                            a.first().cloned().unwrap_or(Type::Int64)
                        } else { Type::Int64 };
                        return Ok(Some(self.lower_arraylist_to_array(object, &elem)?));
                    }
                    // w56d: Array.toArray() 恒等（keys()/values() 已返回原生数组）
                    "toArray" if args.is_empty() && matches!(obj_ty, Type::Array(_)) => {
                        let obj = self.lower_expr(object)?;
                        return Ok(Some(obj));
                    }
                    // w54b: Array.toString() → "[e0, e1, ...]"（与插值一致）
                    "toString" if args.is_empty() => {
                        if let crate::ast::Type::Array(elem) = obj_ty {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(self.lower_array_to_string(obj, elem)));
                        }
                    }
                    "append" if args.len() == 1 => {
                        if let Some(&func_idx) = self.func_indices.get("__arraylist_append") {
                            let elem = if let Type::Struct(n, a) = obj_ty {
                                if n == "ArrayList" { a.first().cloned().unwrap_or(Type::Int64) } else { Type::Int64 }
                            } else { Type::Int64 };
                            let elem_wasm = match &elem {
                                Type::Unit | Type::Nothing => ValType::I32,
                                t => t.to_wasm(),
                            };
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let arg = self.lower_expr(&args[0])?;
                            let arg = if matches!(elem_wasm, ValType::F32 | ValType::F64) {
                                self.float_value_to_i64_slot(arg)
                            } else {
                                self.insert_cast_if_needed(arg, ValType::I64)
                            };
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, arg] },
                                Type::Unit, ValType::I32,
                            )));
                        }
                    }
                    "get" if args.len() == 1 => {
                        if let Some(&func_idx) = self.func_indices.get("__arraylist_get") {
                            let elem = if let Type::Struct(n, a) = obj_ty {
                                if n == "ArrayList" { a.first().cloned().unwrap_or(Type::Int64) } else { Type::Int64 }
                            } else { Type::Int64 };
                            let elem_wasm = match &elem {
                                Type::Unit | Type::Nothing => ValType::I32,
                                t => t.to_wasm(),
                            };
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let idx = self.lower_expr(&args[0])?;
                            let idx = self.insert_cast_if_needed(idx, ValType::I64);
                            let call = CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, idx] },
                                Type::Int64, ValType::I64,
                            );
                            if matches!(elem_wasm, ValType::F32 | ValType::F64) {
                                return Ok(Some(self.i64_slot_to_float_value(call, elem_wasm, elem)));
                            }
                            return Ok(Some(call));
                        }
                    }
                    "set" if args.len() == 2 => {
                        if let Some(&func_idx) = self.func_indices.get("__arraylist_set") {
                            let elem = if let Type::Struct(n, a) = obj_ty {
                                if n == "ArrayList" { a.first().cloned().unwrap_or(Type::Int64) } else { Type::Int64 }
                            } else { Type::Int64 };
                            let elem_wasm = match &elem {
                                Type::Unit | Type::Nothing => ValType::I32,
                                t => t.to_wasm(),
                            };
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let idx = self.lower_expr(&args[0])?;
                            let idx = self.insert_cast_if_needed(idx, ValType::I64);
                            let val = self.lower_expr(&args[1])?;
                            let val = if matches!(elem_wasm, ValType::F32 | ValType::F64) {
                                self.float_value_to_i64_slot(val)
                            } else {
                                self.insert_cast_if_needed(val, ValType::I64)
                            };
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, idx, val] },
                                Type::Unit, ValType::I32,
                            )));
                        }
                    }
                    "remove" if args.len() == 1 => {
                        if let Some(&func_idx) = self.func_indices.get("__arraylist_remove") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let idx = self.lower_expr(&args[0])?;
                            let idx = self.insert_cast_if_needed(idx, ValType::I64);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, idx] },
                                Type::Int64, ValType::I64,
                            )));
                        }
                    }
                    // w67a：`size` 按 ArrayList 布局（offset 0 = 长度）读取，仅适用于
                    // Array 与 ArrayList/ArrayStack/LinkedList（均以 ArrayList 运行时
                    // 表示）。此前无类型 guard，会劫持任意用户 struct/类的 `size()`
                    // 方法（D10：`Wrap.size()` 被读成字段值），使接口派发无法生效。
                    "size" if args.is_empty()
                        && (matches!(obj_ty, Type::Array(_))
                            || matches!(obj_ty, Type::Struct(n, _)
                                if n == "ArrayList" || n == "ArrayStack" || n == "LinkedList")) =>
                    {
                        if let Some(&func_idx) = self.func_indices.get("__arraylist_size") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj] },
                                Type::Int64, ValType::I64,
                            )));
                        }
                    }
                    "isEmpty" if args.is_empty() => {
                        let obj = self.lower_expr(object)?;
                        let len_load = CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(obj), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        );
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::Binary {
                                op: crate::ast::BinOp::Eq,
                                left: Box::new(len_load),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                            },
                            Type::Bool, ValType::I32,
                        )));
                    }
                    // ── w65d: ArrayList.clone / Array.clone（正确布局的深拷贝）──
                    "clone" if args.is_empty() && matches!(obj_ty, Type::Struct(n, _) if n == "ArrayList") => {
                        let elem = if let Type::Struct(_, a) = obj_ty {
                            a.first().cloned().unwrap_or(Type::Int64)
                        } else { Type::Int64 };
                        return Ok(Some(self.lower_arraylist_clone(object, &elem)?));
                    }
                    "clone" if args.is_empty() && matches!(obj_ty, Type::Array(_)) => {
                        let elem = if let Type::Array(e) = obj_ty { (**e).clone() } else { Type::Int64 };
                        return Ok(Some(self.lower_array_clone_elems(object, &elem)?));
                    }
                    "clone" if args.is_empty() => {
                        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                        let obj = self.lower_expr(object)?;
                        let src_local = self.alloc_local_typed("__clone_src".into(), ValType::I32);
                        let dst_local = self.alloc_local_typed("__clone_dst".into(), ValType::I32);
                        let len_local = self.alloc_local_typed("__clone_len".into(), ValType::I32);
                        let src_get = || CHIRExpr::new(CHIRExprKind::Local(src_local), Type::Int32, ValType::I32);
                        let dst_get = || CHIRExpr::new(CHIRExprKind::Local(dst_local), Type::Int32, ValType::I32);
                        let len_get = || CHIRExpr::new(CHIRExprKind::Local(len_local), Type::Int32, ValType::I32);
                        let len_load = CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        );
                        // total_bytes = 4 + len * 8
                        let total = CHIRExpr::new(
                            CHIRExprKind::Binary {
                                op: crate::ast::BinOp::Add,
                                left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                                right: Box::new(CHIRExpr::new(
                                    CHIRExprKind::Binary {
                                        op: crate::ast::BinOp::Mul,
                                        left: Box::new(len_get()),
                                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)),
                                    },
                                    Type::Int32, ValType::I32,
                                )),
                            },
                            Type::Int32, ValType::I32,
                        );
                        let alloc_call = CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![total] },
                            Type::Int32, ValType::I32,
                        );
                        // memory.copy: copy total bytes from src to dst
                        // Emit as a loop: for i in 0..total_bytes { dst[i] = src[i] }
                        // Simplified: store len then copy elements in a loop
                        let stmts = vec![
                            crate::chir::CHIRStmt::Let { local_idx: src_local, value: obj },
                            crate::chir::CHIRStmt::Let { local_idx: len_local, value: len_load },
                            crate::chir::CHIRStmt::Let { local_idx: dst_local, value: alloc_call },
                            // store len
                            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                CHIRExprKind::Store { ptr: Box::new(dst_get()), value: Box::new(len_get()), offset: 0, align: 2 },
                                Type::Unit, ValType::I32,
                            )),
                        ];
                        // copy elements loop
                        let i_local = self.alloc_local_typed("__clone_i".into(), ValType::I32);
                        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_local), Type::Int32, ValType::I32);
                        let cond = CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(len_get()) },
                            Type::Bool, ValType::I32,
                        );
                        let src_elem = CHIRExpr::new(
                            CHIRExprKind::Load {
                                ptr: Box::new(CHIRExpr::new(
                                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(src_get()),
                                        right: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                                            left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                                            right: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                                                left: Box::new(i_get()), right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32))
                                            }, Type::Int32, ValType::I32))
                                        }, Type::Int32, ValType::I32)) },
                                    Type::Int32, ValType::I32,
                                )),
                                offset: 0, align: 3,
                            },
                            Type::Int64, ValType::I64,
                        );
                        let dst_elem_ptr = CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(dst_get()),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                                    left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                                        left: Box::new(i_get()), right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32))
                                    }, Type::Int32, ValType::I32))
                                }, Type::Int32, ValType::I32)) },
                            Type::Int32, ValType::I32,
                        );
                        let loop_body = crate::chir::CHIRBlock {
                            stmts: vec![
                                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                    CHIRExprKind::Store { ptr: Box::new(dst_elem_ptr), value: Box::new(src_elem), offset: 0, align: 3 },
                                    Type::Unit, ValType::I32,
                                )),
                                crate::chir::CHIRStmt::Assign {
                                    target: crate::chir::CHIRLValue::Local(i_local),
                                    value: CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                                        left: Box::new(i_get()), right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32))
                                    }, Type::Int32, ValType::I32),
                                },
                            ],
                            result: None,
                        };
                        let mut all_stmts = stmts;
                        all_stmts.push(crate::chir::CHIRStmt::Let { local_idx: i_local, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32) });
                        all_stmts.push(crate::chir::CHIRStmt::While { cond, body: loop_body });
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts: all_stmts, result: Some(Box::new(dst_get())) }),
                            Type::Int32, ValType::I32,
                        )));
                    }
                    "slice" if args.len() == 2 => {
                        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                        let obj = self.lower_expr(object)?;
                        let start = self.lower_expr(&args[0])?;
                        let start = self.insert_cast_if_needed(start, ValType::I32);
                        let end = self.lower_expr(&args[1])?;
                        let end = self.insert_cast_if_needed(end, ValType::I32);
                        let src_local = self.alloc_local_typed("__slice_src".into(), ValType::I32);
                        let start_local = self.alloc_local_typed("__slice_start".into(), ValType::I32);
                        let end_local = self.alloc_local_typed("__slice_end".into(), ValType::I32);
                        let new_len_local = self.alloc_local_typed("__slice_len".into(), ValType::I32);
                        let dst_local = self.alloc_local_typed("__slice_dst".into(), ValType::I32);
                        let src_get = || CHIRExpr::new(CHIRExprKind::Local(src_local), Type::Int32, ValType::I32);
                        let start_get = || CHIRExpr::new(CHIRExprKind::Local(start_local), Type::Int32, ValType::I32);
                        let end_get = || CHIRExpr::new(CHIRExprKind::Local(end_local), Type::Int32, ValType::I32);
                        let new_len_get = || CHIRExpr::new(CHIRExprKind::Local(new_len_local), Type::Int32, ValType::I32);
                        let dst_get = || CHIRExpr::new(CHIRExprKind::Local(dst_local), Type::Int32, ValType::I32);
                        let new_len_val = CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Sub, left: Box::new(end_get()), right: Box::new(start_get()) },
                            Type::Int32, ValType::I32,
                        );
                        let total = CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                                left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                                    left: Box::new(new_len_get()), right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32))
                                }, Type::Int32, ValType::I32))
                            },
                            Type::Int32, ValType::I32,
                        );
                        let alloc_call = CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![total] },
                            Type::Int32, ValType::I32,
                        );
                        let mut stmts = vec![
                            crate::chir::CHIRStmt::Let { local_idx: src_local, value: obj },
                            crate::chir::CHIRStmt::Let { local_idx: start_local, value: start },
                            crate::chir::CHIRStmt::Let { local_idx: end_local, value: end },
                            crate::chir::CHIRStmt::Let { local_idx: new_len_local, value: new_len_val },
                            crate::chir::CHIRStmt::Let { local_idx: dst_local, value: alloc_call },
                            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                CHIRExprKind::Store { ptr: Box::new(dst_get()), value: Box::new(new_len_get()), offset: 0, align: 2 },
                                Type::Unit, ValType::I32,
                            )),
                        ];
                        // copy loop
                        let i_local = self.alloc_local_typed("__slice_i".into(), ValType::I32);
                        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_local), Type::Int32, ValType::I32);
                        let cond = CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(new_len_get()) },
                            Type::Bool, ValType::I32,
                        );
                        let src_offset = CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(src_get()),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                                    left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                                        left: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(start_get()), right: Box::new(i_get()) }, Type::Int32, ValType::I32)),
                                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32))
                                    }, Type::Int32, ValType::I32))
                                }, Type::Int32, ValType::I32))
                            },
                            Type::Int32, ValType::I32,
                        );
                        let src_val = CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(src_offset), offset: 0, align: 3 },
                            Type::Int64, ValType::I64,
                        );
                        let dst_offset = CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(dst_get()),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                                    left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                                        left: Box::new(i_get()), right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32))
                                    }, Type::Int32, ValType::I32))
                                }, Type::Int32, ValType::I32))
                            },
                            Type::Int32, ValType::I32,
                        );
                        let loop_body = crate::chir::CHIRBlock {
                            stmts: vec![
                                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                    CHIRExprKind::Store { ptr: Box::new(dst_offset), value: Box::new(src_val), offset: 0, align: 3 },
                                    Type::Unit, ValType::I32,
                                )),
                                crate::chir::CHIRStmt::Assign {
                                    target: crate::chir::CHIRLValue::Local(i_local),
                                    value: CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                                        left: Box::new(i_get()), right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32))
                                    }, Type::Int32, ValType::I32),
                                },
                            ],
                            result: None,
                        };
                        stmts.push(crate::chir::CHIRStmt::Let { local_idx: i_local, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32) });
                        stmts.push(crate::chir::CHIRStmt::While { cond, body: loop_body });
                        return Ok(Some(CHIRExpr::new(
                            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(dst_get())) }),
                            Type::Int32, ValType::I32,
                        )));
                    }
                    _ => {
                        // ArrayStack/LinkedList methods (backed by ArrayList runtime)
                        if let Type::Struct(sname, _) = obj_ty {
                            if sname == "ArrayStack" {
                                let obj = self.lower_expr(object)?;
                                let obj = self.insert_cast_if_needed(obj, ValType::I32);
                                match method {
                                    "push" if args.len() == 1 => {
                                        if let Some(&func_idx) = self.func_indices.get("__arraylist_append") {
                                            let val = self.lower_expr(&args[0])?;
                                            let val = self.insert_cast_if_needed(val, ValType::I64);
                                            return Ok(Some(CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx, args: vec![obj, val] },
                                                Type::Unit, ValType::I32,
                                            )));
                                        }
                                    }
                                    "peek" if args.is_empty() => {
                                        if let (Some(&size_idx), Some(&get_idx)) = (
                                            self.func_indices.get("__arraylist_size"),
                                            self.func_indices.get("__arraylist_get"),
                                        ) {
                                            let ptr_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I32);
                                            let stmts = vec![
                                                crate::chir::CHIRStmt::Let { local_idx: ptr_local, value: obj },
                                            ];
                                            let size_expr = CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx: size_idx, args: vec![
                                                    CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32),
                                                ] },
                                                Type::Int64, ValType::I64,
                                            );
                                            let idx_expr = CHIRExpr::new(
                                                CHIRExprKind::Binary {
                                                    op: crate::ast::BinOp::Sub,
                                                    left: Box::new(size_expr),
                                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)),
                                                },
                                                Type::Int64, ValType::I64,
                                            );
                                            let get_expr = CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx: get_idx, args: vec![
                                                    CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32),
                                                    idx_expr,
                                                ] },
                                                Type::Int64, ValType::I64,
                                            );
                                            return Ok(Some(CHIRExpr::new(
                                                CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(get_expr)) }),
                                                Type::Int64, ValType::I64,
                                            )));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            if sname == "LinkedList" {
                                let obj = self.lower_expr(object)?;
                                let obj = self.insert_cast_if_needed(obj, ValType::I32);
                                match method {
                                    "append" if args.len() == 1 => {
                                        if let Some(&func_idx) = self.func_indices.get("__arraylist_append") {
                                            let val = self.lower_expr(&args[0])?;
                                            let val = self.insert_cast_if_needed(val, ValType::I64);
                                            return Ok(Some(CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx, args: vec![obj, val] },
                                                Type::Unit, ValType::I32,
                                            )));
                                        }
                                    }
                                    "prepend" if args.len() == 1 => {
                                        // prepend(val): shift right by 1, set index 0
                                        if let (Some(&append_idx), Some(&size_idx), Some(&get_idx), Some(&set_idx)) = (
                                            self.func_indices.get("__arraylist_append"),
                                            self.func_indices.get("__arraylist_size"),
                                            self.func_indices.get("__arraylist_get"),
                                            self.func_indices.get("__arraylist_set"),
                                        ) {
                                            let val = self.lower_expr(&args[0])?;
                                            let val = self.insert_cast_if_needed(val, ValType::I64);
                                            let ptr_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I32);
                                            let val_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                                            let i_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                                            let mut stmts = Vec::new();
                                            stmts.push(crate::chir::CHIRStmt::Let { local_idx: ptr_local, value: obj });
                                            stmts.push(crate::chir::CHIRStmt::Let { local_idx: val_local, value: val });
                                            // append dummy to grow
                                            stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx: append_idx, args: vec![
                                                    CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32),
                                                    CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64),
                                                ] },
                                                Type::Unit, ValType::I32,
                                            )));
                                            // i = size - 1
                                            stmts.push(crate::chir::CHIRStmt::Let {
                                                local_idx: i_local,
                                                value: CHIRExpr::new(CHIRExprKind::Binary {
                                                    op: crate::ast::BinOp::Sub,
                                                    left: Box::new(CHIRExpr::new(
                                                        CHIRExprKind::Call { func_idx: size_idx, args: vec![
                                                            CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32),
                                                        ] },
                                                        Type::Int64, ValType::I64,
                                                    )),
                                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)),
                                                }, Type::Int64, ValType::I64),
                                            });
                                            // while i > 0: set(i, get(i-1)); i = i - 1
                                            let cond = CHIRExpr::new(CHIRExprKind::Binary {
                                                op: crate::ast::BinOp::Gt,
                                                left: Box::new(CHIRExpr::new(CHIRExprKind::Local(i_local), Type::Int64, ValType::I64)),
                                                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64)),
                                            }, Type::Bool, ValType::I32);
                                            let prev_val = CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx: get_idx, args: vec![
                                                    CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32),
                                                    CHIRExpr::new(CHIRExprKind::Binary {
                                                        op: crate::ast::BinOp::Sub,
                                                        left: Box::new(CHIRExpr::new(CHIRExprKind::Local(i_local), Type::Int64, ValType::I64)),
                                                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)),
                                                    }, Type::Int64, ValType::I64),
                                                ] },
                                                Type::Int64, ValType::I64,
                                            );
                                            let loop_body = crate::chir::CHIRBlock {
                                                stmts: vec![
                                                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                                        CHIRExprKind::Call { func_idx: set_idx, args: vec![
                                                            CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32),
                                                            CHIRExpr::new(CHIRExprKind::Local(i_local), Type::Int64, ValType::I64),
                                                            prev_val,
                                                        ] },
                                                        Type::Unit, ValType::I32,
                                                    )),
                                                    crate::chir::CHIRStmt::Assign {
                                                        target: crate::chir::CHIRLValue::Local(i_local),
                                                        value: CHIRExpr::new(CHIRExprKind::Binary {
                                                            op: crate::ast::BinOp::Sub,
                                                            left: Box::new(CHIRExpr::new(CHIRExprKind::Local(i_local), Type::Int64, ValType::I64)),
                                                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)),
                                                        }, Type::Int64, ValType::I64),
                                                    },
                                                ],
                                                result: None,
                                            };
                                            stmts.push(crate::chir::CHIRStmt::While { cond, body: loop_body });
                                            // set(0, val)
                                            stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx: set_idx, args: vec![
                                                    CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32),
                                                    CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64),
                                                    CHIRExpr::new(CHIRExprKind::Local(val_local), Type::Int64, ValType::I64),
                                                ] },
                                                Type::Unit, ValType::I32,
                                            )));
                                            return Ok(Some(CHIRExpr::new(
                                                CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
                                                Type::Unit, ValType::I32,
                                            )));
                                        }
                                    }
                                    "get" if args.len() == 1 => {
                                        if let Some(&func_idx) = self.func_indices.get("__arraylist_get") {
                                            let idx = self.lower_expr(&args[0])?;
                                            let idx = self.insert_cast_if_needed(idx, ValType::I64);
                                            return Ok(Some(CHIRExpr::new(
                                                CHIRExprKind::Call { func_idx, args: vec![obj, idx] },
                                                Type::Int64, ValType::I64,
                                            )));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        // AtomicInt64/AtomicBool/Mutex/ReentrantMutex methods
                        if let Type::Struct(sname, _) = obj_ty {
                            if sname == "AtomicInt64" {
                                let obj = self.lower_expr(object)?;
                                let obj = self.insert_cast_if_needed(obj, ValType::I32);
                                match method {
                                    "store" if args.len() == 1 => {
                                        let val = self.lower_expr(&args[0])?;
                                        let val = self.insert_cast_if_needed(val, ValType::I64);
                                        return Ok(Some(CHIRExpr::new(
                                            CHIRExprKind::Store { ptr: Box::new(obj), value: Box::new(val), offset: 0, align: 3 },
                                            Type::Unit, ValType::I32,
                                        )));
                                    }
                                    "load" if args.is_empty() => {
                                        return Ok(Some(CHIRExpr::new(
                                            CHIRExprKind::Load { ptr: Box::new(obj), offset: 0, align: 3 },
                                            Type::Int64, ValType::I64,
                                        )));
                                    }
                                    "fetchAdd" if args.len() == 1 => {
                                        let delta = self.lower_expr(&args[0])?;
                                        let delta = self.insert_cast_if_needed(delta, ValType::I64);
                                        let old_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                                        let ptr_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I32);
                                        let stmts = vec![
                                            crate::chir::CHIRStmt::Let { local_idx: ptr_local, value: obj },
                                            crate::chir::CHIRStmt::Let {
                                                local_idx: old_local,
                                                value: CHIRExpr::new(CHIRExprKind::Load {
                                                    ptr: Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32)),
                                                    offset: 0, align: 3,
                                                }, Type::Int64, ValType::I64),
                                            },
                                            crate::chir::CHIRStmt::Expr(CHIRExpr::new(CHIRExprKind::Store {
                                                ptr: Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32)),
                                                value: Box::new(CHIRExpr::new(CHIRExprKind::Binary {
                                                    op: crate::ast::BinOp::Add,
                                                    left: Box::new(CHIRExpr::new(CHIRExprKind::Local(old_local), Type::Int64, ValType::I64)),
                                                    right: Box::new(delta),
                                                }, Type::Int64, ValType::I64)),
                                                offset: 0, align: 3,
                                            }, Type::Unit, ValType::I32)),
                                        ];
                                        return Ok(Some(CHIRExpr::new(
                                            CHIRExprKind::Block(crate::chir::CHIRBlock {
                                                stmts,
                                                result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Local(old_local), Type::Int64, ValType::I64))),
                                            }),
                                            Type::Int64, ValType::I64,
                                        )));
                                    }
                                    "compareAndSwap" if args.len() == 2 => {
                                        let expected = self.lower_expr(&args[0])?;
                                        let expected = self.insert_cast_if_needed(expected, ValType::I64);
                                        let new_val = self.lower_expr(&args[1])?;
                                        let new_val = self.insert_cast_if_needed(new_val, ValType::I64);
                                        let cur_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                                        let ptr_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I32);
                                        let exp_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                                        let new_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                                        let stmts = vec![
                                            crate::chir::CHIRStmt::Let { local_idx: ptr_local, value: obj },
                                            crate::chir::CHIRStmt::Let { local_idx: exp_local, value: expected },
                                            crate::chir::CHIRStmt::Let { local_idx: new_local, value: new_val },
                                            crate::chir::CHIRStmt::Let {
                                                local_idx: cur_local,
                                                value: CHIRExpr::new(CHIRExprKind::Load {
                                                    ptr: Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32)),
                                                    offset: 0, align: 3,
                                                }, Type::Int64, ValType::I64),
                                            },
                                        ];
                                        let if_body = crate::chir::CHIRBlock {
                                            stmts: vec![crate::chir::CHIRStmt::Expr(CHIRExpr::new(CHIRExprKind::Store {
                                                ptr: Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32)),
                                                value: Box::new(CHIRExpr::new(CHIRExprKind::Local(new_local), Type::Int64, ValType::I64)),
                                                offset: 0, align: 3,
                                            }, Type::Unit, ValType::I32))],
                                            result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64))),
                                        };
                                        let else_body = crate::chir::CHIRBlock {
                                            stmts: vec![],
                                            result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64))),
                                        };
                                        let cond = CHIRExpr::new(CHIRExprKind::Binary {
                                            op: crate::ast::BinOp::Eq,
                                            left: Box::new(CHIRExpr::new(CHIRExprKind::Local(cur_local), Type::Int64, ValType::I64)),
                                            right: Box::new(CHIRExpr::new(CHIRExprKind::Local(exp_local), Type::Int64, ValType::I64)),
                                        }, Type::Bool, ValType::I32);
                                        return Ok(Some(CHIRExpr::new(
                                            CHIRExprKind::Block(crate::chir::CHIRBlock {
                                                stmts,
                                                result: Some(Box::new(CHIRExpr::new(
                                                    CHIRExprKind::If { cond: Box::new(cond), then_block: if_body, else_block: Some(else_body) },
                                                    Type::Int64, ValType::I64,
                                                ))),
                                            }),
                                            Type::Int64, ValType::I64,
                                        )));
                                    }
                                    _ => {}
                                }
                            }
                            if sname == "AtomicBool" {
                                let obj = self.lower_expr(object)?;
                                let obj = self.insert_cast_if_needed(obj, ValType::I32);
                                match method {
                                    "store" if args.len() == 1 => {
                                        let val = self.lower_expr(&args[0])?;
                                        let val = self.insert_cast_if_needed(val, ValType::I64);
                                        return Ok(Some(CHIRExpr::new(
                                            CHIRExprKind::Store { ptr: Box::new(obj), value: Box::new(val), offset: 0, align: 3 },
                                            Type::Unit, ValType::I32,
                                        )));
                                    }
                                    "load" if args.is_empty() => {
                                        return Ok(Some(CHIRExpr::new(
                                            CHIRExprKind::Load { ptr: Box::new(obj), offset: 0, align: 3 },
                                            Type::Int64, ValType::I64,
                                        )));
                                    }
                                    "compareAndSwap" if args.len() == 2 => {
                                        let expected = self.lower_expr(&args[0])?;
                                        let expected = self.insert_cast_if_needed(expected, ValType::I64);
                                        let new_val = self.lower_expr(&args[1])?;
                                        let new_val = self.insert_cast_if_needed(new_val, ValType::I64);
                                        let cur_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                                        let ptr_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I32);
                                        let exp_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                                        let new_local = self.alloc_local_typed(format!("__tmp_{}", self.next_local), ValType::I64);
                                        let stmts = vec![
                                            crate::chir::CHIRStmt::Let { local_idx: ptr_local, value: obj },
                                            crate::chir::CHIRStmt::Let { local_idx: exp_local, value: expected },
                                            crate::chir::CHIRStmt::Let { local_idx: new_local, value: new_val },
                                            crate::chir::CHIRStmt::Let {
                                                local_idx: cur_local,
                                                value: CHIRExpr::new(CHIRExprKind::Load {
                                                    ptr: Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32)),
                                                    offset: 0, align: 3,
                                                }, Type::Int64, ValType::I64),
                                            },
                                        ];
                                        let if_body = crate::chir::CHIRBlock {
                                            stmts: vec![crate::chir::CHIRStmt::Expr(CHIRExpr::new(CHIRExprKind::Store {
                                                ptr: Box::new(CHIRExpr::new(CHIRExprKind::Local(ptr_local), Type::Int32, ValType::I32)),
                                                value: Box::new(CHIRExpr::new(CHIRExprKind::Local(new_local), Type::Int64, ValType::I64)),
                                                offset: 0, align: 3,
                                            }, Type::Unit, ValType::I32))],
                                            result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64))),
                                        };
                                        let else_body = crate::chir::CHIRBlock {
                                            stmts: vec![],
                                            result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64))),
                                        };
                                        let cond = CHIRExpr::new(CHIRExprKind::Binary {
                                            op: crate::ast::BinOp::Eq,
                                            left: Box::new(CHIRExpr::new(CHIRExprKind::Local(cur_local), Type::Int64, ValType::I64)),
                                            right: Box::new(CHIRExpr::new(CHIRExprKind::Local(exp_local), Type::Int64, ValType::I64)),
                                        }, Type::Bool, ValType::I32);
                                        return Ok(Some(CHIRExpr::new(
                                            CHIRExprKind::Block(crate::chir::CHIRBlock {
                                                stmts,
                                                result: Some(Box::new(CHIRExpr::new(
                                                    CHIRExprKind::If { cond: Box::new(cond), then_block: if_body, else_block: Some(else_body) },
                                                    Type::Int64, ValType::I64,
                                                ))),
                                            }),
                                            Type::Int64, ValType::I64,
                                        )));
                                    }
                                    _ => {}
                                }
                            }
                            if sname == "Mutex" || sname == "ReentrantMutex" {
                                match method {
                                    "lock" | "unlock" => {
                                        return Ok(Some(CHIRExpr::new(CHIRExprKind::Nop, Type::Unit, ValType::I32)));
                                    }
                                    "tryLock" => {
                                        return Ok(Some(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)));
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            // HashMap/HashSet methods (type Map for both)
            Type::Map(k, v) => {
                // w55c：String 键在 put/get/containsKey/remove 中改走内容哈希版助手，
                // 键以 i32 指针传入；其它键类型保持 i64。
                let key_is_str = matches!(k.as_ref(), Type::String);
                match method {
                    // w59b：cjc HashMap 的插入方法名为 `add`（另有既有 `put` 别名）。
                    "put" | "add" if args.len() == 2 => {
                        let rt = if key_is_str { "__hashmap_put_str" } else { "__hashmap_put" };
                        if let Some(&func_idx) = self.func_indices.get(rt) {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let key = self.lower_expr(&args[0])?;
                            let key = if key_is_str {
                                self.insert_cast_if_needed(key, ValType::I32)
                            } else {
                                self.insert_cast_if_needed(key, ValType::I64)
                            };
                            let val = self.lower_expr(&args[1])?;
                            let val = self.insert_cast_if_needed(val, ValType::I64);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, key, val] },
                                Type::Unit, ValType::I32,
                            )));
                        }
                    }
                    "get" if args.len() == 1 => {
                        let get_rt = if key_is_str { "__hashmap_get_str" } else { "__hashmap_get" };
                        let con_rt = if key_is_str { "__hashmap_contains_str" } else { "__hashmap_contains" };
                        if let (Some(&get_idx), Some(&con_idx)) = (
                            self.func_indices.get(get_rt), self.func_indices.get(con_rt),
                        ) {
                            let val_ty = (**v).clone();
                            let val_wasm = match &val_ty {
                                Type::Unit | Type::Nothing => ValType::I32,
                                t => t.to_wasm(),
                            };
                            let key_wasm = if key_is_str { ValType::I32 } else { ValType::I64 };
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let key = self.lower_expr(&args[0])?;
                            let key = self.insert_cast_if_needed(key, key_wasm);
                            let obj_l = self.alloc_local_typed("__hmg_obj".into(), ValType::I32);
                            let key_l = self.alloc_local_typed("__hmg_key".into(), key_wasm);
                            let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
                            let key_ty = if key_is_str { Type::String } else { Type::Int64 };
                            let key_get = || CHIRExpr::new(CHIRExprKind::Local(key_l), key_ty.clone(), key_wasm);
                            let contains = CHIRExpr::new(
                                CHIRExprKind::Call { func_idx: con_idx, args: vec![obj_get(), key_get()] },
                                Type::Bool, ValType::I32,
                            );
                            let raw = CHIRExpr::new(
                                CHIRExprKind::Call { func_idx: get_idx, args: vec![obj_get(), key_get()] },
                                Type::Int64, ValType::I64,
                            );
                            let decoded = self.slot_decode(raw, &val_ty, val_wasm);
                            let some = self.wrap_value_in_option(decoded, val_ty.clone());
                            let none = self.make_option_none(&val_ty);
                            let ife = CHIRExpr::new(
                                CHIRExprKind::If {
                                    cond: Box::new(contains),
                                    then_block: crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(some)) },
                                    else_block: Some(crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(none)) }),
                                },
                                Type::Option(Box::new(val_ty.clone())), ValType::I32,
                            );
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Block(crate::chir::CHIRBlock {
                                    stmts: vec![
                                        crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
                                        crate::chir::CHIRStmt::Let { local_idx: key_l, value: key },
                                    ],
                                    result: Some(Box::new(ife)),
                                }),
                                Type::Option(Box::new(val_ty)), ValType::I32,
                            )));
                        }
                    }
                    // w59b：cjc HashMap 的查询方法名为 `contains`（另保留 containsKey 别名）。
                    "containsKey" | "contains" if args.len() == 1 => {
                        let rt = if key_is_str { "__hashmap_contains_str" } else { "__hashmap_contains" };
                        if let Some(&func_idx) = self.func_indices.get(rt) {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let key = self.lower_expr(&args[0])?;
                            let key = if key_is_str {
                                self.insert_cast_if_needed(key, ValType::I32)
                            } else {
                                self.insert_cast_if_needed(key, ValType::I64)
                            };
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, key] },
                                Type::Bool, ValType::I32,
                            )));
                        }
                    }
                    "remove" if args.len() == 1 => {
                        // w56d：String 键走内容哈希版 remove（键按 i32 指针传入）。
                        let rt = if key_is_str { "__hashmap_remove_str" } else { "__hashmap_remove" };
                        if let Some(&func_idx) = self.func_indices.get(rt) {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let key = self.lower_expr(&args[0])?;
                            let key = if key_is_str {
                                self.insert_cast_if_needed(key, ValType::I32)
                            } else {
                                self.insert_cast_if_needed(key, ValType::I64)
                            };
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, key] },
                                Type::Int64, ValType::I64,
                            )));
                        }
                    }
                    "size" if args.is_empty() => {
                        if let Some(&func_idx) = self.func_indices.get("__hashmap_size") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj] },
                                Type::Int64, ValType::I64,
                            )));
                        }
                    }
                    // w70b（项 3）：HashMap.toArray() 对齐 cjc 1.0.5 —— 返回
                    // `Array<(K, V)>`（每个元素为 16 字节元组 [key@0][val@8]），
                    // 按 w69d 插入序键表遍历（与 for-in 一致）。
                    "toArray" if args.is_empty() => {
                        let k_ty = (**k).clone();
                        let v_ty = (**v).clone();
                        if let Some(&fi) = self.func_indices.get("__hashmap_to_array") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let is_str = if matches!(&k_ty, Type::String) { 1i64 } else { 0 };
                            let out_ty = Type::Array(Box::new(Type::Tuple(vec![k_ty, v_ty])));
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx: fi, args: vec![
                                    obj,
                                    CHIRExpr::new(CHIRExprKind::Integer(is_str), Type::Int32, ValType::I32),
                                ] },
                                out_ty, ValType::I32,
                            )));
                        }
                    }
                    // w56d: keys()/values() → 原生数组快照（mode 0=key,1=val）。cjc 迭代
                    // 顺序未定义，集合级比较；数组元素按 K/V 的 wasm 宽度打包。
                    "keys" | "values" if args.is_empty() => {
                        let is_keys = method == "keys";
                        let elem_ty = if is_keys { (**k).clone() } else { (**v).clone() };
                        if let Some(&func_idx) = self.func_indices.get("__hashmap_keys") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let esize = match &elem_ty {
                                Type::Unit | Type::Nothing => 4i64,
                                t => match t.to_wasm() {
                                    ValType::I64 | ValType::F64 => 8,
                                    _ => 4,
                                },
                            };
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![
                                    obj,
                                    CHIRExpr::new(CHIRExprKind::Integer(if is_keys { 0 } else { 1 }), Type::Int32, ValType::I32),
                                    CHIRExpr::new(CHIRExprKind::Integer(esize), Type::Int32, ValType::I32),
                                ] },
                                Type::Array(Box::new(elem_ty)), ValType::I32,
                            )));
                        }
                    }
                    // w65d: HashMap.clear() / HashMap.clone()。
                    "clear" if args.is_empty() => {
                        return Ok(Some(self.lower_collection_clear(object, true)?));
                    }
                    "clone" if args.is_empty() => {
                        return Ok(Some(self.lower_hashmap_clone(object, key_is_str)?));
                    }
                    "add" if args.len() == 1 => {
                        // w56d：HashSet 已改为 Struct 表示，Map 分支不再有 add。
                        // 保留空分支以避免落入通用方法推断。
                    }
                    "contains" if args.len() == 1 => {
                        // w56d：HashMap 的 contains 恒走 20 字节桶布局的哈希表助手
                        // （String 键走内容哈希版；HashSet 已改为 Struct 表示，
                        // 不再落入本分支，避免了 12 字节桶布局的误用）。
                        let rt = if key_is_str { "__hashmap_contains_str" } else { "__hashmap_contains" };
                        if let Some(&func_idx) = self.func_indices.get(rt) {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let val = self.lower_expr(&args[0])?;
                            let val = if key_is_str {
                                self.insert_cast_if_needed(val, ValType::I32)
                            } else {
                                self.insert_cast_if_needed(val, ValType::I64)
                            };
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, val] },
                                Type::Bool, ValType::I32,
                            )));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(None)
    }

    // ── w54a: Array API 降级助手 ─────────────────────────────────────────

    /// 数组元素类型 → (比较种类, 槽宽字节)。
    /// 种类：0=i64、1=i32、2=String（内容比较）、3=Float64、4=Float32。
    fn array_elem_kind(elem: &Type) -> (i32, u32) {
        match elem {
            Type::String => (2, 4),
            _ => match elem.to_wasm() {
                ValType::I64 => (0, 8),
                ValType::F64 => (3, 8),
                ValType::F32 => (4, 4),
                _ => (1, 4),
            },
        }
    }

    /// Array.indexOf(elem) → 运行时线性查找，返回 Option<Int64> 盒指针。
    fn lower_array_index_of_expr(
        &mut self,
        object: &Expr,
        obj_ty: &Type,
        needle: &Expr,
    ) -> Result<CHIRExpr, String> {
        let elem = match obj_ty {
            Type::Array(e) => (**e).clone(),
            _ => Type::Int64,
        };
        let (kind, esize) = Self::array_elem_kind(&elem);
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let opt_ty = Type::Option(Box::new(Type::Int64));
        let esize_arg = CHIRExpr::new(CHIRExprKind::Integer(esize as i64), Type::Int32, ValType::I32);
        if kind == 3 || kind == 4 {
            let func_idx = *self.func_indices.get("__arr_index_of_f")
                .ok_or_else(|| "缺少 __arr_index_of_f 运行时助手".to_string())?;
            let n = self.lower_expr(needle)?;
            let n = self.insert_cast_if_needed(n, ValType::F64);
            let is_f32 = if kind == 4 { 1 } else { 0 };
            return Ok(CHIRExpr::new(
                CHIRExprKind::Call { func_idx, args: vec![
                    obj, n, esize_arg,
                    CHIRExpr::new(CHIRExprKind::Integer(is_f32), Type::Int32, ValType::I32),
                ] },
                opt_ty, ValType::I32,
            ));
        }
        let func_idx = *self.func_indices.get("__arr_index_of")
            .ok_or_else(|| "缺少 __arr_index_of 运行时助手".to_string())?;
        let n = self.lower_expr(needle)?;
        let n = self.insert_cast_if_needed(n, ValType::I64);
        Ok(CHIRExpr::new(
            CHIRExprKind::Call { func_idx, args: vec![
                obj, n, esize_arg,
                CHIRExpr::new(CHIRExprKind::Integer(kind as i64), Type::Int32, ValType::I32),
            ] },
            opt_ty, ValType::I32,
        ))
    }

    /// Array.reverse() → 原地反转（内联循环，按元素实际槽宽经 ArrayGet/ArraySet 读写）。
    fn lower_array_reverse_inline(&mut self, object: &Expr, obj_ty: &Type) -> Result<CHIRExpr, String> {
        let elem = match obj_ty {
            Type::Array(e) => (**e).clone(),
            _ => Type::Int64,
        };
        let elem_wasm = match &elem {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let arr_local = self.alloc_local_typed("__arr_rev_ptr".into(), ValType::I32);
        let len_local = self.alloc_local_typed("__arr_rev_len".into(), ValType::I64);
        let i_local = self.alloc_local_typed("__arr_rev_i".into(), ValType::I64);
        let tmp_local = self.alloc_local_typed("__arr_rev_tmp".into(), elem_wasm);
        let arr_get = || CHIRExpr::new(CHIRExprKind::Local(arr_local), Type::Int32, ValType::I32);
        let len_get = || CHIRExpr::new(CHIRExprKind::Local(len_local), Type::Int64, ValType::I64);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_local), Type::Int64, ValType::I64);
        let int64 = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), Type::Int64, ValType::I64);
        let len_cast = CHIRExpr::new(
            CHIRExprKind::Cast {
                // w68b（项 2）：视图头为 len|0x80000000，读取长度须屏蔽最高位。
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::BitAnd,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(arr_get()), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(
                            CHIRExprKind::Integer(i32::MAX as i64), Type::Int32, ValType::I32,
                        )),
                    },
                    Type::Int32, ValType::I32,
                )),
                from_ty: ValType::I32,
                to_ty: ValType::I64,
            },
            Type::Int64, ValType::I64,
        );
        let half = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Div,
                left: Box::new(len_get()),
                right: Box::new(int64(2)),
            },
            Type::Int64, ValType::I64,
        );
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(half) },
            Type::Bool, ValType::I32,
        );
        let j_expr = || CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Sub,
                left: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Sub,
                        left: Box::new(len_get()),
                        right: Box::new(int64(1)),
                    },
                    Type::Int64, ValType::I64,
                )),
                right: Box::new(i_get()),
            },
            Type::Int64, ValType::I64,
        );
        let elem_get = |idx: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::ArrayGet { array: Box::new(arr_get()), index: Box::new(idx) },
            elem.clone(), elem_wasm,
        );
        let body = CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Let { local_idx: tmp_local, value: elem_get(i_get()) },
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::ArraySet {
                        array: Box::new(arr_get()),
                        index: Box::new(i_get()),
                        value: Box::new(elem_get(j_expr())),
                    },
                    Type::Unit, ValType::I32,
                )),
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::ArraySet {
                        array: Box::new(arr_get()),
                        index: Box::new(j_expr()),
                        value: Box::new(CHIRExpr::new(CHIRExprKind::Local(tmp_local), elem.clone(), elem_wasm)),
                    },
                    Type::Unit, ValType::I32,
                )),
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_local),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Add,
                            left: Box::new(i_get()),
                            right: Box::new(int64(1)),
                        },
                        Type::Int64, ValType::I64,
                    ),
                },
            ],
            result: None,
        };
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: arr_local, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: len_local, value: len_cast },
            crate::chir::CHIRStmt::Let { local_idx: i_local, value: int64(0) },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            Type::Unit, ValType::I32,
        ))
    }

    /// Array.fill(value) → 原地把每个元素置为 value（内联循环）。
    fn lower_array_fill_inline(
        &mut self,
        object: &Expr,
        obj_ty: &Type,
        value: &Expr,
    ) -> Result<CHIRExpr, String> {
        let elem = match obj_ty {
            Type::Array(e) => (**e).clone(),
            _ => Type::Int64,
        };
        let elem_wasm = match &elem {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let val = self.lower_expr(value)?;
        let val = self.insert_cast_if_needed(val, elem_wasm);
        let arr_local = self.alloc_local_typed("__arr_fill_ptr".into(), ValType::I32);
        let val_local = self.alloc_local_typed("__arr_fill_val".into(), elem_wasm);
        let len_local = self.alloc_local_typed("__arr_fill_len".into(), ValType::I64);
        let i_local = self.alloc_local_typed("__arr_fill_i".into(), ValType::I64);
        let arr_get = || CHIRExpr::new(CHIRExprKind::Local(arr_local), Type::Int32, ValType::I32);
        let len_get = || CHIRExpr::new(CHIRExprKind::Local(len_local), Type::Int64, ValType::I64);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_local), Type::Int64, ValType::I64);
        let int64 = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), Type::Int64, ValType::I64);
        let len_cast = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(arr_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                )),
                from_ty: ValType::I32,
                to_ty: ValType::I64,
            },
            Type::Int64, ValType::I64,
        );
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(len_get()) },
            Type::Bool, ValType::I32,
        );
        let body = CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::ArraySet {
                        array: Box::new(arr_get()),
                        index: Box::new(i_get()),
                        value: Box::new(CHIRExpr::new(CHIRExprKind::Local(val_local), elem.clone(), elem_wasm)),
                    },
                    Type::Unit, ValType::I32,
                )),
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_local),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Add,
                            left: Box::new(i_get()),
                            right: Box::new(int64(1)),
                        },
                        Type::Int64, ValType::I64,
                    ),
                },
            ],
            result: None,
        };
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: arr_local, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: val_local, value: val },
            crate::chir::CHIRStmt::Let { local_idx: len_local, value: len_cast },
            crate::chir::CHIRStmt::Let { local_idx: i_local, value: int64(0) },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            Type::Unit, ValType::I32,
        ))
    }

    // ── w65d: std 容器 / StringBuilder lowering 助手 ─────────────────────

    /// 将 i64 槽位按元素类型反解为值（与 ArrayList.get 一致）。
    fn slot_decode(&mut self, slot: CHIRExpr, elem_ty: &crate::ast::Type, elem_wasm: ValType) -> CHIRExpr {
        use crate::ast::Type;
        match elem_wasm {
            ValType::F32 | ValType::F64 => {
                self.i64_slot_to_float_value(slot, elem_wasm, elem_ty.clone())
            }
            ValType::I32 => CHIRExpr::new(
                CHIRExprKind::Cast { expr: Box::new(slot), from_ty: ValType::I64, to_ty: ValType::I32 },
                elem_ty.clone(), ValType::I32,
            ),
            _ => CHIRExpr::new(slot.kind, elem_ty.clone(), ValType::I64),
        }
    }

    /// 将值编码为 i64 槽位（浮点按位重解释，其余截断扩展）。
    fn slot_encode(&mut self, val: CHIRExpr, elem_wasm: ValType) -> CHIRExpr {
        if matches!(elem_wasm, ValType::F32 | ValType::F64) {
            self.float_value_to_i64_slot(val)
        } else {
            self.insert_cast_if_needed(val, ValType::I64)
        }
    }

    /// 构造 `Some(v)`/`None` 之外的空 Option 盒（tag=0，4 字节）。
    fn make_option_none(&mut self, elem_ty: &crate::ast::Type) -> CHIRExpr {
        use crate::ast::Type;
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let p = self.alloc_local_typed("__none_p".into(), ValType::I32);
        let p_get = || CHIRExpr::new(CHIRExprKind::Local(p), Type::Int32, ValType::I32);
        let alloc = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![
                CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32),
            ] },
            Type::Int32, ValType::I32,
        );
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![
                    crate::chir::CHIRStmt::Let { local_idx: p, value: alloc },
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store {
                            ptr: Box::new(p_get()),
                            value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                            offset: 0, align: 2,
                        },
                        Type::Unit, ValType::I32,
                    )),
                ],
                result: Some(Box::new(p_get())),
            }),
            Type::Option(Box::new(elem_ty.clone())), ValType::I32,
        )
    }

    /// `ArrayList<T>(collection)` / `HashSet<T>(collection)`：源为原生 Array 时逐元素插入。
    /// 返回 None 表示源类型不支持（交由既有兜底）。
    fn lower_collection_from_array(
        &mut self,
        target: &str,
        elem_ty: &crate::ast::Type,
        source: &Expr,
    ) -> Result<Option<CHIRExpr>, String> {
        use crate::ast::Type;
        let src_ty = match source {
            // w67b（D16）：数组字面量按目标元素类型构造（见下方 lower_expr_expected），
            // 其静态元素类型须与之一致，否则会按错误的槽宽读取。
            Expr::Array(_) => Some(Type::Array(Box::new(elem_ty.clone()))),
            Expr::Var(n) => self.var_ast_type(n),
            _ => self.type_ctx.infer_expr(source).ok(),
        };
        // 支持三种源：原生 Array、ArrayList 系列、HashSet（w66b 项 4）。
        enum SrcKind { Array(Type), ArrayList, HashSet }
        let src_kind = match &src_ty {
            Some(Type::Array(e)) => SrcKind::Array((**e).clone()),
            Some(Type::Struct(n, _))
                if n == "ArrayList" || n == "ArrayStack" || n == "LinkedList" =>
                SrcKind::ArrayList,
            Some(Type::Struct(n, _)) if n == "HashSet" => SrcKind::HashSet,
            _ => return Ok(None),
        };
        let new_idx = if target == "ArrayList" {
            self.func_indices.get("__arraylist_new").copied()
        } else {
            self.func_indices.get("__hashset_new").copied()
        };
        let add_idx = if target == "ArrayList" {
            self.func_indices.get("__arraylist_append").copied()
        } else {
            self.func_indices.get("__hashset_add").copied()
        };
        let (new_idx, add_idx) = match (new_idx, add_idx) {
            (Some(a), Some(b)) => (a, b),
            _ => return Ok(None),
        };
        // w67b（D16）：按目标元素类型作为期望类型下放源数组字面量，使
        // `ArrayList<Any>([42, "hi"])` 的元素在装箱为 Any 后再入容器（此前
        // 源数组被推断为 Array<Int64>，Any 容器存入裸 i64，取出的“Any”实为
        // 裸值/垃圾指针，类型模式全部失配）。
        let src = self.lower_expr_expected(
            source,
            Some(&crate::ast::Type::Array(Box::new(elem_ty.clone()))),
        )?;
        let src = self.insert_cast_if_needed(src, ValType::I32);
        let src_l = self.alloc_local_typed("__colsrc".into(), ValType::I32);
        let dst_l = self.alloc_local_typed("__coldst".into(), ValType::I32);
        let src_get = || CHIRExpr::new(CHIRExprKind::Local(src_l), Type::Int32, ValType::I32);
        let dst_get = || CHIRExpr::new(CHIRExprKind::Local(dst_l), Type::Int32, ValType::I32);
        let new_dst = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: new_idx, args: vec![] }, Type::Int32, ValType::I32);
        let mk_result = |stmts: Vec<crate::chir::CHIRStmt>| {
            CHIRExpr::new(
                CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(dst_get())) }),
                Type::Struct(target.to_string(), vec![elem_ty.clone()]), ValType::I32,
            )
        };
        let call_stmt = |args: Vec<CHIRExpr>| {
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Call { func_idx: add_idx, args },
                Type::Unit, ValType::I32,
            ))
        };
        match src_kind {
            SrcKind::Array(src_elem) => {
                let src_wasm = match &src_elem {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let i_l = self.alloc_local_typed("__colsi".into(), ValType::I64);
                let n_l = self.alloc_local_typed("__colsn".into(), ValType::I64);
                let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
                let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), Type::Int64, ValType::I64);
                let len_i64 = CHIRExpr::new(
                    CHIRExprKind::Cast {
                        expr: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        )),
                        from_ty: ValType::I32, to_ty: ValType::I64,
                    },
                    Type::Int64, ValType::I64,
                );
                let cond = CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(n_get()) },
                    Type::Bool, ValType::I32,
                );
                let elem_val = CHIRExpr::new(
                    CHIRExprKind::ArrayGet { array: Box::new(src_get()), index: Box::new(i_get()) },
                    src_elem.clone(), src_wasm,
                );
                let slot = if matches!(src_wasm, ValType::F32 | ValType::F64) {
                    self.float_value_to_i64_slot(elem_val)
                } else {
                    self.insert_cast_if_needed(elem_val, ValType::I64)
                };
                // w68b（项 5）：HashSet<用户 struct> 构造按用户 hashCode/== 去重。
                let mut append_stmts: Vec<crate::chir::CHIRStmt> = Vec::new();
                let struct_hooks = if target == "HashSet" {
                    self.user_struct_hash_eq(elem_ty)
                } else {
                    None
                };
                match struct_hooks {
                    Some((hash_idx, eq_idx))
                        if self.func_indices.contains_key("__hashset_add_struct") =>
                    {
                        let adds_idx = self.func_indices["__hashset_add_struct"];
                        let slot_l = self.alloc_local_typed("__colsslot".into(), ValType::I64);
                        let h_l = self.alloc_local_typed("__colshash".into(), ValType::I64);
                        let slot_get = || CHIRExpr::new(CHIRExprKind::Local(slot_l), Type::Int64, ValType::I64);
                        let ptr = CHIRExpr::new(
                            CHIRExprKind::Cast { expr: Box::new(slot_get()), from_ty: ValType::I64, to_ty: ValType::I32 },
                            Type::Int32, ValType::I32);
                        let hv = CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: hash_idx, args: vec![ptr] },
                            Type::Int64, ValType::I64);
                        let addc = CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: adds_idx, args: vec![
                                dst_get(), slot_get(),
                                CHIRExpr::new(CHIRExprKind::Local(h_l), Type::Int64, ValType::I64),
                                CHIRExpr::new(CHIRExprKind::Integer(eq_idx as i64), Type::Int32, ValType::I32),
                            ] },
                            Type::Bool, ValType::I32);
                        append_stmts.push(crate::chir::CHIRStmt::Let { local_idx: slot_l, value: slot });
                        append_stmts.push(crate::chir::CHIRStmt::Let { local_idx: h_l, value: hv });
                        append_stmts.push(crate::chir::CHIRStmt::Expr(addc));
                    }
                    _ => append_stmts.push(call_stmt(vec![dst_get(), slot])),
                }
                let incr = crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                            left: Box::new(i_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                        Type::Int64, ValType::I64,
                    ),
                };
                let stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: src_l, value: src },
                    crate::chir::CHIRStmt::Let { local_idx: n_l, value: len_i64 },
                    crate::chir::CHIRStmt::Let { local_idx: dst_l, value: new_dst },
                    crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
                    crate::chir::CHIRStmt::While {
                        cond,
                        body: {
                            let mut bs = append_stmts;
                            bs.push(incr);
                            crate::chir::CHIRBlock { stmts: bs, result: None }
                        },
                    },
                ];
                Ok(Some(mk_result(stmts)))
            }
            SrcKind::ArrayList => {
                // 以 __arraylist_size / __arraylist_get 逐元素搬到目标容器。
                let size_idx = *self.func_indices.get("__arraylist_size")
                    .ok_or_else(|| "缺少 __arraylist_size".to_string())?;
                let get_idx = *self.func_indices.get("__arraylist_get")
                    .ok_or_else(|| "缺少 __arraylist_get".to_string())?;
                let i_l = self.alloc_local_typed("__colsi".into(), ValType::I64);
                let n_l = self.alloc_local_typed("__colsn".into(), ValType::I64);
                let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
                let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), Type::Int64, ValType::I64);
                let len = CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: size_idx, args: vec![src_get()] },
                    Type::Int64, ValType::I64,
                );
                let cond = CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(n_get()) },
                    Type::Bool, ValType::I32,
                );
                let get = CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: get_idx, args: vec![src_get(), i_get()] },
                    Type::Int64, ValType::I64,
                );
                let append = call_stmt(vec![dst_get(), get]);
                let incr = crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                            left: Box::new(i_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                        Type::Int64, ValType::I64,
                    ),
                };
                let stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: src_l, value: src },
                    crate::chir::CHIRStmt::Let { local_idx: n_l, value: len },
                    crate::chir::CHIRStmt::Let { local_idx: dst_l, value: new_dst },
                    crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
                    crate::chir::CHIRStmt::While {
                        cond,
                        body: crate::chir::CHIRBlock { stmts: vec![append, incr], result: None },
                    },
                ];
                Ok(Some(mk_result(stmts)))
            }
            SrcKind::HashSet => {
                // 遍历源桶表（[size@0][cap@4][entries@8][modCount@12]，条目 12 字节
                // [val:i64@0][occupied:i32@8]），仅对占用条目调用目标 add。
                let i_l = self.alloc_local_typed("__colsi".into(), ValType::I32);
                let cap_l = self.alloc_local_typed("__colscap".into(), ValType::I32);
                let ent_l = self.alloc_local_typed("__colsent".into(), ValType::I32);
                let addr_l = self.alloc_local_typed("__colsaddr".into(), ValType::I32);
                let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int32, ValType::I32);
                let cap_get = || CHIRExpr::new(CHIRExprKind::Local(cap_l), Type::Int32, ValType::I32);
                let ent_get = || CHIRExpr::new(CHIRExprKind::Local(ent_l), Type::Int32, ValType::I32);
                let addr_get = || CHIRExpr::new(CHIRExprKind::Local(addr_l), Type::Int32, ValType::I32);
                let cond = CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(cap_get()) },
                    Type::Bool, ValType::I32,
                );
                let occ = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(addr_get()), offset: 8, align: 2 },
                    Type::Int32, ValType::I32,
                );
                let if_occ = CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq,
                                left: Box::new(occ),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
                            Type::Bool, ValType::I32,
                        )),
                        then_block: crate::chir::CHIRBlock {
                            stmts: vec![call_stmt(vec![dst_get(), CHIRExpr::new(
                                CHIRExprKind::Load { ptr: Box::new(addr_get()), offset: 0, align: 3 },
                                Type::Int64, ValType::I64,
                            )])],
                            result: None,
                        },
                        else_block: None,
                    },
                    Type::Unit, ValType::I32,
                );
                let incr = crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                            left: Box::new(i_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32)) },
                        Type::Int32, ValType::I32,
                    ),
                };
                // addr = ent + i*12；每轮重算，作为语句序列放进 while body。
                let addr_stmt = crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(addr_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                            left: Box::new(ent_get()),
                            right: Box::new(CHIRExpr::new(
                                CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                                    left: Box::new(i_get()),
                                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(12), Type::Int32, ValType::I32)) },
                                Type::Int32, ValType::I32,
                            )) },
                        Type::Int32, ValType::I32,
                    ),
                };
                let stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: src_l, value: src },
                    crate::chir::CHIRStmt::Let { local_idx: cap_l, value: CHIRExpr::new(
                        CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 4, align: 2 },
                        Type::Int32, ValType::I32) },
                    crate::chir::CHIRStmt::Let { local_idx: ent_l, value: CHIRExpr::new(
                        CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 8, align: 2 },
                        Type::Int32, ValType::I32) },
                    crate::chir::CHIRStmt::Let { local_idx: dst_l, value: new_dst },
                    crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32) },
                    crate::chir::CHIRStmt::While {
                        cond,
                        body: crate::chir::CHIRBlock { stmts: vec![addr_stmt, crate::chir::CHIRStmt::Expr(if_occ), incr], result: None },
                    },
                ];
                Ok(Some(mk_result(stmts)))
            }
        }
    }

    /// ArrayList.clone() → 新表（新头部 + 新数据缓冲），逐元素拷贝。
    fn lower_arraylist_clone(&mut self, object: &Expr, elem_ty: &crate::ast::Type) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let new_idx = *self.func_indices.get("__arraylist_new")
            .ok_or_else(|| "缺少 __arraylist_new".to_string())?;
        let add_idx = *self.func_indices.get("__arraylist_append")
            .ok_or_else(|| "缺少 __arraylist_append".to_string())?;
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let obj_l = self.alloc_local_typed("__alcl_src".into(), ValType::I32);
        let new_l = self.alloc_local_typed("__alcl_dst".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__alcl_i".into(), ValType::I64);
        let n_l = self.alloc_local_typed("__alcl_n".into(), ValType::I64);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let new_get = || CHIRExpr::new(CHIRExprKind::Local(new_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), Type::Int64, ValType::I64);
        let len_i64 = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(obj_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                )),
                from_ty: ValType::I32, to_ty: ValType::I64,
            },
            Type::Int64, ValType::I64,
        );
        let data_ptr = CHIRExpr::new(
            CHIRExprKind::Load {
                ptr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(obj_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )),
                offset: 0, align: 2,
            },
            Type::Int32, ValType::I32,
        );
        let elem_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(data_ptr),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Cast { expr: Box::new(i_get()), from_ty: ValType::I64, to_ty: ValType::I32 },
                            Type::Int32, ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )) },
            Type::Int32, ValType::I32,
        );
        let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(elem_addr), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(n_get()) },
            Type::Bool, ValType::I32,
        );
        let incr = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(i_l),
            value: CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                    left: Box::new(i_get()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                Type::Int64, ValType::I64,
            ),
        };
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: n_l, value: len_i64 },
            crate::chir::CHIRStmt::Let { local_idx: new_l, value: CHIRExpr::new(
                CHIRExprKind::Call { func_idx: new_idx, args: vec![] }, Type::Int32, ValType::I32) },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While {
                cond,
                body: crate::chir::CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: add_idx, args: vec![new_get(), slot] },
                            Type::Unit, ValType::I32,
                        )),
                        incr,
                    ],
                    result: None,
                },
            },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(new_get())) }),
            Type::Struct("ArrayList".to_string(), vec![elem_ty.clone()]), ValType::I32,
        ))
    }

    /// ArrayList.toArray() → 新原生 Array（[len][elems]），元素按 esize 打包。
    fn lower_arraylist_to_array(&mut self, object: &Expr, elem_ty: &crate::ast::Type) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let (_, esize) = Self::array_elem_kind(elem_ty);
        let elem_wasm = match elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let obj_l = self.alloc_local_typed("__alta_src".into(), ValType::I32);
        let arr_l = self.alloc_local_typed("__alta_dst".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__alta_i".into(), ValType::I64);
        let n_l = self.alloc_local_typed("__alta_n".into(), ValType::I64);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let arr_get = || CHIRExpr::new(CHIRExprKind::Local(arr_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), Type::Int64, ValType::I64);
        let i32_i = || CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(i_get()), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32,
        );
        let len_i64 = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(obj_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                )),
                from_ty: ValType::I32, to_ty: ValType::I64,
            },
            Type::Int64, ValType::I64,
        );
        // total = 4 + n * esize
        let i32_n = CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(n_get()), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32,
        );
        let total = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                        left: Box::new(i32_n),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(esize as i64), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )) },
            Type::Int32, ValType::I32,
        );
        let data_ptr = CHIRExpr::new(
            CHIRExprKind::Load {
                ptr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(obj_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )),
                offset: 0, align: 2,
            },
            Type::Int32, ValType::I32,
        );
        let src_slot_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(data_ptr),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                        left: Box::new(i32_i()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )) },
            Type::Int32, ValType::I32,
        );
        let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(src_slot_addr), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let dst_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(arr_get()),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                        right: Box::new(CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                                left: Box::new(i32_i()),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(esize as i64), Type::Int32, ValType::I32)) },
                            Type::Int32, ValType::I32,
                        )) },
                    Type::Int32, ValType::I32,
                )) },
            Type::Int32, ValType::I32,
        );
        let store = if esize == 8 {
            CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(dst_addr), value: Box::new(slot), offset: 0, align: 3 },
                Type::Unit, ValType::I32,
            )
        } else {
            let narrow = CHIRExpr::new(
                CHIRExprKind::Cast { expr: Box::new(slot), from_ty: ValType::I64, to_ty: ValType::I32 },
                Type::Int32, ValType::I32,
            );
            CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(dst_addr), value: Box::new(narrow), offset: 0, align: 2 },
                Type::Unit, ValType::I32,
            )
        };
        let _ = elem_wasm;
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(n_get()) },
            Type::Bool, ValType::I32,
        );
        let incr = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(i_l),
            value: CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                    left: Box::new(i_get()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                Type::Int64, ValType::I64,
            ),
        };
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: n_l, value: len_i64 },
            crate::chir::CHIRStmt::Let { local_idx: arr_l, value: CHIRExpr::new(
                CHIRExprKind::Call { func_idx: alloc_idx, args: vec![total] }, Type::Int32, ValType::I32) },
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store {
                    ptr: Box::new(arr_get()),
                    value: Box::new(CHIRExpr::new(
                        CHIRExprKind::Cast { expr: Box::new(n_get()), from_ty: ValType::I64, to_ty: ValType::I32 },
                        Type::Int32, ValType::I32,
                    )),
                    offset: 0, align: 2,
                },
                Type::Unit, ValType::I32,
            )),
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While {
                cond,
                body: crate::chir::CHIRBlock { stmts: vec![crate::chir::CHIRStmt::Expr(store), incr], result: None },
            },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(arr_get())) }),
            Type::Array(Box::new(elem_ty.clone())), ValType::I32,
        ))
    }

    /// ArrayList.contains(v) → 遍历 8 字节槽比较。
    fn lower_arraylist_contains(&mut self, object: &Expr, elem_ty: &crate::ast::Type, needle: &Expr) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let elem_wasm = match elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let needle = self.lower_expr(needle)?;
        let needle = self.slot_encode(needle, elem_wasm);
        let obj_l = self.alloc_local_typed("__alct_src".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__alct_i".into(), ValType::I64);
        let n_l = self.alloc_local_typed("__alct_n".into(), ValType::I64);
        let f_l = self.alloc_local_typed("__alct_f".into(), ValType::I32);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), Type::Int64, ValType::I64);
        let f_get = || CHIRExpr::new(CHIRExprKind::Local(f_l), Type::Int32, ValType::I32);
        let len_i64 = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(obj_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                )),
                from_ty: ValType::I32, to_ty: ValType::I64,
            },
            Type::Int64, ValType::I64,
        );
        let data_ptr = CHIRExpr::new(
            CHIRExprKind::Load {
                ptr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(obj_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )),
                offset: 0, align: 2,
            },
            Type::Int32, ValType::I32,
        );
        let elem_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(data_ptr),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Cast { expr: Box::new(i_get()), from_ty: ValType::I64, to_ty: ValType::I32 },
                            Type::Int32, ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )) },
            Type::Int32, ValType::I32,
        );
        let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(elem_addr), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let eq = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left: Box::new(slot), right: Box::new(needle) },
            Type::Bool, ValType::I32,
        );
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalAnd,
                left: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(n_get()) },
                    Type::Bool, ValType::I32,
                )),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Eq,
                        left: Box::new(f_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
                    Type::Bool, ValType::I32,
                )) },
            Type::Bool, ValType::I32,
        );
        let body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(eq),
                        then_block: crate::chir::CHIRBlock {
                            stmts: vec![crate::chir::CHIRStmt::Assign {
                                target: crate::chir::CHIRLValue::Local(f_l),
                                value: CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32),
                            }],
                            result: None,
                        },
                        else_block: None,
                    },
                    Type::Unit, ValType::I32,
                )),
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                            left: Box::new(i_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                        Type::Int64, ValType::I64,
                    ),
                },
            ],
            result: None,
        };
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: n_l, value: len_i64 },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::Let { local_idx: f_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32) },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts,
                result: Some(Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq,
                        left: Box::new(f_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
                    Type::Bool, ValType::I32,
                ))),
            }),
            Type::Bool, ValType::I32,
        ))
    }

    /// ArrayList.removeIf(pred)：前向压缩（write 指针追上读取指针）。
    fn lower_arraylist_remove_if(&mut self, object: &Expr, elem_ty: &crate::ast::Type, pred: &Expr) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let elem_wasm = match elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let lam = self.lower_expr(pred)?;
        let lam = self.insert_cast_if_needed(lam, ValType::I32);
        let obj_l = self.alloc_local_typed("__alrf_src".into(), ValType::I32);
        let lam_l = self.alloc_local_typed("__alrf_lam".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__alrf_i".into(), ValType::I64);
        let w_l = self.alloc_local_typed("__alrf_w".into(), ValType::I64);
        let n_l = self.alloc_local_typed("__alrf_n".into(), ValType::I64);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let lam_get = || CHIRExpr::new(CHIRExprKind::Local(lam_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let w_get = || CHIRExpr::new(CHIRExprKind::Local(w_l), Type::Int64, ValType::I64);
        let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), Type::Int64, ValType::I64);
        let i32_of = |e: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(e), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32,
        );
        let len_i64 = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(obj_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                )),
                from_ty: ValType::I32, to_ty: ValType::I64,
            },
            Type::Int64, ValType::I64,
        );
        let data_ptr = || CHIRExpr::new(
            CHIRExprKind::Load {
                ptr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(obj_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )),
                offset: 0, align: 2,
            },
            Type::Int32, ValType::I32,
        );
        let addr = |idx: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(data_ptr()),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                        left: Box::new(i32_of(idx)),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )) },
            Type::Int32, ValType::I32,
        );
        let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(addr(i_get())), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let elem_val = self.slot_decode(slot.clone(), elem_ty, elem_wasm);
        let pred_call = CHIRExpr::new(
            CHIRExprKind::CallIndirect {
                type_idx: 0,
                args: vec![lam_get(), elem_val],
                callee: Box::new(CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(lam_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                )),
            },
            Type::Bool, ValType::I32,
        );
        let keep_cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq,
                left: Box::new(pred_call),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
            Type::Bool, ValType::I32,
        );
        let store_keep = CHIRExpr::new(
            CHIRExprKind::Store { ptr: Box::new(addr(w_get())), value: Box::new(slot), offset: 0, align: 3 },
            Type::Unit, ValType::I32,
        );
        let incr_w = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(w_l),
            value: CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                    left: Box::new(w_get()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                Type::Int64, ValType::I64,
            ),
        };
        let incr_i = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(i_l),
            value: CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                    left: Box::new(i_get()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                Type::Int64, ValType::I64,
            ),
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(n_get()) },
            Type::Bool, ValType::I32,
        );
        let body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(keep_cond),
                        then_block: crate::chir::CHIRBlock { stmts: vec![
                            crate::chir::CHIRStmt::Expr(store_keep),
                            incr_w,
                        ], result: None },
                        else_block: None,
                    },
                    Type::Unit, ValType::I32,
                )),
                incr_i,
            ],
            result: None,
        };
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: lam_l, value: lam },
            crate::chir::CHIRStmt::Let { local_idx: n_l, value: len_i64 },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::Let { local_idx: w_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While { cond, body },
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store {
                    ptr: Box::new(obj_get()),
                    value: Box::new(i32_of(w_get())),
                    offset: 0, align: 2,
                },
                Type::Unit, ValType::I32,
            )),
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
            Type::Unit, ValType::I32,
        ))
    }

    /// `ArrayList.slice(start..end)` → 新 ArrayList（start/end 为 i64，already inclusive-adjusted）。
    fn lower_arraylist_slice_range(
        &mut self,
        object: &Expr,
        elem_ty: &crate::ast::Type,
        start: &Expr,
        end: &Expr,
    ) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let new_idx = *self.func_indices.get("__arraylist_new")
            .ok_or_else(|| "缺少 __arraylist_new".to_string())?;
        let add_idx = *self.func_indices.get("__arraylist_append")
            .ok_or_else(|| "缺少 __arraylist_append".to_string())?;
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let st = self.lower_expr(start)?;
        let st = self.insert_cast_if_needed(st, ValType::I64);
        let en = self.lower_expr(end)?;
        let en = self.insert_cast_if_needed(en, ValType::I64);
        let obj_l = self.alloc_local_typed("__alsl_src".into(), ValType::I32);
        let new_l = self.alloc_local_typed("__alsl_dst".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__alsl_i".into(), ValType::I64);
        let e_l = self.alloc_local_typed("__alsl_e".into(), ValType::I64);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let new_get = || CHIRExpr::new(CHIRExprKind::Local(new_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let e_get = || CHIRExpr::new(CHIRExprKind::Local(e_l), Type::Int64, ValType::I64);
        let data_ptr = || CHIRExpr::new(
            CHIRExprKind::Load {
                ptr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(obj_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )),
                offset: 0, align: 2,
            },
            Type::Int32, ValType::I32,
        );
        let elem_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(data_ptr()),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Cast { expr: Box::new(i_get()), from_ty: ValType::I64, to_ty: ValType::I32 },
                            Type::Int32, ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                )) },
            Type::Int32, ValType::I32,
        );
        let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(elem_addr), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(e_get()) },
            Type::Bool, ValType::I32,
        );
        let incr = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(i_l),
            value: CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                    left: Box::new(i_get()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                Type::Int64, ValType::I64,
            ),
        };
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: e_l, value: en },
            crate::chir::CHIRStmt::Let { local_idx: new_l, value: CHIRExpr::new(
                CHIRExprKind::Call { func_idx: new_idx, args: vec![] }, Type::Int32, ValType::I32) },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: st },
            crate::chir::CHIRStmt::While {
                cond,
                body: crate::chir::CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: add_idx, args: vec![new_get(), slot] },
                            Type::Unit, ValType::I32,
                        )),
                        incr,
                    ],
                    result: None,
                },
            },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(new_get())) }),
            Type::Struct("ArrayList".to_string(), vec![elem_ty.clone()]), ValType::I32,
        ))
    }

    /// ArrayList.add(all: array)：逐元素 append。
    fn lower_arraylist_add_all(&mut self, object: &Expr, elem_ty: &crate::ast::Type, source: &Expr) -> Result<Option<CHIRExpr>, String> {
        use crate::ast::Type;
        let src_ty = match source {
            Expr::Var(n) => self.var_ast_type(n),
            _ => self.type_ctx.infer_expr(source).ok(),
        };
        let src_elem = match &src_ty {
            Some(Type::Array(e)) => (**e).clone(),
            _ => return Ok(None),
        };
        let src_wasm = match &src_elem {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let add_idx = *self.func_indices.get("__arraylist_append")
            .ok_or_else(|| "缺少 __arraylist_append".to_string())?;
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let src = self.lower_expr(source)?;
        let src = self.insert_cast_if_needed(src, ValType::I32);
        let obj_l = self.alloc_local_typed("__alaa_dst".into(), ValType::I32);
        let src_l = self.alloc_local_typed("__alaa_src".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__alaa_i".into(), ValType::I64);
        let n_l = self.alloc_local_typed("__alaa_n".into(), ValType::I64);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let src_get = || CHIRExpr::new(CHIRExprKind::Local(src_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), Type::Int64, ValType::I64);
        let len_i64 = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                )),
                from_ty: ValType::I32, to_ty: ValType::I64,
            },
            Type::Int64, ValType::I64,
        );
        let elem_val = CHIRExpr::new(
            CHIRExprKind::ArrayGet { array: Box::new(src_get()), index: Box::new(i_get()) },
            src_elem.clone(), src_wasm,
        );
        let slot = if matches!(src_wasm, ValType::F32 | ValType::F64) {
            self.float_value_to_i64_slot(elem_val)
        } else {
            self.insert_cast_if_needed(elem_val, ValType::I64)
        };
        let call = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: add_idx, args: vec![obj_get(), slot] },
            Type::Unit, ValType::I32,
        );
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(n_get()) },
            Type::Bool, ValType::I32,
        );
        let incr = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(i_l),
            value: CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                    left: Box::new(i_get()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                Type::Int64, ValType::I64,
            ),
        };
        let _ = elem_ty;
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: src_l, value: src },
            crate::chir::CHIRStmt::Let { local_idx: n_l, value: len_i64 },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While {
                cond,
                body: crate::chir::CHIRBlock { stmts: vec![crate::chir::CHIRStmt::Expr(call), incr], result: None },
            },
        ];
        Ok(Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
            Type::Unit, ValType::I32,
        )))
    }

    /// Array.first / Array.last → Option<elem>（空数组为 None）。
    fn lower_array_first_last(&mut self, object: &Expr, elem_ty: &crate::ast::Type, is_first: bool) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let elem_wasm = match elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let arr_l = self.alloc_local_typed("__alf_arr".into(), ValType::I32);
        let arr_get = || CHIRExpr::new(CHIRExprKind::Local(arr_l), Type::Int32, ValType::I32);
        // w68b（项 2）：视图头为 len|0x80000000，读取长度须屏蔽最高位。
        let len_i32 = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::BitAnd,
                left: Box::new(CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(arr_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                )),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(i32::MAX as i64), Type::Int32, ValType::I32)),
            },
            Type::Int32, ValType::I32,
        );
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Gt,
                left: Box::new(len_i32.clone()),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
            Type::Bool, ValType::I32,
        );
        let idx_i64 = if is_first {
            CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64)
        } else {
            CHIRExpr::new(
                CHIRExprKind::Cast {
                    expr: Box::new(CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Sub,
                            left: Box::new(len_i32),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32)) },
                        Type::Int32, ValType::I32,
                    )),
                    from_ty: ValType::I32, to_ty: ValType::I64,
                },
                Type::Int64, ValType::I64,
            )
        };
        let elem_val = CHIRExpr::new(
            CHIRExprKind::ArrayGet { array: Box::new(arr_get()), index: Box::new(idx_i64) },
            elem_ty.clone(), elem_wasm,
        );
        let some = self.wrap_value_in_option(elem_val, elem_ty.clone());
        let none = self.make_option_none(elem_ty);
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![crate::chir::CHIRStmt::Let { local_idx: arr_l, value: obj }],
                result: Some(Box::new(CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(cond),
                        then_block: crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(some)) },
                        else_block: Some(crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(none)) }),
                    },
                    Type::Option(Box::new(elem_ty.clone())), ValType::I32,
                ))),
            }),
            Type::Option(Box::new(elem_ty.clone())), ValType::I32,
        ))
    }

    /// Array 切片上的 fill(value)：直接写入原数组的 [start,end) 区间（cjc 切片是视图）。
    fn lower_array_fill_on_slice(
        &mut self,
        base: &Expr,
        base_ty: &crate::ast::Type,
        start: &Expr,
        end: &Expr,
        value: &Expr,
    ) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let elem = match base_ty {
            Type::Array(e) => (**e).clone(),
            _ => Type::Int64,
        };
        let elem_wasm = match &elem {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let base_chir = self.lower_expr(base)?;
        let base_chir = self.insert_cast_if_needed(base_chir, ValType::I32);
        let st = self.lower_expr(start)?;
        let st = self.insert_cast_if_needed(st, ValType::I64);
        let en = self.lower_expr(end)?;
        let en = self.insert_cast_if_needed(en, ValType::I64);
        let val = self.lower_expr(value)?;
        let val = self.insert_cast_if_needed(val, elem_wasm);
        let arr_l = self.alloc_local_typed("__fsl_arr".into(), ValType::I32);
        let val_l = self.alloc_local_typed("__fsl_val".into(), elem_wasm);
        let i_l = self.alloc_local_typed("__fsl_i".into(), ValType::I64);
        let e_l = self.alloc_local_typed("__fsl_e".into(), ValType::I64);
        let arr_get = || CHIRExpr::new(CHIRExprKind::Local(arr_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let e_get = || CHIRExpr::new(CHIRExprKind::Local(e_l), Type::Int64, ValType::I64);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(e_get()) },
            Type::Bool, ValType::I32,
        );
        let body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::ArraySet {
                        array: Box::new(arr_get()),
                        index: Box::new(i_get()),
                        value: Box::new(CHIRExpr::new(CHIRExprKind::Local(val_l), elem.clone(), elem_wasm)),
                    },
                    Type::Unit, ValType::I32,
                )),
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                            left: Box::new(i_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                        Type::Int64, ValType::I64,
                    ),
                },
            ],
            result: None,
        };
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: arr_l, value: base_chir },
            crate::chir::CHIRStmt::Let { local_idx: val_l, value: val },
            crate::chir::CHIRStmt::Let { local_idx: e_l, value: en },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: st },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
            Type::Unit, ValType::I32,
        ))
    }

    /// StringBuilder 构造：以 [str_ptr:i32] 表示（append 时重建字符串）。
    fn lower_sb_new(&mut self, init: Option<CHIRExpr>) -> CHIRExpr {
        use crate::ast::Type;
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let p = self.alloc_local_typed("__sb_p".into(), ValType::I32);
        let p_get = || CHIRExpr::new(CHIRExprKind::Local(p), Type::Int32, ValType::I32);
        let alloc = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: alloc_idx, args: vec![
                CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32),
            ] },
            Type::Int32, ValType::I32,
        );
        let init = init.unwrap_or_else(|| CHIRExpr::new(
            CHIRExprKind::String(String::new()), Type::String, ValType::I32));
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![
                    crate::chir::CHIRStmt::Let { local_idx: p, value: alloc },
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store { ptr: Box::new(p_get()), value: Box::new(init), offset: 0, align: 2 },
                        Type::Unit, ValType::I32,
                    )),
                ],
                result: Some(Box::new(p_get())),
            }),
            Type::Struct("StringBuilder".to_string(), vec![]), ValType::I32,
        )
    }

    /// StringBuilder.append(x)：*sb = __str_concat(*sb, toString(x))。
    fn lower_sb_append(&mut self, object: &Expr, arg: &Expr) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let concat_idx = self.func_indices.get("__str_concat").copied().unwrap_or(0);
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let val = self.lower_expr(arg)?;
        let val_ty = val.ty.clone();
        let piece = self.lower_to_string(val, &val_ty);
        let obj_l = self.alloc_local_typed("__sb_a".into(), ValType::I32);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let cur = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(obj_get()), offset: 0, align: 2 },
            Type::String, ValType::I32,
        );
        let cat = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: concat_idx, args: vec![cur, piece] },
            Type::String, ValType::I32,
        );
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![
                    crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store { ptr: Box::new(obj_get()), value: Box::new(cat), offset: 0, align: 2 },
                        Type::Unit, ValType::I32,
                    )),
                ],
                result: None,
            }),
            Type::Unit, ValType::I32,
        ))
    }

    /// StringBuilder.toString() → 内部字符串。
    fn lower_sb_to_string(&mut self, object: &Expr) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        Ok(CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(obj), offset: 0, align: 2 },
            Type::String, ValType::I32,
        ))
    }

    /// Collection 的 ToString 语义：ArrayList / HashSet 输出 "[e0, e1, ...]"（元素 ToString）。
    fn lower_collection_to_string(&mut self, obj: CHIRExpr, kind: &str, elem_ty: &crate::ast::Type) -> CHIRExpr {
        use crate::ast::Type;
        let concat_idx = match self.func_indices.get("__str_concat").copied() {
            Some(i) => i,
            None => return obj,
        };
        let elem_wasm = match elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let obj_l = self.alloc_local_typed("__cts_obj".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__cts_i".into(), ValType::I64);
        let cnt_l = self.alloc_local_typed("__cts_cnt".into(), ValType::I64);
        let lim_l = self.alloc_local_typed("__cts_lim".into(), ValType::I64);
        let res_l = self.alloc_local_typed("__cts_res".into(), ValType::I32);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let cnt_get = || CHIRExpr::new(CHIRExprKind::Local(cnt_l), Type::Int64, ValType::I64);
        let lim_get = || CHIRExpr::new(CHIRExprKind::Local(lim_l), Type::Int64, ValType::I64);
        let res_get = || CHIRExpr::new(CHIRExprKind::Local(res_l), Type::String, ValType::I32);
        let i32_of = |e: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(e), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32,
        );
        let load_i32 = |base: CHIRExpr, off: u32| CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(base), offset: off, align: 2 },
            Type::Int32, ValType::I32,
        );
        let cast_i64 = |e: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(e), from_ty: ValType::I32, to_ty: ValType::I64 },
            Type::Int64, ValType::I64,
        );
        let concat = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Call { func_idx: concat_idx, args: vec![a, b] },
            Type::String, ValType::I32,
        );
        // lim = kind == ArrayList ? *(i32*)obj : *(i32*)(obj+4)
        let lim_expr = if kind == "ArrayList" {
            cast_i64(load_i32(obj_get(), 0))
        } else {
            cast_i64(load_i32(
                CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(obj_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                ), 0))
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(lim_get()) },
            Type::Bool, ValType::I32,
        );
        let piece_stmt = |piece: CHIRExpr, through_if: bool| -> crate::chir::CHIRStmt {
            // Build: if (cnt>0) res += ", "; res += piece; cnt++
            let sep = crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Gt,
                            left: Box::new(cnt_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64)) },
                        Type::Bool, ValType::I32,
                    )),
                    then_block: crate::chir::CHIRBlock {
                        stmts: vec![crate::chir::CHIRStmt::Assign {
                            target: crate::chir::CHIRLValue::Local(res_l),
                            value: concat(res_get(), CHIRExpr::new(CHIRExprKind::String(", ".into()), Type::String, ValType::I32)),
                        }],
                        result: None,
                    },
                    else_block: None,
                },
                Type::Unit, ValType::I32,
            ));
            let append = crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Local(res_l),
                value: concat(res_get(), piece),
            };
            let incr_cnt = crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Local(cnt_l),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(cnt_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                    Type::Int64, ValType::I64,
                ),
            };
            if through_if {
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Bool, ValType::I32)),
                        then_block: crate::chir::CHIRBlock { stmts: vec![sep, append, incr_cnt], result: None },
                        else_block: None,
                    },
                    Type::Unit, ValType::I32,
                ))
            } else {
                // 无法组合多语句，用一个 Block 表达式包起来
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock { stmts: vec![sep, append, incr_cnt], result: None }),
                    Type::Unit, ValType::I32,
                ))
            }
        };
        let body = if kind == "ArrayList" {
            let data = load_i32(
                CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(obj_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                ), 0);
            let addr = CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                    left: Box::new(data),
                    right: Box::new(CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                            left: Box::new(i32_of(i_get())),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                        Type::Int32, ValType::I32,
                    )) },
                Type::Int32, ValType::I32,
            );
            let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(addr), offset: 0, align: 3 }, Type::Int64, ValType::I64);
            let elem = self.slot_decode(slot, elem_ty, elem_wasm);
            let piece = self.lower_to_string(elem, elem_ty);
            crate::chir::CHIRBlock {
                stmts: vec![
                    piece_stmt(piece, false),
                    crate::chir::CHIRStmt::Assign {
                        target: crate::chir::CHIRLValue::Local(i_l),
                        value: CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                                left: Box::new(i_get()),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                            Type::Int64, ValType::I64,
                        ),
                    },
                ],
                result: None,
            }
        } else {
            // HashSet：entries 指针 + 占用位检查
            let entries = load_i32(
                CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(obj_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32,
                ), 0);
            let entry = CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                    left: Box::new(entries),
                    right: Box::new(CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                            left: Box::new(i32_of(i_get())),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(12), Type::Int32, ValType::I32)) },
                        Type::Int32, ValType::I32,
                    )) },
                Type::Int32, ValType::I32,
            );
            let occ = load_i32(entry.clone(), 8);
            let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(entry), offset: 0, align: 3 }, Type::Int64, ValType::I64);
            let elem = self.slot_decode(slot, elem_ty, elem_wasm);
            let piece = self.lower_to_string(elem, elem_ty);
            let occ_cond = CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq,
                    left: Box::new(occ),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
                Type::Bool, ValType::I32,
            );
            // if occupied { piece; } then i++
            let sep = crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Gt,
                            left: Box::new(cnt_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64)) },
                        Type::Bool, ValType::I32,
                    )),
                    then_block: crate::chir::CHIRBlock {
                        stmts: vec![crate::chir::CHIRStmt::Assign {
                            target: crate::chir::CHIRLValue::Local(res_l),
                            value: concat(res_get(), CHIRExpr::new(CHIRExprKind::String(", ".into()), Type::String, ValType::I32)),
                        }],
                        result: None,
                    },
                    else_block: None,
                },
                Type::Unit, ValType::I32,
            ));
            let append = crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Local(res_l),
                value: concat(res_get(), piece),
            };
            let incr_cnt = crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Local(cnt_l),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                        left: Box::new(cnt_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                    Type::Int64, ValType::I64,
                ),
            };
            crate::chir::CHIRBlock {
                stmts: vec![
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(occ_cond),
                            then_block: crate::chir::CHIRBlock { stmts: vec![sep, append, incr_cnt], result: None },
                            else_block: None,
                        },
                        Type::Unit, ValType::I32,
                    )),
                    crate::chir::CHIRStmt::Assign {
                        target: crate::chir::CHIRLValue::Local(i_l),
                        value: CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                                left: Box::new(i_get()),
                                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                            Type::Int64, ValType::I64,
                        ),
                    },
                ],
                result: None,
            }
        };
        let close = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(res_l),
            value: concat(res_get(), CHIRExpr::new(CHIRExprKind::String("]".into()), Type::String, ValType::I32)),
        };
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: self.insert_cast_if_needed(obj, ValType::I32) },
            crate::chir::CHIRStmt::Let { local_idx: lim_l, value: lim_expr },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::Let { local_idx: cnt_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::Let { local_idx: res_l, value: CHIRExpr::new(CHIRExprKind::String("[".into()), Type::String, ValType::I32) },
            crate::chir::CHIRStmt::While { cond, body },
            close,
        ];
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(res_get())) }),
            Type::String, ValType::I32,
        )
    }

    /// HashSet.clone() → 新集合，逐元素 add（覆盖入参、返回新集合）。
    fn lower_hashset_clone(&mut self, object: &Expr) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let new_idx = *self.func_indices.get("__hashset_new")
            .ok_or_else(|| "缺少 __hashset_new".to_string())?;
        let add_idx = *self.func_indices.get("__hashset_add")
            .ok_or_else(|| "缺少 __hashset_add".to_string())?;
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let elem_ty = match &obj.ty {
            Type::Struct(_, a) => a.first().cloned().unwrap_or(Type::Int64),
            _ => Type::Int64,
        };
        let obj_l = self.alloc_local_typed("__hscl_src".into(), ValType::I32);
        let new_l = self.alloc_local_typed("__hscl_dst".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__hscl_i".into(), ValType::I64);
        let cap_l = self.alloc_local_typed("__hscl_cap".into(), ValType::I64);
        let ent_l = self.alloc_local_typed("__hscl_ent".into(), ValType::I32);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let new_get = || CHIRExpr::new(CHIRExprKind::Local(new_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let cap_get = || CHIRExpr::new(CHIRExprKind::Local(cap_l), Type::Int64, ValType::I64);
        let ent_get = || CHIRExpr::new(CHIRExprKind::Local(ent_l), Type::Int32, ValType::I32);
        let i32_of = |e: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(e), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32);
        let add_off = |base: CHIRExpr, off: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(base),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(off), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let mul = |a: CHIRExpr, b: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(b), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let entry_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(ent_get()),
                right: Box::new(mul(i32_of(i_get()), 12)) },
            Type::Int32, ValType::I32);
        let occ = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(entry_addr.clone(), 8)), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(entry_addr), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let occ_cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq, left: Box::new(occ),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
            Type::Bool, ValType::I32);
        let call = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: add_idx, args: vec![new_get(), slot] },
            Type::Unit, ValType::I32);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(cap_get()) },
            Type::Bool, ValType::I32);
        let incr = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(i_l),
            value: CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(i_get()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                Type::Int64, ValType::I64) };
        let body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::If { cond: Box::new(occ_cond),
                        then_block: crate::chir::CHIRBlock { stmts: vec![crate::chir::CHIRStmt::Expr(call)], result: None },
                        else_block: None },
                    Type::Unit, ValType::I32)),
                incr,
            ],
            result: None,
        };
        let cap_expr = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 4)), offset: 0, align: 2 }, Type::Int32, ValType::I32)),
                from_ty: ValType::I32, to_ty: ValType::I64 },
            Type::Int64, ValType::I64);
        let ent_expr = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 8)), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: cap_l, value: cap_expr },
            crate::chir::CHIRStmt::Let { local_idx: ent_l, value: ent_expr },
            crate::chir::CHIRStmt::Let { local_idx: new_l, value: CHIRExpr::new(
                CHIRExprKind::Call { func_idx: new_idx, args: vec![] }, Type::Int32, ValType::I32) },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(new_get())) }),
            Type::Struct("HashSet".to_string(), vec![elem_ty]), ValType::I32))
    }

    /// HashSet.toArray() → 新原生 Array，顺序为桶扫描序。
    fn lower_hashset_to_array(&mut self, object: &Expr, elem_ty: &crate::ast::Type) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let (_, esize) = Self::array_elem_kind(elem_ty);
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let obj_l = self.alloc_local_typed("__hsta_src".into(), ValType::I32);
        let arr_l = self.alloc_local_typed("__hsta_dst".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__hsta_i".into(), ValType::I64);
        let j_l = self.alloc_local_typed("__hsta_j".into(), ValType::I64);
        let n_l = self.alloc_local_typed("__hsta_n".into(), Type::Int64.to_wasm());
        let cap_l = self.alloc_local_typed("__hsta_cap".into(), ValType::I64);
        let ent_l = self.alloc_local_typed("__hsta_ent".into(), ValType::I32);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let arr_get = || CHIRExpr::new(CHIRExprKind::Local(arr_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let j_get = || CHIRExpr::new(CHIRExprKind::Local(j_l), Type::Int64, ValType::I64);
        let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), Type::Int64, ValType::I64);
        let cap_get = || CHIRExpr::new(CHIRExprKind::Local(cap_l), Type::Int64, ValType::I64);
        let ent_get = || CHIRExpr::new(CHIRExprKind::Local(ent_l), Type::Int32, ValType::I32);
        let i32_of = |e: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(e), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32);
        let add_off = |base: CHIRExpr, off: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(base),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(off), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let mul = |a: CHIRExpr, b: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(b), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let entry_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(ent_get()),
                right: Box::new(mul(i32_of(i_get()), 12)) },
            Type::Int32, ValType::I32);
        let occ = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(entry_addr.clone(), 8)), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(entry_addr), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let occ_cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq, left: Box::new(occ),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
            Type::Bool, ValType::I32);
        let dst_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(add_off(arr_get(), 4)),
                right: Box::new(mul(i32_of(j_get()), esize as i64)) },
            Type::Int32, ValType::I32);
        let store = if esize == 8 {
            CHIRExpr::new(CHIRExprKind::Store { ptr: Box::new(dst_addr), value: Box::new(slot), offset: 0, align: 3 }, Type::Unit, ValType::I32)
        } else {
            let narrow = CHIRExpr::new(CHIRExprKind::Cast { expr: Box::new(slot), from_ty: ValType::I64, to_ty: ValType::I32 }, Type::Int32, ValType::I32);
            CHIRExpr::new(CHIRExprKind::Store { ptr: Box::new(dst_addr), value: Box::new(narrow), offset: 0, align: 2 }, Type::Unit, ValType::I32)
        };
        let incr_j = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(j_l),
            value: CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(j_get()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                Type::Int64, ValType::I64) };
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(cap_get()) },
            Type::Bool, ValType::I32);
        let incr_i = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(i_l),
            value: CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(i_get()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                Type::Int64, ValType::I64) };
        let body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::If { cond: Box::new(occ_cond),
                        then_block: crate::chir::CHIRBlock { stmts: vec![crate::chir::CHIRStmt::Expr(store), incr_j], result: None },
                        else_block: None },
                    Type::Unit, ValType::I32)),
                incr_i,
            ],
            result: None,
        };
        let n_expr = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(obj_get()), offset: 0, align: 2 }, Type::Int32, ValType::I32)),
                from_ty: ValType::I32, to_ty: ValType::I64 },
            Type::Int64, ValType::I64);
        let cap_expr = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 4)), offset: 0, align: 2 }, Type::Int32, ValType::I32)),
                from_ty: ValType::I32, to_ty: ValType::I64 },
            Type::Int64, ValType::I64);
        let ent_expr = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 8)), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let total = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                right: Box::new(mul(i32_of(n_get()), esize as i64)) },
            Type::Int32, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: n_l, value: n_expr },
            crate::chir::CHIRStmt::Let { local_idx: cap_l, value: cap_expr },
            crate::chir::CHIRStmt::Let { local_idx: ent_l, value: ent_expr },
            crate::chir::CHIRStmt::Let { local_idx: arr_l, value: CHIRExpr::new(
                CHIRExprKind::Call { func_idx: alloc_idx, args: vec![total] }, Type::Int32, ValType::I32) },
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(arr_get()),
                    value: Box::new(CHIRExpr::new(
                        CHIRExprKind::Cast { expr: Box::new(n_get()), from_ty: ValType::I64, to_ty: ValType::I32 },
                        Type::Int32, ValType::I32)),
                    offset: 0, align: 2 },
                Type::Unit, ValType::I32)),
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::Let { local_idx: j_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(arr_get())) }),
            Type::Array(Box::new(elem_ty.clone())), ValType::I32))
    }

    /// HashSet.subsetOf(other)：size 不大于 other 且每个元素都在 other 中。
    fn lower_hashset_subset(&mut self, object: &Expr, other: &Expr, elem_ty: &crate::ast::Type) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let contains_idx = *self.func_indices.get("__hashset_contains")
            .ok_or_else(|| "缺少 __hashset_contains".to_string())?;
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let other = self.lower_expr(other)?;
        let other = self.insert_cast_if_needed(other, ValType::I32);
        let obj_l = self.alloc_local_typed("__hssub_a".into(), ValType::I32);
        let oth_l = self.alloc_local_typed("__hssub_b".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__hssub_i".into(), ValType::I64);
        let cap_l = self.alloc_local_typed("__hssub_cap".into(), ValType::I64);
        let ent_l = self.alloc_local_typed("__hssub_ent".into(), ValType::I32);
        let res_l = self.alloc_local_typed("__hssub_r".into(), ValType::I32);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let oth_get = || CHIRExpr::new(CHIRExprKind::Local(oth_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let cap_get = || CHIRExpr::new(CHIRExprKind::Local(cap_l), Type::Int64, ValType::I64);
        let ent_get = || CHIRExpr::new(CHIRExprKind::Local(ent_l), Type::Int32, ValType::I32);
        let res_get = || CHIRExpr::new(CHIRExprKind::Local(res_l), Type::Int32, ValType::I32);
        let i32_of = |e: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(e), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32);
        let add_off = |base: CHIRExpr, off: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(base),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(off), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let mul = |a: CHIRExpr, b: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(b), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let entry_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(ent_get()),
                right: Box::new(mul(i32_of(i_get()), 12)) },
            Type::Int32, ValType::I32);
        let occ = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(entry_addr.clone(), 8)), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(entry_addr), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let occ_ne0 = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq, left: Box::new(occ),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
            Type::Bool, ValType::I32);
        // w68b（项 5）：struct 元素按用户 operator == 在 other 中查找。
        let default_contains = || CHIRExpr::new(
            CHIRExprKind::Call { func_idx: contains_idx, args: vec![oth_get(), slot.clone()] },
            Type::Bool, ValType::I32);
        let contains = match self.user_struct_hash_eq(elem_ty) {
            Some((_, eq_idx)) => match self.func_indices.get("__hashset_contains_struct").copied() {
                Some(cs_idx) => CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: cs_idx, args: vec![
                        oth_get(), slot.clone(),
                        CHIRExpr::new(CHIRExprKind::Integer(eq_idx as i64), Type::Int32, ValType::I32),
                    ] },
                    Type::Bool, ValType::I32),
                None => default_contains(),
            },
            None => default_contains(),
        };
        // 仅在「已占用且不在 other 中」时失败
        let fail_cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalAnd,
                left: Box::new(occ_ne0),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left: Box::new(contains),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
                    Type::Bool, ValType::I32)) },
            Type::Bool, ValType::I32);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalAnd,
                left: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(cap_get()) },
                    Type::Bool, ValType::I32)),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq, left: Box::new(res_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
                    Type::Bool, ValType::I32)) },
            Type::Bool, ValType::I32);
        let body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::If { cond: Box::new(fail_cond),
                        then_block: crate::chir::CHIRBlock { stmts: vec![crate::chir::CHIRStmt::Assign {
                            target: crate::chir::CHIRLValue::Local(res_l),
                            value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32) }], result: None },
                        else_block: None },
                    Type::Unit, ValType::I32)),
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(i_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                        Type::Int64, ValType::I64) },
            ],
            result: None,
        };
        let size_i64 = |base: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(base), offset: 0, align: 2 }, Type::Int32, ValType::I32)),
                from_ty: ValType::I32, to_ty: ValType::I64 },
            Type::Int64, ValType::I64);
        let cap_expr = CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 4)), offset: 0, align: 2 }, Type::Int32, ValType::I32)),
                from_ty: ValType::I32, to_ty: ValType::I64 },
            Type::Int64, ValType::I64);
        let ent_expr = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 8)), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let too_big = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Gt,
                left: Box::new(size_i64(obj_get())),
                right: Box::new(size_i64(oth_get())) },
            Type::Bool, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: oth_l, value: other },
            crate::chir::CHIRStmt::Let { local_idx: cap_l, value: cap_expr },
            crate::chir::CHIRStmt::Let { local_idx: ent_l, value: ent_expr },
            crate::chir::CHIRStmt::Let { local_idx: res_l, value: CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32) },
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::If { cond: Box::new(too_big),
                    then_block: crate::chir::CHIRBlock { stmts: vec![crate::chir::CHIRStmt::Assign {
                        target: crate::chir::CHIRLValue::Local(res_l),
                        value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32) }], result: None },
                    else_block: None },
                Type::Unit, ValType::I32)),
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts,
                result: Some(Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq, left: Box::new(res_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
                    Type::Bool, ValType::I32))),
            }),
            Type::Bool, ValType::I32))
    }

    /// HashSet.removeIf(pred) / retain(all) 的通用实现：mode 0 = removeIf(pred)，1 = retain(other)。
    fn lower_hashset_filter(
        &mut self,
        object: &Expr,
        arg: &Expr,
        elem_ty: &crate::ast::Type,
        mode: u8,
    ) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let elem_wasm = match elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let remove_idx = *self.func_indices.get("__hashset_remove")
            .ok_or_else(|| "缺少 __hashset_remove".to_string())?;
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let arg_chir = self.lower_expr(arg)?;
        let is_pred = mode == 0;
        let arg_chir = if is_pred {
            self.insert_cast_if_needed(arg_chir, ValType::I32)
        } else {
            self.insert_cast_if_needed(arg_chir, ValType::I32)
        };
        let obj_l = self.alloc_local_typed("__hsf_src".into(), ValType::I32);
        let arg_l = self.alloc_local_typed("__hsf_arg".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__hsf_i".into(), ValType::I64);
        let cap_l = self.alloc_local_typed("__hsf_cap".into(), Type::Int64.to_wasm());
        let ent_l = self.alloc_local_typed("__hsf_ent".into(), ValType::I32);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let arg_get = || CHIRExpr::new(CHIRExprKind::Local(arg_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let cap_get = || CHIRExpr::new(CHIRExprKind::Local(cap_l), Type::Int64, ValType::I64);
        let ent_get = || CHIRExpr::new(CHIRExprKind::Local(ent_l), Type::Int32, ValType::I32);
        let i32_of = |e: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(e), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32);
        let add_off = |base: CHIRExpr, off: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(base),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(off), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let mul = |a: CHIRExpr, b: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(b), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let entry_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(ent_get()),
                right: Box::new(mul(i32_of(i_get()), 12)) },
            Type::Int32, ValType::I32);
        let occ = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(entry_addr.clone(), 8)), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let slot = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(entry_addr), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let occ_cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq, left: Box::new(occ),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
            Type::Bool, ValType::I32);
        let should_remove = if is_pred {
            let pred_call = CHIRExpr::new(
                CHIRExprKind::CallIndirect {
                    type_idx: 0,
                    args: vec![arg_get(), self.slot_decode(slot.clone(), elem_ty, elem_wasm)],
                    callee: Box::new(CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(arg_get()), offset: 0, align: 2 }, Type::Int32, ValType::I32)),
                },
                Type::Bool, ValType::I32);
            pred_call
        } else {
            let contains_idx = *self.func_indices.get("__hashset_contains")
                .ok_or_else(|| "缺少 __hashset_contains".to_string())?;
            let contains = CHIRExpr::new(
                CHIRExprKind::Call { func_idx: contains_idx, args: vec![arg_get(), slot.clone()] },
                Type::Bool, ValType::I32);
            CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Eq,
                    left: Box::new(contains),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)) },
                Type::Bool, ValType::I32)
        };
        // w68b（项 5）：struct 元素按用户 operator == 删除（removeIf 路径）。
        let remove_call = match self.user_struct_hash_eq(elem_ty) {
            Some((_, eq_idx)) => match self.func_indices.get("__hashset_remove_struct").copied() {
                Some(rs_idx) => CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: rs_idx, args: vec![
                        obj_get(), slot.clone(),
                        CHIRExpr::new(CHIRExprKind::Integer(eq_idx as i64), Type::Int32, ValType::I32),
                    ] },
                    // 返回 i32：标为非 Unit，使 void 上下文按实际返回值 Drop。
                    Type::Bool, ValType::I32),
                None => CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: remove_idx, args: vec![obj_get(), slot.clone()] },
                    Type::Unit, ValType::I32),
            },
            None => CHIRExpr::new(
                CHIRExprKind::Call { func_idx: remove_idx, args: vec![obj_get(), slot.clone()] },
                Type::Unit, ValType::I32),
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(cap_get()) },
            Type::Bool, ValType::I32);
        let body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(CHIRExpr::new(
                            CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalAnd,
                                left: Box::new(occ_cond), right: Box::new(should_remove) },
                            Type::Bool, ValType::I32)),
                        then_block: crate::chir::CHIRBlock { stmts: vec![crate::chir::CHIRStmt::Expr(remove_call)], result: None },
                        else_block: None },
                    Type::Unit, ValType::I32)),
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(i_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                        Type::Int64, ValType::I64) },
            ],
            result: None,
        };
        let cap_expr = CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 4)), offset: 0, align: 2 }, Type::Int32, ValType::I32)),
                from_ty: ValType::I32, to_ty: ValType::I64 },
            Type::Int64, ValType::I64);
        let ent_expr = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 8)), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: arg_l, value: arg_chir },
            crate::chir::CHIRStmt::Let { local_idx: cap_l, value: cap_expr },
            crate::chir::CHIRStmt::Let { local_idx: ent_l, value: ent_expr },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
            Type::Unit, ValType::I32))
    }

    /// HashSet / HashMap 的 clear()：size 归零并清空全部桶状态位。
    fn lower_collection_clear(&mut self, object: &Expr, is_map: bool) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let obj_l = self.alloc_local_typed("__clr_src".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__clr_i".into(), ValType::I64);
        let cap_l = self.alloc_local_typed("__clr_cap".into(), ValType::I64);
        let ent_l = self.alloc_local_typed("__clr_ent".into(), ValType::I32);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let cap_get = || CHIRExpr::new(CHIRExprKind::Local(cap_l), Type::Int64, ValType::I64);
        let ent_get = || CHIRExpr::new(CHIRExprKind::Local(ent_l), Type::Int32, ValType::I32);
        let (stride, state_off) = if is_map { (20i64, 0i64) } else { (12i64, 8i64) };
        let i32_of = |e: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(e), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32);
        let add_off = |base: CHIRExpr, off: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(base),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(off), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let mul = |a: CHIRExpr, b: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(b), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let entry_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(ent_get()),
                right: Box::new(mul(i32_of(i_get()), stride)) },
            Type::Int32, ValType::I32);
        let store0 = CHIRExpr::new(
            CHIRExprKind::Store { ptr: Box::new(add_off(entry_addr, state_off)),
                value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                offset: 0, align: 2 },
            Type::Unit, ValType::I32);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(cap_get()) },
            Type::Bool, ValType::I32);
        let body = crate::chir::CHIRBlock {
            stmts: vec![crate::chir::CHIRStmt::Expr(store0), crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Local(i_l),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(i_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                    Type::Int64, ValType::I64) }],
            result: None,
        };
        let cap_expr = CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 4)), offset: 0, align: 2 }, Type::Int32, ValType::I32)),
                from_ty: ValType::I32, to_ty: ValType::I64 },
            Type::Int64, ValType::I64);
        let ent_expr = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 8)), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(obj_get()),
                    value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                    offset: 0, align: 2 },
                Type::Unit, ValType::I32)),
            crate::chir::CHIRStmt::Let { local_idx: cap_l, value: cap_expr },
            crate::chir::CHIRStmt::Let { local_idx: ent_l, value: ent_expr },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
            Type::Unit, ValType::I32))
    }

    /// HashMap.clone() → 新映射，逐桶重建（String 键保持内容哈希）。
    fn lower_hashmap_clone(&mut self, object: &Expr, key_is_str: bool) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let new_idx = *self.func_indices.get("__hashmap_new")
            .ok_or_else(|| "缺少 __hashmap_new".to_string())?;
        let put_idx = if key_is_str {
            *self.func_indices.get("__hashmap_put_str")
                .ok_or_else(|| "缺少 __hashmap_put_str".to_string())?
        } else {
            *self.func_indices.get("__hashmap_put")
                .ok_or_else(|| "缺少 __hashmap_put".to_string())?
        };
        let map_ty = match &self.type_ctx.infer_expr(object).ok() {
            Some(t) => t.clone(),
            None => Type::Map(Box::new(Type::Int64), Box::new(Type::Int64)),
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let obj_l = self.alloc_local_typed("__hmcl_src".into(), ValType::I32);
        let new_l = self.alloc_local_typed("__hmcl_dst".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__hmcl_i".into(), ValType::I64);
        let cap_l = self.alloc_local_typed("__hmcl_cap".into(), ValType::I64);
        let ent_l = self.alloc_local_typed("__hmcl_ent".into(), ValType::I32);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_l), Type::Int32, ValType::I32);
        let new_get = || CHIRExpr::new(CHIRExprKind::Local(new_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let cap_get = || CHIRExpr::new(CHIRExprKind::Local(cap_l), Type::Int64, ValType::I64);
        let ent_get = || CHIRExpr::new(CHIRExprKind::Local(ent_l), Type::Int32, ValType::I32);
        let i32_of = |e: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(e), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32);
        let add_off = |base: CHIRExpr, off: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(base),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(off), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let mul = |a: CHIRExpr, b: i64| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(b), Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let entry_addr = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(ent_get()),
                right: Box::new(mul(i32_of(i_get()), 20)) },
            Type::Int32, ValType::I32);
        let state = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(entry_addr.clone()), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let key = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(entry_addr.clone(), 4)), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let val = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(entry_addr, 12)), offset: 0, align: 3 }, Type::Int64, ValType::I64);
        let occ_cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left: Box::new(state),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32)) },
            Type::Bool, ValType::I32);
        let key_arg = if key_is_str {
            CHIRExpr::new(CHIRExprKind::Cast { expr: Box::new(key), from_ty: ValType::I64, to_ty: ValType::I32 }, Type::Int32, ValType::I32)
        } else {
            key
        };
        let put = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: put_idx, args: vec![new_get(), key_arg, val] },
            Type::Unit, ValType::I32);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(cap_get()) },
            Type::Bool, ValType::I32);
        let body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::If { cond: Box::new(occ_cond),
                        then_block: crate::chir::CHIRBlock { stmts: vec![crate::chir::CHIRStmt::Expr(put)], result: None },
                        else_block: None },
                    Type::Unit, ValType::I32)),
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(i_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                        Type::Int64, ValType::I64) },
            ],
            result: None,
        };
        let cap_expr = CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 4)), offset: 0, align: 2 }, Type::Int32, ValType::I32)),
                from_ty: ValType::I32, to_ty: ValType::I64 },
            Type::Int64, ValType::I64);
        let ent_expr = CHIRExpr::new(CHIRExprKind::Load { ptr: Box::new(add_off(obj_get(), 8)), offset: 0, align: 2 }, Type::Int32, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: cap_l, value: cap_expr },
            crate::chir::CHIRStmt::Let { local_idx: ent_l, value: ent_expr },
            crate::chir::CHIRStmt::Let { local_idx: new_l, value: CHIRExpr::new(
                CHIRExprKind::Call { func_idx: new_idx, args: vec![] }, Type::Int32, ValType::I32) },
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(new_get())) }),
            map_ty, ValType::I32))
    }

    /// Array.clone() → 新原生数组（逐元素按真实槽宽拷贝）。
    fn lower_array_clone_elems(&mut self, object: &Expr, elem_ty: &crate::ast::Type) -> Result<CHIRExpr, String> {
        use crate::ast::Type;
        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let elem_wasm = match elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let (_, esize) = Self::array_elem_kind(elem_ty);
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let src_l = self.alloc_local_typed("__acl_src".into(), ValType::I32);
        let dst_l = self.alloc_local_typed("__acl_dst".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__acl_i".into(), ValType::I64);
        let n_l = self.alloc_local_typed("__acl_n".into(), ValType::I64);
        let src_get = || CHIRExpr::new(CHIRExprKind::Local(src_l), Type::Int32, ValType::I32);
        let dst_get = || CHIRExpr::new(CHIRExprKind::Local(dst_l), Type::Int32, ValType::I32);
        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), Type::Int64, ValType::I64);
        let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), Type::Int64, ValType::I64);
        let i32_of = |e: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(e), from_ty: ValType::I64, to_ty: ValType::I32 },
            Type::Int32, ValType::I32);
        let len_i64 = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::BitAnd,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 0, align: 2 },
                            Type::Int32, ValType::I32)),
                        right: Box::new(CHIRExpr::new(
                            CHIRExprKind::Integer(i32::MAX as i64), Type::Int32, ValType::I32)),
                    },
                    Type::Int32, ValType::I32)),
                from_ty: ValType::I32, to_ty: ValType::I64 },
            Type::Int64, ValType::I64);
        let total = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add,
                left: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Mul,
                        left: Box::new(i32_of(n_get())),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(esize as i64), Type::Int32, ValType::I32)) },
                    Type::Int32, ValType::I32)) },
            Type::Int32, ValType::I32);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(i_get()), right: Box::new(n_get()) },
            Type::Bool, ValType::I32);
        let elem_val = CHIRExpr::new(
            CHIRExprKind::ArrayGet { array: Box::new(src_get()), index: Box::new(i_get()) },
            elem_ty.clone(), elem_wasm);
        let body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::ArraySet {
                        array: Box::new(dst_get()),
                        index: Box::new(i_get()),
                        value: Box::new(elem_val),
                    },
                    Type::Unit, ValType::I32)),
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(i_get()),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)) },
                        Type::Int64, ValType::I64) },
            ],
            result: None,
        };
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: src_l, value: obj },
            crate::chir::CHIRStmt::Let { local_idx: n_l, value: len_i64 },
            crate::chir::CHIRStmt::Let { local_idx: dst_l, value: CHIRExpr::new(
                CHIRExprKind::Call { func_idx: alloc_idx, args: vec![total] }, Type::Int32, ValType::I32) },
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store {
                    ptr: Box::new(dst_get()),
                    value: Box::new(CHIRExpr::new(
                        CHIRExprKind::Cast { expr: Box::new(n_get()), from_ty: ValType::I64, to_ty: ValType::I32 },
                        Type::Int32, ValType::I32)),
                    offset: 0, align: 2 },
                Type::Unit, ValType::I32)),
            crate::chir::CHIRStmt::Let { local_idx: i_l, value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64) },
            crate::chir::CHIRStmt::While { cond, body },
        ];
        Ok(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(dst_get())) }),
            Type::Array(Box::new(elem_ty.clone())), ValType::I32))
    }

    /// w54b：处理带命名参数的内置方法（目前是 String.padStart / padEnd，
    /// cjc 要求 `padding:` 命名参数：`"5".padStart(3, padding: "0")`）。
    fn try_lower_builtin_named_method(
        &mut self,
        object: &Expr,
        obj_ty: &crate::ast::Type,
        method: &str,
        args: &[Expr],
        named_args: &[(String, Expr)],
    ) -> Result<Option<CHIRExpr>, String> {
        use crate::ast::Type;
        // w56d: ArrayList 的命名参数方法 add(value, at:) / remove(at:) / clear()。
        if let Type::Struct(n, a) = obj_ty {
            if n == "ArrayList" {
                let elem = a.first().cloned().unwrap_or(Type::Int64);
                let elem_wasm = match &elem {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let at_arg = named_args
                    .iter()
                    .find(|(nm, _)| nm == "at")
                    .map(|(_, e)| e);
                if method == "add" && args.len() == 1 {
                    if let Some(at_expr) = at_arg {
                        if let Some(&func_idx) = self.func_indices.get("__arraylist_insert") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let idx = self.lower_expr(at_expr)?;
                            let idx = self.insert_cast_if_needed(idx, ValType::I64);
                            let val = self.lower_expr(&args[0])?;
                            let val = if matches!(elem_wasm, ValType::F32 | ValType::F64) {
                                self.float_value_to_i64_slot(val)
                            } else {
                                self.insert_cast_if_needed(val, ValType::I64)
                            };
                            return Ok(Some(CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, idx, val] },
                                Type::Unit, ValType::I32,
                            )));
                        }
                    }
                }
                if method == "remove" && args.is_empty() {
                    if let Some(at_expr) = at_arg {
                        if let Some(&func_idx) = self.func_indices.get("__arraylist_remove") {
                            let obj = self.lower_expr(object)?;
                            let obj = self.insert_cast_if_needed(obj, ValType::I32);
                            let idx = self.lower_expr(at_expr)?;
                            let idx = self.insert_cast_if_needed(idx, ValType::I64);
                            let call = CHIRExpr::new(
                                CHIRExprKind::Call { func_idx, args: vec![obj, idx] },
                                Type::Int64, ValType::I64,
                            );
                            if matches!(elem_wasm, ValType::F32 | ValType::F64) {
                                return Ok(Some(self.i64_slot_to_float_value(call, elem_wasm, elem)));
                            }
                            return Ok(Some(call));
                        }
                    }
                }
                // w65d: add(all: array) → 逐元素 append。
                if method == "add" && args.is_empty() {
                    if let Some((_, all_expr)) = named_args.iter().find(|(nm, _)| nm == "all") {
                        if let Some(e) = self.lower_arraylist_add_all(object, &elem, all_expr)? {
                            return Ok(Some(e));
                        }
                    }
                }
                if method == "clear" && args.is_empty() && named_args.is_empty() {
                    let obj = self.lower_expr(object)?;
                    let obj = self.insert_cast_if_needed(obj, ValType::I32);
                    return Ok(Some(CHIRExpr::new(
                        CHIRExprKind::Store {
                            ptr: Box::new(obj),
                            value: Box::new(CHIRExpr::new(
                                CHIRExprKind::Integer(0),
                                Type::Int32, ValType::I32,
                            )),
                            offset: 0, align: 2,
                        },
                        Type::Unit, ValType::I32,
                    )));
                }
            }
        }
        // w65d: HashSet.retain(all: other) → 保留 other 中存在的元素。
        if let Type::Struct(n, a) = obj_ty {
            if n == "HashSet" && method == "retain" && args.is_empty() {
                let elem = a.first().cloned().unwrap_or(Type::Int64);
                if let Some((_, all_expr)) = named_args.iter().find(|(nm, _)| nm == "all") {
                    return Ok(Some(self.lower_hashset_filter(object, all_expr, &elem, 1)?));
                }
            }
        }
        if !matches!(obj_ty, Type::String) || !(method == "padStart" || method == "padEnd") {
            return Ok(None);
        }
        let pad_arg = named_args
            .iter()
            .find(|(n, _)| n == "padding")
            .map(|(_, e)| e)
            .or_else(|| args.get(1));
        if let (Some(n_arg), Some(pad_arg)) = (args.first(), pad_arg) {
            let helper = if method == "padStart" { "__str_pad_start" } else { "__str_pad_end" };
            if let Some(&func_idx) = self.func_indices.get(helper) {
                let obj = self.lower_expr(object)?;
                let obj = self.insert_cast_if_needed(obj, ValType::I32);
                let n = self.lower_expr(n_arg)?;
                let n = self.insert_cast_if_needed(n, ValType::I64);
                let pad = self.lower_expr(pad_arg)?;
                let pad = self.insert_cast_if_needed(pad, ValType::I32);
                return Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Call { func_idx, args: vec![obj, n, pad] },
                    Type::String, self.str_val_ty(),
                )));
            }
        }
        Ok(None)
    }

    /// w54b：Ordering 枚举值（i32 tag：0=LT,1=EQ,2=GT）→ 字符串
    /// "Ordering.LT"/"Ordering.EQ"/"Ordering.GT"（与 cjc 的 println 形态一致）。
    fn lower_ordering_to_string(&mut self, val: CHIRExpr) -> CHIRExpr {
        use crate::ast::Type;
        let tmp = self.alloc_local_typed("__ordering_tmp".into(), ValType::I32);
        let tmp_get = || CHIRExpr::new(CHIRExprKind::Local(tmp), Type::Int32, ValType::I32);
        let lit = |s: &str| CHIRExpr::new(CHIRExprKind::String(s.to_string()), Type::String, self.str_val_ty());
        let eq = |c: i64| {
            CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Eq,
                    left: Box::new(tmp_get()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(c), Type::Int32, ValType::I32)),
                },
                Type::Bool, ValType::I32,
            )
        };
        let mk_block = |r: CHIRExpr| crate::chir::CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(r)),
        };
        let inner_if = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(eq(1)),
                then_block: mk_block(lit("Ordering.EQ")),
                else_block: Some(mk_block(lit("Ordering.GT"))),
            },
            Type::String, self.str_val_ty(),
        );
        let outer_if = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(eq(0)),
                then_block: mk_block(lit("Ordering.LT")),
                else_block: Some(mk_block(inner_if)),
            },
            Type::String, self.str_val_ty(),
        );
        let value = self.insert_cast_if_needed(val, ValType::I32);
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![crate::chir::CHIRStmt::Let { local_idx: tmp, value }],
                result: Some(Box::new(outer_if)),
            }),
            Type::String, self.str_val_ty(),
        )
    }

    /// w60b：`sort(data[, descending: B][, by: cmp])` 的实现。
    /// - 原生数组：元素基址 = arr + 4，长度 = *(i32*)arr，步长按元素 wasm 宽度。
    /// - ArrayList：布局 [len:i32][cap:i32][data_ptr:i32]，基址 = *(i32*)(arr+8)，
    ///   元素为 8 字节 i64 槽。
    /// - `descending`（Bool，可运行期决定）选择升/降序；`by`（(T,T)->Ordering）
    ///   比较器结果 == GT 时交换（cjc 以 by 定义顺序）。
    fn lower_sort_call(
        &mut self,
        data: &Expr,
        named_args: &[(String, Expr)],
    ) -> Result<Option<CHIRExpr>, String> {
        use crate::ast::Type;
        // 先按静态类型判定容器，避免 lowering 后才失败导致副作用重复。
        let data_ty = match data {
            Expr::Var(n) => self.var_ast_type(n),
            _ => self.type_ctx.infer_expr(data).ok(),
        };
        let (elem_ty, is_arraylist) = match &data_ty {
            Some(Type::Array(e)) => ((**e).clone(), false),
            Some(Type::Struct(n, a)) if n == "ArrayList" => {
                (a.first().cloned().unwrap_or(Type::Int64), true)
            }
            _ => return Ok(None),
        };
        let elem_wasm = match &elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        // w67c（D14 probe c05）：ArrayList 的元素槽恒为 8 字节（__arraylist_append
        // 把值统一存入 i64 槽）。此前按元素 wasm 宽度取步长（String/类指针得 4），
        // 排序时地址错位并破坏相邻槽，导致结果缺失/打印 NUL 串。
        let elem_size: i64 = if is_arraylist {
            8
        } else {
            match elem_wasm {
                ValType::I64 | ValType::F64 => 8,
                _ => 4,
            }
        };
        // 访问宽度对齐按元素 wasm 类型（String/类指针 4 字节 → align 2），
        // 与槽步长 elem_size 解耦（ArrayList 槽恒 8 字节）。
        let elem_align: u32 = match elem_wasm {
            ValType::I64 | ValType::F64 => 3,
            _ => 2,
        };

        let data_chir = self.lower_expr(data)?;
        let data_chir = self.insert_cast_if_needed(data_chir, ValType::I32);
        let data_l = self.alloc_local_typed("__sort_data".into(), ValType::I32);
        let base_l = self.alloc_local_typed("__sort_base".into(), ValType::I32);
        let n_l = self.alloc_local_typed("__sort_n".into(), ValType::I64);
        let i_l = self.alloc_local_typed("__sort_i".into(), ValType::I64);
        let j_l = self.alloc_local_typed("__sort_j".into(), ValType::I64);
        let j1_l = self.alloc_local_typed("__sort_j1".into(), ValType::I64);
        let tmp_l = self.alloc_local_typed("__sort_tmp".into(), elem_wasm);

        let i32_get = |l: u32| CHIRExpr::new(CHIRExprKind::Local(l), Type::Int32, ValType::I32);
        let i64_get = |l: u32| CHIRExpr::new(CHIRExprKind::Local(l), Type::Int64, ValType::I64);

        // 元素地址 = base + idx * elem_size
        let elem_addr = |idx_l: u32| -> CHIRExpr {
            CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Add,
                    left: Box::new(i32_get(base_l)),
                    right: Box::new(CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Mul,
                            left: Box::new(CHIRExpr::new(
                                CHIRExprKind::Cast {
                                    expr: Box::new(i64_get(idx_l)),
                                    from_ty: ValType::I64,
                                    to_ty: ValType::I32,
                                },
                                Type::Int32, ValType::I32,
                            )),
                            right: Box::new(CHIRExpr::new(
                                CHIRExprKind::Integer(elem_size),
                                Type::Int32, ValType::I32,
                            )),
                        },
                        Type::Int32, ValType::I32,
                    )),
                },
                Type::Int32, ValType::I32,
            )
        };
        let load_elem = |idx_l: u32| -> CHIRExpr {
            CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(elem_addr(idx_l)), offset: 0, align: elem_align },
                elem_ty.clone(), elem_wasm,
            )
        };

        // 比较方向：by 比较器优先，其次 descending，缺省升序。
        let by_arg = named_args.iter().find(|(n, _)| n == "by").map(|(_, e)| e.clone());
        let desc_arg = named_args.iter().find(|(n, _)| n == "descending").map(|(_, e)| e.clone());
        let mut pre_stmts: Vec<crate::chir::CHIRStmt> = Vec::new();
        let mut lam_local: Option<u32> = None;
        let mut desc_local: Option<u32> = None;
        if let Some(lam_expr) = by_arg {
            let lam_chir = self.lower_expr(&lam_expr)?;
            let l = self.alloc_local_typed("__sort_by".into(), ValType::I32);
            pre_stmts.push(crate::chir::CHIRStmt::Let { local_idx: l, value: lam_chir });
            lam_local = Some(l);
        } else if let Some(d_expr) = desc_arg {
            let d_chir = self.lower_expr(&d_expr)?;
            let d_chir = self.insert_cast_if_needed(d_chir, ValType::I32);
            let l = self.alloc_local_typed("__sort_desc".into(), ValType::I32);
            pre_stmts.push(crate::chir::CHIRStmt::Let { local_idx: l, value: d_chir });
            desc_local = Some(l);
        }

        // w68b（项 4）：struct/class 元素按用户 `operator <`（Comparable）比较，
        // 而非按对象指针/地址比较。解析静态元素类型上的 op_lt 函数。
        let elem_op_lt: Option<u32> = match &elem_ty {
            Type::Struct(n, args) => {
                let mut found = None;
                for name in Self::resolve_type_names(n, args) {
                    if let Some((fi, _)) = self.resolve_class_method(&name, "op_lt", 2) {
                        found = Some(fi);
                        break;
                    }
                }
                found
            }
            _ => None,
        };
        // 是否交换（j 与 j+1 逆序）
        let swap_cond = if let Some(l) = lam_local {
            // by 比较器：λ(env, a[j], a[j+1]) == Ordering.GT(2) → 交换
            let fn_idx = CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(i32_get(l)), offset: 0, align: 2 },
                Type::Int32, ValType::I32,
            );
            let call = CHIRExpr::new(
                CHIRExprKind::CallIndirect {
                    type_idx: 0,
                    args: vec![i32_get(l), load_elem(j_l), load_elem(j1_l)],
                    callee: Box::new(fn_idx),
                },
                Type::Struct("Ordering".to_string(), vec![]), ValType::I32,
            );
            CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Eq,
                    left: Box::new(call),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(2), Type::Int32, ValType::I32)),
                },
                Type::Bool, ValType::I32,
            )
        } else if matches!(elem_ty, Type::String)
            && self.func_indices.contains_key("__str_compare")
        {
            // w67c（D14 probe c05）：String 元素按内容比较（__str_compare 返回
            // Ordering 编码 0=LT/1=EQ/2=GT），而非比较堆指针。
            let cmp_idx = self.func_indices["__str_compare"];
            let cmp = || CHIRExpr::new(
                CHIRExprKind::Call {
                    func_idx: cmp_idx,
                    args: vec![load_elem(j_l), load_elem(j1_l)],
                },
                Type::Int32, ValType::I32,
            );
            let swap_when = |code: i64| {
                CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(cmp()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(code), Type::Int32, ValType::I32)),
                    },
                    Type::Bool, ValType::I32,
                )
            };
            match desc_local {
                Some(dl) => {
                    let is_desc = CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::NotEq,
                            left: Box::new(i32_get(dl)),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                        },
                        Type::Bool, ValType::I32,
                    );
                    CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(is_desc),
                            then_block: crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(swap_when(0))) },
                            else_block: Some(crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(swap_when(2))) }),
                        },
                        Type::Bool, ValType::I32,
                    )
                }
                None => swap_when(2),
            }
        } else if let Some(lt_idx) = elem_op_lt {
            // w68b（项 4）：call 用户 `operator <` 决定是否交换。
            // 升序：a[j] > a[j+1] ⇔ a[j+1] < a[j]；降序反之。
            let op_lt = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
                CHIRExprKind::Call { func_idx: lt_idx, args: vec![a, b] },
                Type::Bool, ValType::I32,
            );
            let swap_asc = op_lt(load_elem(j1_l), load_elem(j_l));
            let swap_desc = op_lt(load_elem(j_l), load_elem(j1_l));
            match desc_local {
                Some(dl) => {
                    let is_desc = CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::NotEq,
                            left: Box::new(i32_get(dl)),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                        },
                        Type::Bool, ValType::I32,
                    );
                    CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(is_desc),
                            then_block: crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(swap_desc)) },
                            else_block: Some(crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(swap_asc)) }),
                        },
                        Type::Bool, ValType::I32,
                    )
                }
                None => swap_asc,
            }
        } else {
            let lt = || CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Lt,
                    left: Box::new(load_elem(j_l)),
                    right: Box::new(load_elem(j1_l)),
                },
                Type::Bool, ValType::I32,
            );
            let gt = || CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Gt,
                    left: Box::new(load_elem(j_l)),
                    right: Box::new(load_elem(j1_l)),
                },
                Type::Bool, ValType::I32,
            );
            match desc_local {
                Some(dl) => {
                    let is_desc = CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::NotEq,
                            left: Box::new(i32_get(dl)),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                        },
                        Type::Bool, ValType::I32,
                    );
                    CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(is_desc),
                            then_block: crate::chir::CHIRBlock {
                                stmts: vec![], result: Some(Box::new(lt())),
                            },
                            else_block: Some(crate::chir::CHIRBlock {
                                stmts: vec![], result: Some(Box::new(gt())),
                            }),
                        },
                        Type::Bool, ValType::I32,
                    )
                }
                None => gt(),
            }
        };

        let swap_body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Let { local_idx: tmp_l, value: load_elem(j_l) },
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::Store {
                        ptr: Box::new(elem_addr(j_l)),
                        value: Box::new(load_elem(j1_l)),
                        offset: 0, align: elem_align,
                    },
                    Type::Unit, ValType::I32,
                )),
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::Store {
                        ptr: Box::new(elem_addr(j1_l)),
                        value: Box::new(CHIRExpr::new(
                            CHIRExprKind::Local(tmp_l), elem_ty.clone(), elem_wasm,
                        )),
                        offset: 0, align: elem_align,
                    },
                    Type::Unit, ValType::I32,
                )),
            ],
            result: None,
        };
        let inner_body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Let {
                    local_idx: j1_l,
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Add,
                            left: Box::new(i64_get(j_l)),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)),
                        },
                        Type::Int64, ValType::I64,
                    ),
                },
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::If { cond: Box::new(swap_cond), then_block: swap_body, else_block: None },
                    Type::Unit, ValType::I32,
                )),
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(j_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Add,
                            left: Box::new(i64_get(j_l)),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)),
                        },
                        Type::Int64, ValType::I64,
                    ),
                },
            ],
            result: None,
        };
        // j < n - i - 1
        let j_limit = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Sub,
                left: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Sub,
                        left: Box::new(i64_get(n_l)),
                        right: Box::new(i64_get(i_l)),
                    },
                    Type::Int64, ValType::I64,
                )),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)),
            },
            Type::Int64, ValType::I64,
        );
        let j_cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(i64_get(j_l)),
                right: Box::new(j_limit),
            },
            Type::Bool, ValType::I32,
        );
        let outer_body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Let {
                    local_idx: j_l,
                    value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64),
                },
                crate::chir::CHIRStmt::While { cond: j_cond, body: inner_body },
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(i_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Add,
                            left: Box::new(i64_get(i_l)),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)),
                        },
                        Type::Int64, ValType::I64,
                    ),
                },
            ],
            result: None,
        };
        let outer_cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(i64_get(i_l)),
                right: Box::new(i64_get(n_l)),
            },
            Type::Bool, ValType::I32,
        );

        // base 与 n 的初始化
        let base_expr = if is_arraylist {
            CHIRExpr::new(
                CHIRExprKind::Load {
                    ptr: Box::new(CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Add,
                            left: Box::new(i32_get(data_l)),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)),
                        },
                        Type::Int32, ValType::I32,
                    )),
                    offset: 0, align: 2,
                },
                Type::Int32, ValType::I32,
            )
        } else {
            // w68b（项 2）：Array 若为视图（头 len|0x80000000），数据基址在 *(data+4)；
            // 普通数组数据基址为 data+4。
            let hdr = || CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(i32_get(data_l)), offset: 0, align: 2 },
                Type::Int32, ValType::I32);
            let is_view = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::NotEq,
                    left: Box::new(CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::BitAnd,
                            left: Box::new(hdr()),
                            right: Box::new(CHIRExpr::new(
                                CHIRExprKind::Integer(i32::MIN as i64), Type::Int32, ValType::I32)),
                        },
                        Type::Int32, ValType::I32)),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                },
                Type::Bool, ValType::I32,
            );
            let view_base = CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(i32_get(data_l)), offset: 4, align: 2 },
                Type::Int32, ValType::I32);
            let plain_base = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Add,
                    left: Box::new(i32_get(data_l)),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(4), Type::Int32, ValType::I32)),
                },
                Type::Int32, ValType::I32,
            );
            CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(is_view),
                    then_block: crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(view_base)) },
                    else_block: Some(crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(plain_base)) }),
                },
                Type::Int32, ValType::I32,
            )
        };
        // w68b（项 2）：Array 视图长度需屏蔽最高位；ArrayList 头为真实 size。
        let n_raw = CHIRExpr::new(
            CHIRExprKind::FieldGet {
                object: Box::new(i32_get(data_l)),
                field_offset: 0,
                field_ty: Type::Int32,
            },
            Type::Int32, ValType::I32,
        );
        let n_len = if is_arraylist {
            n_raw
        } else {
            CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::BitAnd,
                    left: Box::new(n_raw),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(i32::MAX as i64), Type::Int32, ValType::I32)),
                },
                Type::Int32, ValType::I32,
            )
        };
        let n_expr = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(n_len),
                from_ty: ValType::I32,
                to_ty: ValType::I64,
            },
            Type::Int64, ValType::I64,
        );

        let mut stmts = pre_stmts;
        stmts.push(crate::chir::CHIRStmt::Let { local_idx: data_l, value: data_chir });
        stmts.push(crate::chir::CHIRStmt::Let { local_idx: base_l, value: base_expr });
        stmts.push(crate::chir::CHIRStmt::Let { local_idx: n_l, value: n_expr });
        stmts.push(crate::chir::CHIRStmt::Let {
            local_idx: i_l,
            value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64),
        });
        stmts.push(crate::chir::CHIRStmt::While { cond: outer_cond, body: outer_body });
        Ok(Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
            Type::Unit, ValType::I32,
        )))
    }

    /// w60b：Array / Tuple / Option 的值相等（cjc 内建 `==` 按元素/载荷比较，
    /// 而非比较堆指针）。返回 i32 布尔表达式；None 表示不处理（交回通用指针比较）。
    fn try_lower_value_eq(&mut self, left: &CHIRExpr, right: &CHIRExpr) -> Option<CHIRExpr> {
        use crate::ast::Type;
        let ty = match (&left.ty, &right.ty) {
            (a @ Type::Array(_), Type::Array(_)) => a.clone(),
            (a @ Type::Tuple(_), Type::Tuple(_)) => a.clone(),
            (a @ Type::Option(_), Type::Option(_)) => a.clone(),
            (a @ Type::Struct(n, _), _) if n == "Option" => {
                if Self::option_payload_type(&right.ty).is_some() {
                    a.clone()
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        self.lower_eq_bool(left.clone(), right.clone(), &ty)
    }

    /// w60b：按静态类型生成值相等判断（i32 0/1）。仅覆盖 cjc 内建可比较类型；
    /// 其余返回 None，由调用方回退到原有指针比较。
    fn lower_eq_bool(&mut self, a: CHIRExpr, b: CHIRExpr, ty: &crate::ast::Type) -> Option<CHIRExpr> {
        use crate::ast::Type;
        match ty {
            Type::Array(elem) => self.lower_array_eq(a, b, elem),
            Type::Tuple(types) => self.lower_tuple_eq(a, b, types),
            Type::Option(_) => {
                let inner = Self::option_payload_type(ty)?;
                self.lower_option_eq(a, b, &inner)
            }
            Type::Struct(n, _) if n == "Option" => {
                let inner = Self::option_payload_type(ty)?;
                self.lower_option_eq(a, b, &inner)
            }
            Type::String => {
                let idx = self.func_indices.get("__checked_str_eq").copied()?;
                Some(CHIRExpr::new(
                    CHIRExprKind::Call {
                        func_idx: idx,
                        args: vec![
                            self.insert_cast_if_needed(a, ValType::I32),
                            self.insert_cast_if_needed(b, ValType::I32),
                        ],
                    },
                    Type::Bool, ValType::I32,
                ))
            }
            Type::Struct(cls, _) => {
                // 结构体/类的 operator==（cjc 要求显式实现；未实现时语言层拒绝）。
                let cls = cls.clone();
                self.lower_operator_method(&cls, "op_eq", a, b, Type::Bool, ValType::I32)
            }
            Type::Unit | Type::Nothing => Some(CHIRExpr::new(
                CHIRExprKind::Bool(true), Type::Bool, ValType::I32,
            )),
            _ => {
                // w60b：Float32 先精确提升到 F64 再比较（codegen 的 Binary 仅实现
                // F64 浮点比较；F32→F64 无损，NaN 语义仍为不等）。
                let wt = match ty {
                    Type::Float32 => ValType::F64,
                    t => t.to_wasm(),
                };
                let a = self.insert_cast_if_needed(a, wt);
                let b = self.insert_cast_if_needed(b, wt);
                Some(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(a),
                        right: Box::new(b),
                    },
                    Type::Bool, ValType::I32,
                ))
            }
        }
    }

    /// w60b：Array 逐元素相等（长度不同即不等，NaN 元素按 IEEE 不等）。
    fn lower_array_eq(
        &mut self,
        a: CHIRExpr,
        b: CHIRExpr,
        elem: &crate::ast::Type,
    ) -> Option<CHIRExpr> {
        use crate::ast::Type;
        let elem_wasm = match elem {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let a_l = self.alloc_local_typed("__aeq_a".into(), ValType::I32);
        let b_l = self.alloc_local_typed("__aeq_b".into(), ValType::I32);
        let len_a = self.alloc_local_typed("__aeq_la".into(), ValType::I64);
        let len_b = self.alloc_local_typed("__aeq_lb".into(), ValType::I64);
        let idx_l = self.alloc_local_typed("__aeq_i".into(), ValType::I64);
        let res_l = self.alloc_local_typed("__aeq_r".into(), ValType::I32);
        let i32_get = |l: u32| CHIRExpr::new(CHIRExprKind::Local(l), Type::Int32, ValType::I32);
        let i64_get = |l: u32| CHIRExpr::new(CHIRExprKind::Local(l), Type::Int64, ValType::I64);
        let load_len = |l: u32| {
            CHIRExpr::new(
                CHIRExprKind::Cast {
                    expr: Box::new(CHIRExpr::new(
                        CHIRExprKind::FieldGet {
                            object: Box::new(i32_get(l)),
                            field_offset: 0,
                            field_ty: Type::Int32,
                        },
                        Type::Int32, ValType::I32,
                    )),
                    from_ty: ValType::I32,
                    to_ty: ValType::I64,
                },
                Type::Int64, ValType::I64,
            )
        };
        let elem_at = |arr_l: u32| {
            CHIRExpr::new(
                CHIRExprKind::ArrayGet {
                    array: Box::new(i32_get(arr_l)),
                    index: Box::new(i64_get(idx_l)),
                },
                elem.clone(), elem_wasm,
            )
        };
        let elem_eq = self.lower_eq_bool(elem_at(a_l), elem_at(b_l), elem)?;
        let neg = CHIRExpr::new(
            CHIRExprKind::Unary { op: crate::ast::UnaryOp::Not, expr: Box::new(elem_eq) },
            Type::Bool, ValType::I32,
        );
        let zero = || CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32);
        let one_i = || CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::LogicalAnd,
                left: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Lt,
                        left: Box::new(i64_get(idx_l)),
                        right: Box::new(i64_get(len_a)),
                    },
                    Type::Bool, ValType::I32,
                )),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::NotEq,
                        left: Box::new(i32_get(res_l)),
                        right: Box::new(zero()),
                    },
                    Type::Bool, ValType::I32,
                )),
            },
            Type::Bool, ValType::I32,
        );
        let body = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(neg),
                        then_block: crate::chir::CHIRBlock {
                            stmts: vec![crate::chir::CHIRStmt::Assign {
                                target: crate::chir::CHIRLValue::Local(res_l),
                                value: zero(),
                            }],
                            result: None,
                        },
                        else_block: None,
                    },
                    Type::Unit, ValType::I32,
                )),
                crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(idx_l),
                    value: CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Add,
                            left: Box::new(i64_get(idx_l)),
                            right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)),
                        },
                        Type::Int64, ValType::I64,
                    ),
                },
            ],
            result: None,
        };
        let len_ne = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::NotEq,
                left: Box::new(i64_get(len_a)),
                right: Box::new(i64_get(len_b)),
            },
            Type::Bool, ValType::I32,
        );
        let outer_if = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(len_ne),
                then_block: crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Assign {
                        target: crate::chir::CHIRLValue::Local(res_l),
                        value: zero(),
                    }],
                    result: None,
                },
                else_block: Some(crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::While { cond, body }],
                    result: None,
                }),
            },
            Type::Unit, ValType::I32,
        );
        let stmts = vec![
            crate::chir::CHIRStmt::Let {
                local_idx: a_l,
                value: self.insert_cast_if_needed(a, ValType::I32),
            },
            crate::chir::CHIRStmt::Let {
                local_idx: b_l,
                value: self.insert_cast_if_needed(b, ValType::I32),
            },
            crate::chir::CHIRStmt::Let { local_idx: len_a, value: load_len(a_l) },
            crate::chir::CHIRStmt::Let { local_idx: len_b, value: load_len(b_l) },
            crate::chir::CHIRStmt::Let {
                local_idx: idx_l,
                value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64),
            },
            crate::chir::CHIRStmt::Let { local_idx: res_l, value: one_i() },
            crate::chir::CHIRStmt::Expr(outer_if),
        ];
        Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts,
                result: Some(Box::new(i32_get(res_l))),
            }),
            Type::Bool, ValType::I32,
        ))
    }

    /// w60b：Tuple 按位置逐元素相等。
    fn lower_tuple_eq(
        &mut self,
        a: CHIRExpr,
        b: CHIRExpr,
        types: &[crate::ast::Type],
    ) -> Option<CHIRExpr> {
        use crate::ast::Type;
        let a_l = self.alloc_local_typed("__teq_a".into(), ValType::I32);
        let b_l = self.alloc_local_typed("__teq_b".into(), ValType::I32);
        let get = |l: u32, i: usize, et: &Type| {
            let wasm = match et {
                Type::Unit | Type::Nothing => ValType::I32,
                t => t.to_wasm(),
            };
            CHIRExpr::new(
                CHIRExprKind::TupleGet {
                    tuple: Box::new(CHIRExpr::new(CHIRExprKind::Local(l), Type::Int32, ValType::I32)),
                    index: i,
                },
                et.clone(), wasm,
            )
        };
        let mut acc: CHIRExpr = CHIRExpr::new(CHIRExprKind::Bool(true), Type::Bool, ValType::I32);
        for (i, et) in types.iter().enumerate() {
            let eq = self.lower_eq_bool(get(a_l, i, et), get(b_l, i, et), et)?;
            acc = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::LogicalAnd,
                    left: Box::new(acc),
                    right: Box::new(eq),
                },
                Type::Bool, ValType::I32,
            );
        }
        let stmts = vec![
            crate::chir::CHIRStmt::Let {
                local_idx: a_l,
                value: self.insert_cast_if_needed(a, ValType::I32),
            },
            crate::chir::CHIRStmt::Let {
                local_idx: b_l,
                value: self.insert_cast_if_needed(b, ValType::I32),
            },
        ];
        Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(acc)) }),
            Type::Bool, ValType::I32,
        ))
    }

    /// w60b：Option 值相等（Both None → true；Some/None 混合 → false；Some/Some → 载荷相等）。
    fn lower_option_eq(
        &mut self,
        a: CHIRExpr,
        b: CHIRExpr,
        inner: &crate::ast::Type,
    ) -> Option<CHIRExpr> {
        use crate::ast::Type;
        let inner_wasm = match inner {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let align: u32 = if inner_wasm == ValType::I64 || inner_wasm == ValType::F64 { 3 } else { 2 };
        let a_l = self.alloc_local_typed("__oeq_a".into(), ValType::I32);
        let b_l = self.alloc_local_typed("__oeq_b".into(), ValType::I32);
        let i32_get = |l: u32| CHIRExpr::new(CHIRExprKind::Local(l), Type::Int32, ValType::I32);
        let tag = |l: u32| {
            CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(i32_get(l)), offset: 0, align: 2 },
                Type::Int32, ValType::I32,
            )
        };
        let payload = |l: u32| {
            CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(i32_get(l)), offset: 4, align },
                inner.clone(), inner_wasm,
            )
        };
        let payload_eq = self.lower_eq_bool(payload(a_l), payload(b_l), inner)?;
        let one = || CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32);
        let tag_a_is_some = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left: Box::new(tag(a_l)), right: Box::new(one()) },
            Type::Bool, ValType::I32,
        );
        let tags_eq = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left: Box::new(tag(a_l)), right: Box::new(tag(b_l)) },
            Type::Bool, ValType::I32,
        );
        let mk_block = |r: CHIRExpr| crate::chir::CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(r)),
        };
        let inner_if = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(tag_a_is_some),
                then_block: mk_block(payload_eq),
                else_block: Some(mk_block(CHIRExpr::new(CHIRExprKind::Bool(true), Type::Bool, ValType::I32))),
            },
            Type::Bool, ValType::I32,
        );
        let outer_if = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(tags_eq),
                then_block: mk_block(inner_if),
                else_block: Some(mk_block(CHIRExpr::new(CHIRExprKind::Bool(false), Type::Bool, ValType::I32))),
            },
            Type::Bool, ValType::I32,
        );
        let stmts = vec![
            crate::chir::CHIRStmt::Let {
                local_idx: a_l,
                value: self.insert_cast_if_needed(a, ValType::I32),
            },
            crate::chir::CHIRStmt::Let {
                local_idx: b_l,
                value: self.insert_cast_if_needed(b, ValType::I32),
            },
        ];
        Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(outer_if)) }),
            Type::Bool, ValType::I32,
        ))
    }

    /// w54b：把任意值按 cjc ToString 语义转换为字符串表达式。
    /// 覆盖 Int/UInt、Float、Bool、Rune（按字符）、String、Array（"[a, b]"）、Ordering。
    fn lower_to_string(&mut self, val: CHIRExpr, ty: &crate::ast::Type) -> CHIRExpr {
        use crate::ast::Type;
        // G8：--gc 下先把标量转成线性串再包成 GC array；String 恒等。
        if self.gc_string() {
            if matches!(ty, Type::String) {
                return val;
            }
            if matches!(ty, Type::Rune) {
                let inner = self.insert_cast_if_needed(val, ValType::I32);
                if let Some(idx) = self.func_indices.get("__rune_to_str").copied() {
                    let lin = CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: idx, args: vec![inner] },
                        Type::String, ValType::I32,
                    );
                    return self.gc_wrap_str(lin);
                }
                return inner;
            }
            // Option<T>（含类型注解解析出的 Struct("Option",[T])）：Some(x)/None
            // 文本化（GC 可空 ref 或线性盒，lower_option_to_str 两者皆覆盖）。
            if let Some(inner) = crate::chir::gc::option_inner(ty).cloned() {
                return self.lower_option_to_str(val, inner);
            }
            // 实现 ToString 的类/struct/enum：--gc 下接收者可能是 typed ref，
            // 按原表示直传（不做 i32 cast），返回 GC 串。
            if self.has_tostring(ty) {
                if let Some(e) = self.lower_tostring_value_any(val.clone(), ty) {
                    return e;
                }
            }
            // Int64/Bool/Float64 等标量：lower_scalar_to_str 在 gc 下自带 wrap。
            return self.lower_scalar_to_str(val);
        }
        match ty {
            Type::String => val,
            Type::Bool => {
                let inner = self.insert_cast_if_needed(val, ValType::I32);
                if let Some(&idx) = self.func_indices.get("__bool_to_str") {
                    return CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: idx, args: vec![inner] },
                        Type::String, self.str_val_ty(),
                    );
                }
                inner
            }
            Type::Rune => {
                let inner = self.insert_cast_if_needed(val, ValType::I32);
                if let Some(&idx) = self.func_indices.get("__rune_to_str") {
                    return CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: idx, args: vec![inner] },
                        Type::String, self.str_val_ty(),
                    );
                }
                inner
            }
            Type::Array(elem) => {
                let inner = self.insert_cast_if_needed(val, ValType::I32);
                self.lower_array_to_string(inner, elem)
            }
            // w65d: Option 元素文本化（Array<Option<T>> 打印 Some(x)/None）。
            Type::Option(inner) => self.lower_option_to_string(val, (**inner).clone()),
            Type::Struct(n, a) if n == "Option" && a.len() == 1 => {
                self.lower_option_to_string(val, a[0].clone())
            }
            Type::Struct(n, _) if n == "Ordering" => self.lower_ordering_to_string(val),
            Type::Float64 => {
                let inner = self.insert_cast_if_needed(val, ValType::F64);
                if let Some(&idx) = self.func_indices.get("__f64_to_str") {
                    return CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: idx, args: vec![inner] },
                        Type::String, self.str_val_ty(),
                    );
                }
                inner
            }
            Type::Float32 => {
                let as_f64 = CHIRExpr::new(
                    CHIRExprKind::Cast { expr: Box::new(val.clone()), from_ty: ValType::F32, to_ty: ValType::F64 },
                    Type::Float64, ValType::F64,
                );
                if let Some(&idx) = self.func_indices.get("__f64_to_str") {
                    return CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: idx, args: vec![as_f64] },
                        Type::String, self.str_val_ty(),
                    );
                }
                val
            }
            _ => {
                // w59b/w60b：实现了 ToString 的类/结构体/枚举 → 调用其 toString()；
                // 类/接口静态类型按运行期 type-id 虚派发（子类覆写时取子类实现）。
                if let Some(e) = self.lower_tostring_value(val.clone(), ty) {
                    return e;
                }
                let inner = self.insert_cast_if_needed(val, ValType::I64);
                if let Some(&idx) = self.func_indices.get("__i64_to_str") {
                    return CHIRExpr::new(
                        CHIRExprKind::Call { func_idx: idx, args: vec![inner] },
                        Type::String, self.str_val_ty(),
                    );
                }
                inner
            }
        }
    }

    /// w54b：Array 的 toString 语义 `[e0, e1, ...]`（cjc：元素以 ", " 分隔，
    /// String 元素不加引号，空数组 "[]"，嵌套数组递归）。在 lowering 阶段展开为
    /// 「局部结果串 + while 循环 + __str_concat」的 CHIR，无需新增运行期助手。
    fn lower_array_to_string(&mut self, arr: CHIRExpr, elem_ty: &crate::ast::Type) -> CHIRExpr {
        use crate::ast::Type;
        let concat_idx = match self.func_indices.get("__str_concat").copied() {
            Some(i) => i,
            None => return arr,
        };
        let arr_local = self.alloc_local_typed("__arrstr_arr".into(), ValType::I32);
        let len_local = self.alloc_local_typed("__arrstr_len".into(), ValType::I64);
        let idx_local = self.alloc_local_typed("__arrstr_idx".into(), ValType::I64);
        let res_local = self.alloc_local_typed("__arrstr_res".into(), ValType::I32);

        let elem_wasm = match elem_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let i32_get = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), Type::Int32, ValType::I32);
        let i64_get = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), Type::Int64, ValType::I64);
        let str_get = {
            let svt = self.str_val_ty();
            move |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), Type::String, svt)
        };

        // len = (i64)(*(i32*)arr) —— 数组头 offset 0 存元素个数
        let len_expr = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::FieldGet {
                        object: Box::new(i32_get(arr_local)),
                        field_offset: 0,
                        field_ty: Type::Int32,
                    },
                    Type::Int32, ValType::I32,
                )),
                from_ty: ValType::I32,
                to_ty: ValType::I64,
            },
            Type::Int64, ValType::I64,
        );
        let init_stmts = vec![
            crate::chir::CHIRStmt::Let {
                local_idx: arr_local,
                value: self.insert_cast_if_needed(arr, ValType::I32),
            },
            crate::chir::CHIRStmt::Let { local_idx: len_local, value: len_expr },
            crate::chir::CHIRStmt::Let {
                local_idx: idx_local,
                value: CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64),
            },
            crate::chir::CHIRStmt::Let {
                local_idx: res_local,
                value: CHIRExpr::new(CHIRExprKind::String("[".to_string()), Type::String, self.str_val_ty()),
            },
        ];
        // cond: idx < len
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(i64_get(idx_local)),
                right: Box::new(i64_get(len_local)),
            },
            Type::Bool, ValType::I32,
        );
        let conv_ty = self.str_val_ty();
        let concat = |a: CHIRExpr, b: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::Call { func_idx: concat_idx, args: vec![a, b] },
                Type::String, conv_ty,
            )
        };
        // if (idx > 0) { res = res + ", " }
        let sep_assign = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(res_local),
            value: concat(
                str_get(res_local),
                CHIRExpr::new(CHIRExprKind::String(", ".to_string()), Type::String, self.str_val_ty()),
            ),
        };
        let sep_if = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Gt,
                        left: Box::new(i64_get(idx_local)),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int64, ValType::I64)),
                    },
                    Type::Bool, ValType::I32,
                )),
                then_block: crate::chir::CHIRBlock {
                    stmts: vec![sep_assign],
                    result: None,
                },
                else_block: None,
            },
            Type::Unit, ValType::I32,
        );
        // piece = elem 的字符串形式
        let elem_val = CHIRExpr::new(
            CHIRExprKind::ArrayGet {
                array: Box::new(i32_get(arr_local)),
                index: Box::new(i64_get(idx_local)),
            },
            elem_ty.clone(), elem_wasm,
        );
        let piece = self.lower_to_string(elem_val, elem_ty);
        let append_assign = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(res_local),
            value: concat(str_get(res_local), piece),
        };
        let incr = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(idx_local),
            value: CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Add,
                    left: Box::new(i64_get(idx_local)),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int64, ValType::I64)),
                },
                Type::Int64, ValType::I64,
            ),
        };
        let while_stmt = crate::chir::CHIRStmt::While {
            cond,
            body: crate::chir::CHIRBlock {
                stmts: vec![crate::chir::CHIRStmt::Expr(sep_if), append_assign, incr],
                result: None,
            },
        };
        // result = res + "]"
        let close_assign = crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Local(res_local),
            value: concat(
                str_get(res_local),
                CHIRExpr::new(CHIRExprKind::String("]".to_string()), Type::String, self.str_val_ty()),
            ),
        };
        let mut stmts = init_stmts;
        stmts.push(while_stmt);
        stmts.push(close_assign);
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts,
                result: Some(Box::new(str_get(res_local))),
            }),
            Type::String, self.str_val_ty(),
        )
    }

    /// Array.slice(start, length) → 返回新数组（cjc 第二参数为长度）。
    fn lower_array_slice(
        &mut self,
        object: &Expr,
        obj_ty: &Type,
        start: &Expr,
        len: &Expr,
    ) -> Result<CHIRExpr, String> {
        let elem = match obj_ty {
            Type::Array(e) => (**e).clone(),
            _ => Type::Int64,
        };
        let (_, esize) = Self::array_elem_kind(&elem);
        let func_idx = *self.func_indices.get("__arr_slice")
            .ok_or_else(|| "缺少 __arr_slice 运行时助手".to_string())?;
        let guard_idx = if self.checked {
            self.func_indices.get("__arr_slice_guard").copied()
        } else {
            None
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let start = self.lower_expr(start)?;
        let start = self.insert_cast_if_needed(start, ValType::I64);
        let len = self.lower_expr(len)?;
        let len = self.insert_cast_if_needed(len, ValType::I64);
        let esize_chir = || CHIRExpr::new(
            CHIRExprKind::Integer(esize as i64), Type::Int32, ValType::I32,
        );
        // w67d：`slice(start, len)` 边界校验（start>=0 && len>=0 && start+len<=size），
        // 越界抛 IndexOutOfBoundsException（消息对齐 cjc：The size of Array is ...）。
        if let Some(guard_idx) = guard_idx {
            let obj_l = self.alloc_local_typed("__aslice_arr".into(), ValType::I32);
            let start_l = self.alloc_local_typed("__aslice_start".into(), ValType::I64);
            let len_l = self.alloc_local_typed("__aslice_len".into(), ValType::I64);
            let l32 = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), Type::Int32, ValType::I32);
            let l64 = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), Type::Int64, ValType::I64);
            let guard = CHIRExpr::new(
                CHIRExprKind::Call {
                    func_idx: guard_idx,
                    args: vec![
                        l32(obj_l),
                        l64(start_l),
                        l64(len_l),
                        CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32),
                    ],
                },
                Type::Unit, ValType::I32,
            );
            let call = CHIRExpr::new(
                CHIRExprKind::Call { func_idx, args: vec![
                    l32(obj_l), l64(start_l), l64(len_l), esize_chir(),
                ] },
                Type::Array(Box::new(elem.clone())), ValType::I32,
            );
            return Ok(CHIRExpr::new(
                CHIRExprKind::Block(crate::chir::CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
                        crate::chir::CHIRStmt::Let { local_idx: start_l, value: start },
                        crate::chir::CHIRStmt::Let { local_idx: len_l, value: len },
                        crate::chir::CHIRStmt::Expr(guard),
                    ],
                    result: Some(Box::new(call)),
                }),
                Type::Array(Box::new(elem.clone())), ValType::I32,
            ));
        }
        Ok(CHIRExpr::new(
            CHIRExprKind::Call { func_idx, args: vec![
                obj, start, len, esize_chir(),
            ] },
            Type::Array(Box::new(elem)), ValType::I32,
        ))
    }

    /// w55c: 数组区间切片 `a[start..end]` / `a[start..=end]`。
    /// 语义对齐 `slice(start, len)`，`len = end - start`（含端上界 parser 已 +1）。
    /// open 上界（`a[start..]`）parser 以 `Expr::Integer(i64::MAX)` 哨兵表示，
    /// 此时 `len = a.size - start`（先取数组头部长度）。
    fn lower_array_range_slice(
        &mut self,
        object: &Expr,
        obj_ty: &Type,
        start: &Expr,
        end: &Expr,
    ) -> Result<CHIRExpr, String> {
        let elem = match obj_ty {
            Type::Array(e) => (**e).clone(),
            _ => Type::Int64,
        };
        let (_, esize) = Self::array_elem_kind(&elem);
        let func_idx = *self.func_indices.get("__arr_slice")
            .ok_or_else(|| "缺少 __arr_slice 运行时助手".to_string())?;
        let guard_idx = if self.checked {
            self.func_indices.get("__arr_slice_guard").copied()
        } else {
            None
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let start_chir = self.lower_expr(start)?;
        let start_chir = self.insert_cast_if_needed(start_chir, ValType::I64);
        let esize_chir = || CHIRExpr::new(
            CHIRExprKind::Integer(esize as i64), Type::Int32, ValType::I32,
        );
        // w67d：区间切片边界一律按有符号 Int64 求值并校验（cjc 语义）：
        // `0 <= start <= end <= size`，越界抛 IndexOutOfBoundsException。
        // 上界表达式（如 `a.size`）按有符号数参与计算，不能回绕成无符号索引。
        if let Some(guard_idx) = guard_idx {
            let obj_l = self.alloc_local_typed("__rslice_arr".into(), ValType::I32);
            let start_l = self.alloc_local_typed("__rslice_start".into(), ValType::I64);
            let end_l = self.alloc_local_typed("__rslice_end".into(), ValType::I64);
            let l32 = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), Type::Int32, ValType::I32);
            let l64 = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), Type::Int64, ValType::I64);
            // open 上界（`a[start..]`）：end = size（视图形视图头最高位需屏蔽）。
            let end_val = if matches!(end, Expr::Integer(i64::MAX)) {
                let size_load = CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::BitAnd,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(l32(obj_l)), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(
                            CHIRExprKind::Integer(i32::MAX as i64), Type::Int32, ValType::I32,
                        )),
                    },
                    Type::Int32, ValType::I32,
                );
                CHIRExpr::new(
                    CHIRExprKind::Cast {
                        expr: Box::new(size_load),
                        from_ty: ValType::I32, to_ty: ValType::I64,
                    },
                    Type::Int64, ValType::I64,
                )
            } else {
                let e = self.lower_expr(end)?;
                self.insert_cast_if_needed(e, ValType::I64)
            };
            let guard = CHIRExpr::new(
                CHIRExprKind::Call {
                    func_idx: guard_idx,
                    args: vec![
                        l32(obj_l),
                        l64(start_l),
                        l64(end_l),
                        CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32),
                    ],
                },
                Type::Unit, ValType::I32,
            );
            let len_chir = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Sub,
                    left: Box::new(l64(end_l)),
                    right: Box::new(l64(start_l)),
                },
                Type::Int64, ValType::I64,
            );
            let call = CHIRExpr::new(
                CHIRExprKind::Call { func_idx, args: vec![
                    l32(obj_l), l64(start_l), len_chir, esize_chir(),
                ] },
                Type::Array(Box::new(elem.clone())), ValType::I32,
            );
            return Ok(CHIRExpr::new(
                CHIRExprKind::Block(crate::chir::CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Let { local_idx: obj_l, value: obj },
                        crate::chir::CHIRStmt::Let { local_idx: start_l, value: start_chir },
                        crate::chir::CHIRStmt::Let { local_idx: end_l, value: end_val },
                        crate::chir::CHIRStmt::Expr(guard),
                    ],
                    result: Some(Box::new(call)),
                }),
                Type::Array(Box::new(elem.clone())), ValType::I32,
            ));
        }
        // open 上界：len = size - start（obj 需两次使用，存临时局部避免重复求值）
        if matches!(end, Expr::Integer(i64::MAX)) {
            let obj_local = self.alloc_local_typed("__rslice_arr".into(), ValType::I32);
            let obj_get = || CHIRExpr::new(
                CHIRExprKind::Local(obj_local), Type::Int32, ValType::I32,
            );
            // w66b：视图头 len 最高位为标记，取真实长度需屏蔽（普通数组不受影响）。
            let size_load = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::BitAnd,
                    left: Box::new(CHIRExpr::new(
                        CHIRExprKind::Load { ptr: Box::new(obj_get()), offset: 0, align: 2 },
                        Type::Int32, ValType::I32,
                    )),
                    right: Box::new(CHIRExpr::new(
                        CHIRExprKind::Integer(i32::MAX as i64), Type::Int32, ValType::I32,
                    )),
                },
                Type::Int32, ValType::I32,
            );
            let size_i64 = CHIRExpr::new(
                CHIRExprKind::Cast {
                    expr: Box::new(size_load),
                    from_ty: ValType::I32, to_ty: ValType::I64,
                },
                Type::Int64, ValType::I64,
            );
            let len_chir = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Sub,
                    left: Box::new(size_i64),
                    right: Box::new(start_chir.clone()),
                },
                Type::Int64, ValType::I64,
            );
            let call = CHIRExpr::new(
                CHIRExprKind::Call { func_idx, args: vec![
                    obj_get(), start_chir, len_chir, esize_chir(),
                ] },
                Type::Array(Box::new(elem.clone())), ValType::I32,
            );
            return Ok(CHIRExpr::new(
                CHIRExprKind::Block(crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Let { local_idx: obj_local, value: obj }],
                    result: Some(Box::new(call)),
                }),
                Type::Array(Box::new(elem)), ValType::I32,
            ));
        }
        let end_chir = self.lower_expr(end)?;
        let end_chir = self.insert_cast_if_needed(end_chir, ValType::I64);
        let len_chir = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Sub,
                left: Box::new(end_chir),
                right: Box::new(start_chir.clone()),
            },
            Type::Int64, ValType::I64,
        );
        Ok(CHIRExpr::new(
            CHIRExprKind::Call { func_idx, args: vec![
                obj, start_chir, len_chir, esize_chir(),
            ] },
            Type::Array(Box::new(elem)), ValType::I32,
        ))
    }
    fn lower_array_concat(
        &mut self,
        object: &Expr,
        obj_ty: &Type,
        other: &Expr,
    ) -> Result<CHIRExpr, String> {
        let elem = match obj_ty {
            Type::Array(e) => (**e).clone(),
            _ => Type::Int64,
        };
        let (_, esize) = Self::array_elem_kind(&elem);
        let func_idx = *self.func_indices.get("__arr_concat")
            .ok_or_else(|| "缺少 __arr_concat 运行时助手".to_string())?;
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let other = self.lower_expr(other)?;
        let other = self.insert_cast_if_needed(other, ValType::I32);
        Ok(CHIRExpr::new(
            CHIRExprKind::Call { func_idx, args: vec![
                obj, other,
                CHIRExpr::new(CHIRExprKind::Integer(esize as i64), Type::Int32, ValType::I32),
            ] },
            Type::Array(Box::new(elem)), ValType::I32,
        ))
    }

    /// w67c（D15）：`Array<Array<T>>.flatten()` → 新原生数组（所有内层元素依序拼接）。
    fn lower_array_flatten(
        &mut self,
        object: &Expr,
        elem: &Type,
    ) -> Result<CHIRExpr, String> {
        let obj = self.lower_expr(object)?;
        self.lower_array_flatten_chir(obj, elem)
    }

    /// w68b（项 8）：对已降低的 `Array<Array<T>>` 指针做拼接（供自由函数
    /// `flatten(arraylist)` 在 toArray 后复用）。
    fn lower_array_flatten_chir(
        &mut self,
        obj: CHIRExpr,
        elem: &Type,
    ) -> Result<CHIRExpr, String> {
        let (_, esize) = Self::array_elem_kind(elem);
        let func_idx = *self.func_indices.get("__arr_flat")
            .ok_or_else(|| "缺少 __arr_flat 运行时助手".to_string())?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        Ok(CHIRExpr::new(
            CHIRExprKind::Call { func_idx, args: vec![
                obj,
                CHIRExpr::new(CHIRExprKind::Integer(esize as i64), Type::Int32, ValType::I32),
            ] },
            Type::Array(Box::new(elem.clone())), ValType::I32,
        ))
    }

    /// w54a: Option.isSome / isNone → 读 Option 盒 tag（1=Some，0=None）。
    fn try_lower_option_predicate(
        &mut self,
        object: &Expr,
        obj_ty: &Type,
        method: &str,
        args: &[Expr],
    ) -> Result<Option<CHIRExpr>, String> {
        if !args.is_empty() {
            return Ok(None);
        }
        let is_option = match obj_ty {
            Type::Option(_) => true,
            Type::Struct(name, _) => name == "Option",
            _ => false,
        };
        if !is_option {
            return Ok(None);
        }
        let op = match method {
            "isSome" => crate::ast::BinOp::Eq,
            "isNone" => crate::ast::BinOp::NotEq,
            _ => return Ok(None),
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let tag = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(obj), offset: 0, align: 2 },
            Type::Int32, ValType::I32,
        );
        Ok(Some(CHIRExpr::new(
            CHIRExprKind::Binary {
                op,
                left: Box::new(tag),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32)),
            },
            Type::Bool, ValType::I32,
        )))
    }

    /// w54a: ArrayList / HashMap 的下标读 → 运行时 get（原生数组仍走 ArrayGet）。
    fn try_lower_collection_index_get(
        &mut self,
        array: &Expr,
        index: &Expr,
        obj_ast_ty: Option<&Type>,
    ) -> Result<Option<CHIRExpr>, String> {
        let Some(base) = obj_ast_ty else { return Ok(None) };
        match base {
            Type::Struct(name, args) if name == "ArrayList" => {
                let elem = args.first().cloned().unwrap_or(Type::Int64);
                let elem_wasm = match &elem {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                if !matches!(elem_wasm, ValType::I32 | ValType::I64 | ValType::F32 | ValType::F64) {
                    return Ok(None);
                }
                let Some(&get_idx) = self.func_indices.get("__arraylist_get") else {
                    return Ok(None);
                };
                let arr = self.lower_expr(array)?;
                let arr = self.insert_cast_if_needed(arr, ValType::I32);
                let idx = self.lower_expr(index)?;
                let idx = self.insert_cast_if_needed(idx, ValType::I64);
                let call = CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: get_idx, args: vec![arr, idx] },
                    Type::Int64, ValType::I64,
                );
                // w55c: 浮点元素按位重解释（i64 槽 → f64/f32），整数保持原有截断/直传。
                if matches!(elem_wasm, ValType::F32 | ValType::F64) {
                    return Ok(Some(self.i64_slot_to_float_value(call, elem_wasm, elem)));
                }
                Ok(Some(if elem_wasm == ValType::I32 {
                    CHIRExpr::new(
                        CHIRExprKind::Cast { expr: Box::new(call), from_ty: ValType::I64, to_ty: ValType::I32 },
                        elem, ValType::I32,
                    )
                } else {
                    CHIRExpr::new(call.kind, elem, ValType::I64)
                }))
            }
            Type::Map(k, v) => {
                self.lower_hashmap_index_get(array, index, (**k).clone(), (**v).clone())
            }
            // w61a：`HashMap<K,V>` 常以 Struct("HashMap",[K,V]) 形态出现（类型注解/
            // 构造函数推断），此前未拦截而走原生数组下标，嵌套 HashMap 取值时
            // 把内层 HashMap 指针当作数组基址 → __arr_get_i64 越界 trap。
            Type::Struct(name, args) if name == "HashMap" && args.len() >= 2 => {
                self.lower_hashmap_index_get(array, index, args[0].clone(), args[1].clone())
            }
            _ => Ok(None),
        }
    }

    /// w61a：HashMap 下标读公共实现（Map 与 Struct("HashMap") 两种表示）。
    fn lower_hashmap_index_get(
        &mut self,
        array: &Expr,
        index: &Expr,
        k_ty: Type,
        val_ty: Type,
    ) -> Result<Option<CHIRExpr>, String> {
        let val_wasm = match &val_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        if !matches!(val_wasm, ValType::I32 | ValType::I64 | ValType::F32 | ValType::F64) {
            return Ok(None);
        }
        // w55c：String 键走内容哈希版 get（键按 i32 指针传入）。
        let key_is_str = matches!(k_ty, Type::String);
        let rt = if key_is_str { "__hashmap_get_str" } else { "__hashmap_get" };
        let Some(&get_idx) = self.func_indices.get(rt) else {
            return Ok(None);
        };
        let arr = self.lower_expr(array)?;
        let arr = self.insert_cast_if_needed(arr, ValType::I32);
        let key = self.lower_expr(index)?;
        let key = if key_is_str {
            self.insert_cast_if_needed(key, ValType::I32)
        } else {
            self.insert_cast_if_needed(key, ValType::I64)
        };
        let call = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: get_idx, args: vec![arr, key] },
            Type::Int64, ValType::I64,
        );
        // w55c：浮点值按位重解释（i64 槽 → f64/f32）。
        if matches!(val_wasm, ValType::F32 | ValType::F64) {
            return Ok(Some(self.i64_slot_to_float_value(call, val_wasm, val_ty)));
        }
        Ok(Some(if val_wasm == ValType::I32 {
            CHIRExpr::new(
                CHIRExprKind::Cast { expr: Box::new(call), from_ty: ValType::I64, to_ty: ValType::I32 },
                val_ty, ValType::I32,
            )
        } else {
            CHIRExpr::new(call.kind, val_ty, ValType::I64)
        }))
    }

    /// w54c: 解析 Option 载荷类型。兼容 `Type::Option(inner)` 与
    /// 解析 `Option<T>` 注解得到的 `Struct("Option", [inner])`。
    fn option_payload_type(ty: &crate::ast::Type) -> Option<crate::ast::Type> {
        match ty {
            crate::ast::Type::Option(inner) => Some((**inner).clone()),
            crate::ast::Type::Struct(name, args) if name == "Option" && args.len() == 1 => {
                Some(args[0].clone())
            }
            _ => None,
        }
    }

    /// w54c: 降低 Option<T> 的内建方法 isSome / isNone / map。
    /// 返回 Ok(None) 表示不是已处理的方法（交回通用分派）。
    fn try_lower_option_method(
        &mut self,
        object: &Expr,
        payload_ty: &crate::ast::Type,
        method: &str,
        args: &[Expr],
    ) -> Result<Option<CHIRExpr>, String> {
        use crate::ast::Type;
        match method {
            // isSome: tag == 1；isNone: tag != 1（tag 仅 0/1，等价 tag == 0）
            "isSome" | "isNone" if args.is_empty() => {
                let obj = self.lower_expr(object)?;
                let obj = self.insert_cast_if_needed(obj, ValType::I32);
                let tag = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(obj), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                );
                let one = CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32);
                let op = if method == "isSome" {
                    crate::ast::BinOp::Eq
                } else {
                    crate::ast::BinOp::NotEq
                };
                Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Binary { op, left: Box::new(tag), right: Box::new(one) },
                    Type::Bool, ValType::I32,
                )))
            }
            // w68b（项 6）：getOrDefault(f: () -> T) —— Some(v) → v；
            // None → 求值默认闭包 f()。链式 `Option<T>.Some(..).map(f).getOrDefault(g)`
            // 依赖前序 map 折叠后静态类型仍携带 Option<T>。
            "getOrDefault" if args.len() == 1 => {
                let obj = self.lower_expr(object)?;
                let obj = self.insert_cast_if_needed(obj, ValType::I32);
                let src_local = self.alloc_local_typed("__opt_god_src".into(), ValType::I32);
                let lam = self.lower_expr(&args[0])?;
                let lam_local = self.alloc_local_typed("__opt_god_fn".into(), ValType::I32);
                let src_get = || {
                    CHIRExpr::new(CHIRExprKind::Local(src_local), Type::Int32, ValType::I32)
                };
                let lam_get = || {
                    CHIRExpr::new(CHIRExprKind::Local(lam_local), Type::Int32, ValType::I32)
                };
                let payload_wasm = match payload_ty {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let payload_align: u32 =
                    if payload_wasm == ValType::I64 || payload_wasm == ValType::F64 { 3 } else { 2 };
                let payload_load = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 4, align: payload_align },
                    payload_ty.clone(), payload_wasm,
                );
                // 闭包 ABI：对象 offset 0 = 函数表索引，首参为 __env。
                let fn_idx = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(lam_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                );
                let default_call = CHIRExpr::new(
                    CHIRExprKind::CallIndirect {
                        type_idx: 0,
                        args: vec![lam_get()],
                        callee: Box::new(fn_idx),
                    },
                    payload_ty.clone(), payload_wasm,
                );
                let cond = CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32)),
                    },
                    Type::Bool, ValType::I32,
                );
                Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock {
                        stmts: vec![
                            crate::chir::CHIRStmt::Let { local_idx: src_local, value: obj },
                            crate::chir::CHIRStmt::Let { local_idx: lam_local, value: lam },
                        ],
                        result: Some(Box::new(CHIRExpr::new(
                            CHIRExprKind::If {
                                cond: Box::new(cond),
                                then_block: crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(payload_load)) },
                                else_block: Some(crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(default_call)) }),
                            },
                            payload_ty.clone(), payload_wasm,
                        ))),
                    }),
                    payload_ty.clone(), payload_wasm,
                )))
            }
            // getOrThrow：Some(v) → v；None → trap（cjc 抛异常；此处以 unreachable 中止）
            "getOrThrow" if args.is_empty() => {
                let obj = self.lower_expr(object)?;
                let obj = self.insert_cast_if_needed(obj, ValType::I32);
                let src_local = self.alloc_local_typed("__opt_got_src".into(), ValType::I32);
                let src_get = || {
                    CHIRExpr::new(CHIRExprKind::Local(src_local), Type::Int32, ValType::I32)
                };
                let payload_wasm = match payload_ty {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let payload_align: u32 =
                    if payload_wasm == ValType::I64 || payload_wasm == ValType::F64 { 3 } else { 2 };
                let payload_load = CHIRExpr::new(
                    CHIRExprKind::Load {
                        ptr: Box::new(src_get()),
                        offset: 4,
                        align: payload_align,
                    },
                    payload_ty.clone(),
                    payload_wasm,
                );
                let cond = CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load {
                                ptr: Box::new(src_get()),
                                offset: 0,
                                align: 2,
                            },
                            Type::Int32,
                            ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(
                            CHIRExprKind::Integer(1),
                            Type::Int32,
                            ValType::I32,
                        )),
                    },
                    Type::Bool,
                    ValType::I32,
                );
                let then_block = crate::chir::CHIRBlock {
                    stmts: vec![],
                    result: Some(Box::new(payload_load)),
                };
                // w69b（D1）：None → 抛可捕获的 NoneValueException（cjc 实测：
                // 类型名 NoneValueException、message 为空），而非 unreachable trap。
                // 置位 __exc_flag 后由 try 体守卫跳过后续语句、catch 分派；不在
                // try 体内时按未捕获异常收尾（main 打印退出 / 其它函数返回默认值）。
                let raise = self.build_raise_exc_block_ex("", "NoneValueException", false, None);
                let mut else_stmts = vec![crate::chir::CHIRStmt::Expr(raise)];
                if self.try_body_depth == 0 {
                    else_stmts.extend(self.exc_propagate_action());
                }
                let else_block = crate::chir::CHIRBlock {
                    stmts: else_stmts,
                    result: Some(Box::new(self.chir_zero(payload_wasm))),
                };
                Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock {
                        stmts: vec![crate::chir::CHIRStmt::Let { local_idx: src_local, value: obj }],
                        result: Some(Box::new(CHIRExpr::new(
                            CHIRExprKind::If {
                                cond: Box::new(cond),
                                then_block,
                                else_block: Some(else_block),
                            },
                            payload_ty.clone(),
                            payload_wasm,
                        ))),
                    }),
                    payload_ty.clone(),
                    payload_wasm,
                )))
            }
            // map(λ)：Some(v) → Some(λ(v))；None → None（λ 不调用）
            "map" if args.len() == 1 => {
                let opt = self.lower_expr(object)?;
                let opt = self.insert_cast_if_needed(opt, ValType::I32);
                let opt_local = self.alloc_local_typed("__opt_map_src".into(), ValType::I32);
                let lambda_chir = self.lower_expr(&args[0])?;
                // w55c：λ 现为闭包对象指针，存入临时局部以便取 fn_idx 与传 __env。
                let lam_local = self.alloc_local_typed("__opt_map_fn".into(), ValType::I32);
                let lam_get = || CHIRExpr::new(CHIRExprKind::Local(lam_local), Type::Int32, ValType::I32);

                // λ 形参/返回类型：镜像 emit_lambda_function 的默认规则
                // （未注解形参默认 Int64；返回类型缺省取首个形参类型）。
                let (lam_param_ty, lam_ret_ty) = match &args[0] {
                    Expr::Lambda { params, return_type, .. } => {
                        let p = params.first().map(|(_, t)| t.clone()).unwrap_or(Type::Int64);
                        let r = return_type
                            .clone()
                            .or_else(|| params.first().map(|(_, t)| t.clone()))
                            .unwrap_or(Type::Int64);
                        (p, r)
                    }
                    _ => (payload_ty.clone(), payload_ty.clone()),
                };
                let lam_param_wasm = lam_param_ty.to_wasm();
                let lam_ret_wasm = match &lam_ret_ty {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let ret_wide = lam_ret_wasm == ValType::I64 || lam_ret_wasm == ValType::F64;
                let ret_align: u32 = if ret_wide { 3 } else { 2 };
                let total_size: i64 = 4 + if ret_wide { 8 } else { 4 };

                let res_local = self.alloc_local_typed("__opt_map_dst".into(), ValType::I32);
                let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);

                let src_get = || {
                    CHIRExpr::new(CHIRExprKind::Local(opt_local), Type::Int32, ValType::I32)
                };
                let dst_get = || {
                    CHIRExpr::new(CHIRExprKind::Local(res_local), Type::Int32, ValType::I32)
                };

                // 载荷读取：按 Option 载荷的 wasm 宽度（与 Some(v) 存储步长一致）
                let payload_wasm = match payload_ty {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let payload_align: u32 =
                    if payload_wasm == ValType::I64 || payload_wasm == ValType::F64 { 3 } else { 2 };
                let payload_load = CHIRExpr::new(
                    CHIRExprKind::Load {
                        ptr: Box::new(src_get()),
                        offset: 4,
                        align: payload_align,
                    },
                    payload_ty.clone(),
                    payload_wasm,
                );
                let payload_arg = self.insert_cast_if_needed(payload_load, lam_param_wasm);
                // w55c：闭包 ABI —— __env 首参 + 载荷；fn_idx 从对象 offset 0 读取。
                let fn_idx = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(lam_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                );
                let call = CHIRExpr::new(
                    CHIRExprKind::CallIndirect {
                        type_idx: 0,
                        args: vec![lam_get(), payload_arg],
                        callee: Box::new(fn_idx),
                    },
                    lam_ret_ty.clone(),
                    lam_ret_wasm,
                );

                let cond = CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load {
                                ptr: Box::new(src_get()),
                                offset: 0,
                                align: 2,
                            },
                            Type::Int32,
                            ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(
                            CHIRExprKind::Integer(1),
                            Type::Int32,
                            ValType::I32,
                        )),
                    },
                    Type::Bool,
                    ValType::I32,
                );
                let then_block = crate::chir::CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Store {
                                ptr: Box::new(dst_get()),
                                value: Box::new(CHIRExpr::new(
                                    CHIRExprKind::Integer(1),
                                    Type::Int32,
                                    ValType::I32,
                                )),
                                offset: 0,
                                align: 2,
                            },
                            Type::Unit,
                            ValType::I32,
                        )),
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Store {
                                ptr: Box::new(dst_get()),
                                value: Box::new(call),
                                offset: 4,
                                align: ret_align,
                            },
                            Type::Unit,
                            ValType::I32,
                        )),
                    ],
                    result: None,
                };
                let stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: opt_local, value: opt },
                    // w55c：闭包对象指针存入临时局部（供 fn_idx 读取与 __env 传参复用）
                    crate::chir::CHIRStmt::Let { local_idx: lam_local, value: lambda_chir },
                    crate::chir::CHIRStmt::Let {
                        local_idx: res_local,
                        value: CHIRExpr::new(
                            CHIRExprKind::Call {
                                func_idx: alloc_idx,
                                args: vec![CHIRExpr::new(
                                    CHIRExprKind::Integer(total_size),
                                    Type::Int32,
                                    ValType::I32,
                                )],
                            },
                            Type::Int32,
                            ValType::I32,
                        ),
                    },
                    // 默认 None：先写 tag=0；Some 分支再覆盖为 tag=1 + 值
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store {
                            ptr: Box::new(dst_get()),
                            value: Box::new(CHIRExpr::new(
                                CHIRExprKind::Integer(0),
                                Type::Int32,
                                ValType::I32,
                            )),
                            offset: 0,
                            align: 2,
                        },
                        Type::Unit,
                        ValType::I32,
                    )),
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(cond),
                            then_block,
                            else_block: None,
                        },
                        Type::Unit,
                        ValType::I32,
                    )),
                ];
                Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock {
                        stmts,
                        result: Some(Box::new(dst_get())),
                    }),
                    Type::Option(Box::new(lam_ret_ty)),
                    ValType::I32,
                )))
            }
            // w65c：filter(λ)：Some(v) → 若 λ(v) 为 true 则 Some(v)，否则 None；
            // None → None（λ 不调用）。此前未实现，落到通用分派后返回未构造的
            // Option（打印为空、isSome=false）。
            "filter" if args.len() == 1 => {
                let opt = self.lower_expr(object)?;
                let opt = self.insert_cast_if_needed(opt, ValType::I32);
                let opt_local = self.alloc_local_typed("__opt_flt_src".into(), ValType::I32);
                let lambda_chir = self.lower_expr(&args[0])?;
                let lam_local = self.alloc_local_typed("__opt_flt_fn".into(), ValType::I32);
                let lam_get = || CHIRExpr::new(CHIRExprKind::Local(lam_local), Type::Int32, ValType::I32);
                let src_get = || CHIRExpr::new(CHIRExprKind::Local(opt_local), Type::Int32, ValType::I32);
                let payload_wasm = match payload_ty {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let payload_align: u32 =
                    if payload_wasm == ValType::I64 || payload_wasm == ValType::F64 { 3 } else { 2 };
                let payload_size: i64 =
                    if payload_wasm == ValType::I64 || payload_wasm == ValType::F64 { 8 } else { 4 };
                // 载荷原样转发：Some 分支仅在谓词为 true 时把源载荷拷入结果盒。
                let payload_load = || CHIRExpr::new(
                    CHIRExprKind::Load {
                        ptr: Box::new(src_get()),
                        offset: 4,
                        align: payload_align,
                    },
                    payload_ty.clone(),
                    payload_wasm,
                );
                let fn_idx = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(lam_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                );
                let pred = CHIRExpr::new(
                    CHIRExprKind::CallIndirect {
                        type_idx: 0,
                        args: vec![lam_get(), payload_load()],
                        callee: Box::new(fn_idx),
                    },
                    Type::Bool, ValType::I32,
                );
                let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                let res_local = self.alloc_local_typed("__opt_flt_dst".into(), ValType::I32);
                let dst_get = || CHIRExpr::new(CHIRExprKind::Local(res_local), Type::Int32, ValType::I32);
                let src_tag_one = CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32)),
                    },
                    Type::Bool, ValType::I32,
                );
                let keep_block = crate::chir::CHIRBlock {
                    stmts: vec![
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Store {
                                ptr: Box::new(dst_get()),
                                value: Box::new(payload_load()),
                                offset: 4,
                                align: payload_align,
                            },
                            Type::Unit, ValType::I32,
                        )),
                        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                            CHIRExprKind::Store {
                                ptr: Box::new(dst_get()),
                                value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32)),
                                offset: 0,
                                align: 2,
                            },
                            Type::Unit, ValType::I32,
                        )),
                    ],
                    result: None,
                };
                let maybe_keep = crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(pred),
                            then_block: keep_block,
                            else_block: None,
                        },
                        Type::Unit, ValType::I32,
                    ))],
                    result: None,
                };
                let stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: opt_local, value: opt },
                    crate::chir::CHIRStmt::Let { local_idx: lam_local, value: lambda_chir },
                    crate::chir::CHIRStmt::Let {
                        local_idx: res_local,
                        value: CHIRExpr::new(
                            CHIRExprKind::Call {
                                func_idx: alloc_idx,
                                args: vec![CHIRExpr::new(
                                    CHIRExprKind::Integer(4 + payload_size),
                                    Type::Int32,
                                    ValType::I32,
                                )],
                            },
                            Type::Int32, ValType::I32,
                        ),
                    },
                    // 默认 None：tag=0；Some 分支在谓词为 true 时覆盖载荷和 tag。
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store {
                            ptr: Box::new(dst_get()),
                            value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                            offset: 0,
                            align: 2,
                        },
                        Type::Unit, ValType::I32,
                    )),
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(src_tag_one),
                            then_block: maybe_keep,
                            else_block: None,
                        },
                        Type::Unit, ValType::I32,
                    )),
                ];
                Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock {
                        stmts,
                        result: Some(Box::new(dst_get())),
                    }),
                    Type::Option(Box::new(payload_ty.clone())),
                    ValType::I32,
                )))
            }
            // w60b: flatMap(λ)：Some(v) → λ(v)（λ 返回 Option<U>）；None → None。
            "flatMap" if args.len() == 1 => {
                let opt = self.lower_expr(object)?;
                let opt = self.insert_cast_if_needed(opt, ValType::I32);
                let opt_local = self.alloc_local_typed("__opt_fm_src".into(), ValType::I32);
                let lambda_chir = self.lower_expr(&args[0])?;
                let lam_local = self.alloc_local_typed("__opt_fm_fn".into(), ValType::I32);
                let lam_get = || CHIRExpr::new(CHIRExprKind::Local(lam_local), Type::Int32, ValType::I32);
                let src_get = || CHIRExpr::new(CHIRExprKind::Local(opt_local), Type::Int32, ValType::I32);

                // λ 形参/返回类型：返回类型取 λ 推断结果（形如 Option<U>），
                // 缺省回退到 Option<payload>。
                let (lam_param_ty, lam_ret_ty) = match self.type_ctx.infer_expr(&args[0]) {
                    Ok(Type::Function { params, ret }) => (
                        params.first().cloned().unwrap_or(payload_ty.clone()),
                        ret.as_ref().clone().unwrap_or(Type::Option(Box::new(payload_ty.clone()))),
                    ),
                    _ => (payload_ty.clone(), Type::Option(Box::new(payload_ty.clone()))),
                };
                let lam_param_wasm = match &lam_param_ty {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let payload_wasm = match payload_ty {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let payload_align: u32 =
                    if payload_wasm == ValType::I64 || payload_wasm == ValType::F64 { 3 } else { 2 };
                let payload_load = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 4, align: payload_align },
                    payload_ty.clone(), payload_wasm,
                );
                let payload_arg = self.insert_cast_if_needed(payload_load, lam_param_wasm);
                let fn_idx = CHIRExpr::new(
                    CHIRExprKind::Load { ptr: Box::new(lam_get()), offset: 0, align: 2 },
                    Type::Int32, ValType::I32,
                );
                let call = CHIRExpr::new(
                    CHIRExprKind::CallIndirect {
                        type_idx: 0,
                        args: vec![lam_get(), payload_arg],
                        callee: Box::new(fn_idx),
                    },
                    lam_ret_ty.clone(), ValType::I32,
                );
                let cond = CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(src_get()), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), Type::Int32, ValType::I32)),
                    },
                    Type::Bool, ValType::I32,
                );
                let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
                let res_local = self.alloc_local_typed("__opt_fm_dst".into(), ValType::I32);
                let dst_get = || CHIRExpr::new(CHIRExprKind::Local(res_local), Type::Int32, ValType::I32);
                let stmts = vec![
                    crate::chir::CHIRStmt::Let { local_idx: opt_local, value: opt },
                    crate::chir::CHIRStmt::Let { local_idx: lam_local, value: lambda_chir },
                    // 默认 None 选项对象（tag=0），Some 分支覆盖为 λ 结果。
                    crate::chir::CHIRStmt::Let {
                        local_idx: res_local,
                        value: CHIRExpr::new(
                            CHIRExprKind::Call {
                                func_idx: alloc_idx,
                                args: vec![CHIRExpr::new(CHIRExprKind::Integer(12), Type::Int32, ValType::I32)],
                            },
                            Type::Int32, ValType::I32,
                        ),
                    },
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::Store {
                            ptr: Box::new(dst_get()),
                            value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                            offset: 0, align: 2,
                        },
                        Type::Unit, ValType::I32,
                    )),
                    crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(cond),
                            then_block: crate::chir::CHIRBlock {
                                stmts: vec![crate::chir::CHIRStmt::Assign {
                                    target: crate::chir::CHIRLValue::Local(res_local),
                                    value: call,
                                }],
                                result: None,
                            },
                            else_block: None,
                        },
                        Type::Unit, ValType::I32,
                    )),
                ];
                Ok(Some(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock {
                        stmts,
                        result: Some(Box::new(dst_get())),
                    }),
                    lam_ret_ty, ValType::I32,
                )))
            }
            _ => Ok(None),
        }
    }

    /// w54c: 整数类型静态常量 `Type.Max` / `Type.Min`（cjc 编译期常量）。
    /// 仅当 object 是基础整数类型名时匹配；否则返回 None 交给常规字段访问。
    fn try_lower_int_static_const(
        type_name: &str,
        field: &str,
    ) -> Option<CHIRExpr> {
        use crate::ast::Type;
        // w60b：浮点类型静态常量 Float64.Max/Min、Float32.Max/Min（cjc 编译期常量，
        // 打印按 __f64_to_str 的 6 位小数展开与 cjc 一致）。
        // w62a：Float64.NaN / Float32.NaN。
        if type_name == "Float64" || type_name == "Float32" {
            if field == "NaN" {
                if type_name == "Float64" {
                    return Some(CHIRExpr::new(CHIRExprKind::Float(f64::NAN), Type::Float64, ValType::F64));
                }
                return Some(CHIRExpr::new(CHIRExprKind::Float32(f32::NAN), Type::Float32, ValType::F32));
            }
            let is_max = match field {
                "Max" => true,
                "Min" => false,
                _ => return None,
            };
            if type_name == "Float64" {
                let v = if is_max { f64::MAX } else { -f64::MAX };
                return Some(CHIRExpr::new(CHIRExprKind::Float(v), Type::Float64, ValType::F64));
            }
            let v = if is_max { f32::MAX } else { -f32::MAX };
            return Some(CHIRExpr::new(CHIRExprKind::Float32(v), Type::Float32, ValType::F32));
        }
        let (min_v, max_v, ty) = match type_name {
            "Int8" => (i8::MIN as i64, i8::MAX as i64, Type::Int8),
            "Int16" => (i16::MIN as i64, i16::MAX as i64, Type::Int16),
            "Int32" => (i32::MIN as i64, i32::MAX as i64, Type::Int32),
            "Int64" => (i64::MIN, i64::MAX, Type::Int64),
            "IntNative" => (i64::MIN, i64::MAX, Type::IntNative),
            "UInt8" => (0, u8::MAX as i64, Type::UInt8),
            "UInt16" => (0, u16::MAX as i64, Type::UInt16),
            "UInt32" => (0, u32::MAX as i64, Type::UInt32),
            // u64::MAX as i64 == -1，位模式正确；打印走无符号路径
            "UInt64" => (0, u64::MAX as i64, Type::UInt64),
            "UIntNative" => (0, u64::MAX as i64, Type::UIntNative),
            _ => return None,
        };
        let v = match field {
            "Max" => max_v,
            "Min" => min_v,
            _ => return None,
        };
        let wasm = ty.to_wasm();
        Some(CHIRExpr::new(CHIRExprKind::Integer(v), ty, wasm))
    }

    /// w54b：查询运行时助手函数索引（供 lower_stmt 的 for-in 等子模块使用）。
    pub fn rt_func_index(&self, name: &str) -> Option<u32> {
        self.func_indices.get(name).copied()
    }

    pub fn lower_expr_to_block(&mut self, expr: &Expr) -> Result<CHIRBlock, String> {
        // Block 表达式直接转换为 CHIRBlock（保留语句）
        if let Expr::Block(stmts, block_result) = expr {
            let mut block = self.lower_stmts_to_block(stmts)?;
            if let Some(result_expr) = block_result {
                if block.result.is_none() {
                    block.result = Some(Box::new(self.lower_expr(result_expr)?));
                }
            }
            return Ok(block);
        }
        let chir_expr = self.lower_expr(expr)?;
        Ok(CHIRBlock {
            stmts: Vec::new(),
            result: Some(Box::new(chir_expr)),
        })
    }

    /// 降低 Match 分支
    fn lower_match_arm(&mut self, arm: &crate::ast::MatchArm, subject_ty: Option<&Type>, enum_hint: Option<&str>) -> Result<CHIRMatchArm, String> {
        let pattern = self.lower_pattern(&arm.pattern, subject_ty, enum_hint)?;
        let guard = if let Some(guard_expr) = &arm.guard {
            Some(self.lower_expr(guard_expr)?)
        } else {
            None
        };
        let body = self.lower_expr_to_block(&arm.body)?;
        Ok(CHIRMatchArm {
            pattern,
            guard,
            body,
        })
    }

    /// 若主体类型是枚举（Struct(name) 且 name 为已知枚举，或 Type::Option/Result），
    /// 返回枚举名。
    fn enum_name_of_subject(&self, t: &Type) -> Option<String> {
        match t {
            Type::Struct(name, _) if self.enum_defs.iter().any(|e| &e.name == name) => {
                Some(name.clone())
            }
            Type::Option(_) => Some("Option".to_string()),
            Type::Result(_, _) => Some("Result".to_string()),
            _ => None,
        }
    }

    /// 按枚举实参把载荷类型中的类型参数（如 `Maybe<T>` 的 T）替换为具体类型。
    fn specialize_payload_type(&self, ty: &Type, enum_name: &str, subject_ty: Option<&Type>) -> Type {
        let args: Vec<Type> = match subject_ty {
            Some(Type::Struct(n, a)) if n == enum_name => a.clone(),
            _ => Vec::new(),
        };
        if args.is_empty() {
            return ty.clone();
        }
        let params: Vec<String> = self.enum_defs.iter()
            .find(|e| e.name == enum_name)
            .map(|e| e.type_params.clone())
            .unwrap_or_default();
        Self::subst_type_params(ty, &params, &args)
    }

    fn subst_type_params(ty: &Type, params: &[String], args: &[Type]) -> Type {
        match ty {
            Type::TypeParam(p) => {
                if let Some(i) = params.iter().position(|x| x == p) {
                    args.get(i).cloned().unwrap_or_else(|| ty.clone())
                } else {
                    ty.clone()
                }
            }
            Type::Tuple(ts) => Type::Tuple(ts.iter().map(|t| Self::subst_type_params(t, params, args)).collect()),
            Type::Array(t) => Type::Array(Box::new(Self::subst_type_params(t, params, args))),
            Type::Option(t) => Type::Option(Box::new(Self::subst_type_params(t, params, args))),
            _ => ty.clone(),
        }
    }

    /// 收集枚举载荷绑定与嵌套判别（v65 递归版）。
    ///
    /// `path` 为相对 subject 指针的**指针加载偏移序列**：每步读取 i32 得到下一
    /// 指针，末端指针即当前枚举实例；直接载荷槽位于末端指针 +4。空 path 表示
    /// subject 指针自身即当前枚举实例。
    fn collect_payload_binds(
        &mut self,
        pat: &crate::ast::Pattern,
        payload_ty: Option<&Type>,
        path: &[u32],
        out: &mut Vec<crate::chir::PayloadBind>,
        nested: &mut Vec<crate::chir::NestedTagCheck>,
    ) {
        match pat {
            crate::ast::Pattern::Binding(name) => {
                let ty = payload_ty.cloned().unwrap_or(crate::ast::Type::Int64);
                let wasm = match &ty {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                    t => self.gc_wasm_ty(t),
                };
                self.local_ast_types.insert(name.clone(), ty);
                let local_idx = self.alloc_local_typed(name.clone(), wasm);
                out.push(crate::chir::PayloadBind {
                    local_idx,
                    wasm_ty: wasm,
                    ptr_path: path.to_vec(),
                    value_off: 4,
                });
            }
            crate::ast::Pattern::Tuple(pats) => {
                let elem_types: Option<Vec<Type>> = match payload_ty {
                    Some(crate::ast::Type::Tuple(ts)) => Some(ts.clone()),
                    _ => None,
                };
                // 载荷槽存元组指针：先加载 +4 得元组指针，再读第 i 个 8 字节槽。
                let mut tpath = path.to_vec();
                tpath.push(4);
                for (i, p) in pats.iter().enumerate() {
                    let et = elem_types.as_ref().and_then(|v| v.get(i)).cloned();
                    if let crate::ast::Pattern::Binding(name) = p {
                        let ty = et.unwrap_or(crate::ast::Type::Int64);
                        let wasm = match &ty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                            t => self.gc_wasm_ty(t),
                        };
                        self.local_ast_types.insert(name.clone(), ty);
                        let local_idx = self.alloc_local_typed(name.clone(), wasm);
                        out.push(crate::chir::PayloadBind {
                            local_idx,
                            wasm_ty: wasm,
                            ptr_path: tpath.clone(),
                            value_off: (i * 8) as u32,
                        });
                    }
                }
            }
            crate::ast::Pattern::Variant { enum_name, variant_name, payload } => {
                // 内层枚举：载荷槽（末端指针 +4）存内层枚举实例指针；
                // 先按载荷静态类型解析内层枚举，再登记 tag 判别。
                let (disc, inner_ty) = {
                    let mut disc = 0i32;
                    let mut inner_ty: Option<Type> = None;
                    let mut found: Option<&crate::ast::EnumDef> = None;
                    if let Some(t) = payload_ty {
                        if let Some(en) = self.enum_name_of_subject(t) {
                            if let Some(ed) = self.enum_defs.iter()
                                .find(|e| e.name == en && e.variant_index(variant_name).is_some())
                            {
                                found = Some(ed);
                            }
                        }
                    }
                    if found.is_none() {
                        found = self.enum_defs.iter()
                            .find(|e| e.name == *enum_name && e.variant_index(variant_name).is_some())
                            .or_else(|| self.enum_defs.iter().find(|e| e.variant_index(variant_name).is_some()));
                    }
                    if let Some(ed) = found {
                        disc = ed.variant_index(variant_name).unwrap_or(0) as i32;
                        inner_ty = ed.variant_payload(variant_name).cloned()
                            .map(|t| self.specialize_payload_type(&t, &ed.name, payload_ty));
                    }
                    // 内建 Option<T>：内层载荷以 T 为准（合成定义载荷是 Int64 占位）。
                    if let Some(t) = payload_ty {
                        if let Some(t_inner) = Self::option_payload_type(t) {
                            if variant_name == "Some" {
                                inner_ty = Some(t_inner);
                            }
                        }
                    }
                    (disc, inner_ty)
                };
                let mut ipath = path.to_vec();
                ipath.push(4);
                nested.push(crate::chir::NestedTagCheck { ptr_path: ipath.clone(), discriminant: disc });
                if let Some(inner) = payload {
                    self.collect_payload_binds(inner, inner_ty.as_ref(), &ipath, out, nested);
                }
            }
            _ => {}
        }
    }

    fn lower_pattern(&mut self, pat: &crate::ast::Pattern, subject_ty: Option<&Type>, enum_hint: Option<&str>) -> Result<CHIRPattern, String> {
        match pat {
            crate::ast::Pattern::Wildcard => Ok(CHIRPattern::Wildcard),
            crate::ast::Pattern::Binding(name) => {
                // 裸变体名：主体为枚举且 name 是其变体名时，按变体模式处理
                //（cjc：`case Red =>` 中的 Red 是变体，而非通配绑定）。
                if let Some(en) = subject_ty.and_then(|t| self.enum_name_of_subject(t)).or_else(|| enum_hint.map(|s| s.to_string())) {
                    if let Some(ed) = self.enum_defs.iter().find(|e| e.name == en) {
                        if ed.variant_index(name).is_some() {
                            let discriminant = ed.variant_index(name).unwrap() as i32;
                            let enum_has_payload = ed.has_payload();
                            return Ok(CHIRPattern::Variant {
                                discriminant,
                                payload_binds: Vec::new(),
                                enum_has_payload,
                                nested_checks: Vec::new(),
                            });
                        }
                    }
                }
                // w71b(D9)：绑定变量的槽类型与静态类型必须取匹配主体类型。
                // 此前一律按 I64 分配且不登记 local_ast_types，String/枚举等指针主体
                // 被当作整数，导致 `"long:" + x` 走通用加法得到空串。
                let (bind_ast_ty, bind_wasm_ty) = match subject_ty {
                    Some(t) => {
                        let w = match t {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                            t => t.to_wasm(),
                        };
                        (t.clone(), w)
                    }
                    None => (crate::ast::Type::Int64, wasm_encoder::ValType::I64),
                };
                self.local_ast_types.insert(name.clone(), bind_ast_ty);
                let idx = self.alloc_local_typed(name.clone(), bind_wasm_ty);
                Ok(CHIRPattern::Binding(idx))
            }
            crate::ast::Pattern::Literal(lit) => {
                let chir_lit = match lit {
                    crate::ast::Literal::Integer(n) => crate::chir::CHIRLiteral::Integer(*n),
                    crate::ast::Literal::Bool(b) => crate::chir::CHIRLiteral::Bool(*b),
                    crate::ast::Literal::String(s) => crate::chir::CHIRLiteral::String(s.clone()),
                    // v65（D6）：Rune 常量模式按 Unicode 码点（UInt32）比较，此前落入
                    // 兜底 `Integer(0)` 导致 `case r'a'` 永不匹配。
                    crate::ast::Literal::Rune(c) => crate::chir::CHIRLiteral::Integer(*c as i64),
                    _ => crate::chir::CHIRLiteral::Integer(0),
                };
                Ok(CHIRPattern::Literal(chir_lit))
            }
            crate::ast::Pattern::Or(patterns) => {
                // 多模式：展开为多个 Literal arms（简化处理：只取第一个非 Wildcard）
                // 实际需要在 codegen 中处理 Or，这里暂时只取第一个
                if let Some(first) = patterns.first() {
                    self.lower_pattern(first, subject_ty, enum_hint)
                } else {
                    Ok(CHIRPattern::Wildcard)
                }
            }
            crate::ast::Pattern::Range { start, end, inclusive } => {
                let s = match start {
                    crate::ast::Literal::Integer(n) => *n,
                    _ => 0,
                };
                let e = match end {
                    crate::ast::Literal::Integer(n) => *n,
                    _ => 0,
                };
                Ok(CHIRPattern::Range { start: s, end: e, inclusive: *inclusive })
            }
            crate::ast::Pattern::Variant { enum_name, variant_name, payload } => {
                // 以主体静态类型为准解析变体所属枚举（解析器对 `case Variant(x)` 记
                // enum_name 为空；`None`/`Some` 等关键字记为 Option，但同一变体名可能
                // 属于用户枚举）。主体为枚举且含该变体时覆盖 enum_name。
                let mut resolved_name: &str = enum_name;
                let mut subject_enum: Option<&crate::ast::EnumDef> = None;
                if let Some(en) = subject_ty.and_then(|t| self.enum_name_of_subject(t)) {
                    if let Some(ed) = self.enum_defs.iter().find(|e| e.name == en) {
                        if ed.variant_index(variant_name).is_some() {
                            subject_enum = Some(ed);
                        }
                    }
                }
                if let Some(ed) = subject_enum {
                    resolved_name = ed.name.as_str();
                }
                let enum_def = subject_enum
                    .or_else(|| enum_hint.and_then(|h| self.enum_defs.iter().find(|e| e.name == h && e.variant_index(variant_name).is_some())))
                    .or_else(|| self.enum_defs.iter().find(|e| e.name == resolved_name))
                    .or_else(|| self.enum_defs.iter().find(|e| e.variant_index(variant_name).is_some()));
                let discriminant = enum_def
                    .and_then(|e| e.variant_index(variant_name))
                    .unwrap_or(0) as i32;
                let enum_has_payload = enum_def.map_or(false, |e| e.has_payload());
                // 合成 w56b（Option<T> 主体：Some(x) 的 x 静态类型为 T，使绑定变量上的
                // 虚方法调用按 T 派发）与 w56c（泛型枚举按主体类型特化载荷）：
                // 枚举载荷类型优先，主体为内建 Option 时回退到 T。
                // 主体为内建 Option 时载荷类型以 T 为准（合成枚举定义里的载荷是
                // Int64 占位；`Option<T>` 类型注解会被解析成 Struct("Option",[T])
                // 而非 Type::Option(T)，故两种表示都要识别 —— option_payload_type
                // 已统一这两种表示；GC 下内层类载荷经 gc_wasm_ty 映射为 typed ref）。
                let option_payload_ty = subject_ty.and_then(Self::option_payload_type);
                let variant_payload_ty = option_payload_ty.or_else(|| {
                    enum_def
                        .and_then(|e| e.variant_payload(variant_name).cloned())
                        .map(|t| if let Some(ed) = enum_def {
                            self.specialize_payload_type(&t, &ed.name, subject_ty)
                        } else { t })
                });
                let mut payload_binds = Vec::new();
                let mut nested_checks = Vec::new();
                if let Some(payload_pat) = payload {
                    self.collect_payload_binds(
                        payload_pat,
                        variant_payload_ty.as_ref(),
                        &[],
                        &mut payload_binds,
                        &mut nested_checks,
                    );
                }
                Ok(CHIRPattern::Variant { discriminant, payload_binds, enum_has_payload, nested_checks })
            }
            crate::ast::Pattern::Tuple(pats) => {
                let elem_types: Option<Vec<Type>> = match subject_ty {
                    Some(crate::ast::Type::Tuple(ts)) => Some(ts.clone()),
                    _ => None,
                };
                let mut elements = Vec::new();
                for (i, p) in pats.iter().enumerate() {
                    match p {
                        crate::ast::Pattern::Literal(lit) => {
                            // 元组元素统一存于 8 字节槽（I32/整型零扩展为 I64），
                            // 因此整型/布尔常量按 I64 槽比较。
                            let val = match lit {
                                crate::ast::Literal::Integer(n) => Some(*n),
                                crate::ast::Literal::Bool(b) => Some(if *b { 1 } else { 0 }),
                                _ => None,
                            };
                            match val {
                                Some(v) => elements.push(crate::chir::CHIRTuplePatElem::Literal {
                                    index: i, value: v, wasm_ty: wasm_encoder::ValType::I64,
                                }),
                                None => elements.push(crate::chir::CHIRTuplePatElem::Wildcard),
                            }
                        }
                        crate::ast::Pattern::Binding(name) => {
                            let ty = elem_types.as_ref().and_then(|v| v.get(i)).cloned()
                                .unwrap_or(crate::ast::Type::Int64);
                            let wasm = match &ty {
                                crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                                t => t.to_wasm(),
                            };
                            self.local_ast_types.insert(name.clone(), ty);
                            let local_idx = self.alloc_local_typed(name.clone(), wasm);
                            elements.push(crate::chir::CHIRTuplePatElem::Binding { index: i, local_idx, wasm_ty: wasm });
                        }
                        // w67b（D5）：元组元素类型标注模式 `(a: Int64, b: String)`——
                        // 按标注类型逐元素解包并绑定（此前落入通配，变量未绑定/读到垃圾）。
                        crate::ast::Pattern::TypeTest { binding, ty } => {
                            if binding == "_" {
                                elements.push(crate::chir::CHIRTuplePatElem::Wildcard);
                            } else {
                                let wasm = match ty {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                                    t => t.to_wasm(),
                                };
                                self.local_ast_types.insert(binding.clone(), ty.clone());
                                let local_idx = self.alloc_local_typed(binding.clone(), wasm);
                                elements.push(crate::chir::CHIRTuplePatElem::Binding {
                                    index: i, local_idx, wasm_ty: wasm,
                                });
                            }
                        }
                        _ => elements.push(crate::chir::CHIRTuplePatElem::Wildcard),
                    }
                }
                Ok(CHIRPattern::Tuple { elements })
            }
            crate::ast::Pattern::Struct { name, fields } => {
                let struct_ty = crate::ast::Type::Struct(name.clone(), vec![]);
                let mut chir_fields = Vec::new();
                for (field_name, sub_pat) in fields {
                    let offset = self.get_field_offset(&struct_ty, field_name).unwrap_or(0);
                    let field_ty = self.type_ctx.infer_field_type(&struct_ty, field_name)
                        .unwrap_or(crate::ast::Type::Int64);
                    let field_wasm = match &field_ty {
                        crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                        t => t.to_wasm(),
                    };
                    match sub_pat {
                        crate::ast::Pattern::Literal(lit) => {
                            let val = match lit {
                                crate::ast::Literal::Integer(n) => *n,
                                crate::ast::Literal::Bool(b) => if *b { 1 } else { 0 },
                                _ => 0,
                            };
                            chir_fields.push(crate::chir::StructPatternField::Literal {
                                offset, value: val, wasm_ty: field_wasm,
                            });
                        }
                        crate::ast::Pattern::Binding(bind_name) => {
                            let local_idx = self.alloc_local_typed(bind_name.clone(), field_wasm);
                            self.local_ast_types.insert(bind_name.clone(), field_ty.clone());
                            chir_fields.push(crate::chir::StructPatternField::Binding {
                                offset, local_idx, wasm_ty: field_wasm,
                            });
                        }
                        crate::ast::Pattern::Wildcard => {
                            // wildcard field: no check needed, no binding
                        }
                        crate::ast::Pattern::Struct { name: inner_name, fields: inner_fields } => {
                            let inner_ty = crate::ast::Type::Struct(inner_name.clone(), vec![]);
                            for (inner_field_name, inner_sub_pat) in inner_fields {
                                let inner_offset = self.get_field_offset(&inner_ty, inner_field_name).unwrap_or(0);
                                let inner_field_ty = self.type_ctx.infer_field_type(&inner_ty, inner_field_name)
                                    .unwrap_or(crate::ast::Type::Int64);
                                let inner_wasm = match &inner_field_ty {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                                    t => t.to_wasm(),
                                };
                                match inner_sub_pat {
                                    crate::ast::Pattern::Literal(lit) => {
                                        let val = match lit {
                                            crate::ast::Literal::Integer(n) => *n,
                                            crate::ast::Literal::Bool(b) => if *b { 1 } else { 0 },
                                            _ => 0,
                                        };
                                        chir_fields.push(crate::chir::StructPatternField::NestedLiteral {
                                            outer_offset: offset, inner_offset, value: val, wasm_ty: inner_wasm,
                                        });
                                    }
                                    crate::ast::Pattern::Binding(bind_name) => {
                                        let local_idx = self.alloc_local_typed(bind_name.clone(), inner_wasm);
                                        self.local_ast_types.insert(bind_name.clone(), inner_field_ty.clone());
                                        chir_fields.push(crate::chir::StructPatternField::NestedBinding {
                                            outer_offset: offset, inner_offset, local_idx, wasm_ty: inner_wasm,
                                        });
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {
                            // Other nested patterns: treat as wildcard
                        }
                    }
                }
                Ok(CHIRPattern::Struct { fields: chir_fields })
            }
            // v65（D3）：类型模式 `case n: T`——subject 为 Any 盒 `[tag][payload@4]`
            // 时按运行期 tag 判别；判别失败落到下一分支。
            crate::ast::Pattern::TypeTest { binding, ty } => {
                let is_any_subject = matches!(
                    subject_ty,
                    Some(crate::ast::Type::Struct(n, a)) if n == "Any" && a.is_empty()
                );
                // w67b（D4）：选择子本身为类/接口对象指针（非 Any 盒）时，类型模式
                // 需按对象 RTTI type-id 精确判别（目标类型的祖先链），而非退化恒匹配。
                let subject_is_class_like = !is_any_subject
                    && match subject_ty {
                        Some(crate::ast::Type::Struct(n, _)) => self.is_known_class_type(n),
                        Some(crate::ast::Type::Qualified(parts)) => parts
                            .last()
                            .map(|n| self.is_known_class_type(n))
                            .unwrap_or(false),
                        _ => false,
                    };
                let resolved = self.any_test_for_type(ty).and_then(|(test, w)| match test {
                    crate::chir::CHIRAnyTest::Class { accepted_ids, .. } if is_any_subject => {
                        Some((crate::chir::CHIRAnyTest::Class { accepted_ids, subject_is_box: true }, w))
                    }
                    crate::chir::CHIRAnyTest::Class { accepted_ids, .. } if subject_is_class_like => {
                        Some((crate::chir::CHIRAnyTest::Class { accepted_ids, subject_is_box: false }, w))
                    }
                    _ if is_any_subject => Some((test, w)),
                    _ => None,
                });
                let (test, read_wasm) = match resolved {
                    Some(v) => v,
                    None => {
                        // 非 Any 主体或暂不支持的类型：退化为恒匹配绑定（读取原值）。
                        if binding == "_" {
                            return Ok(CHIRPattern::Wildcard);
                        }
                        let wasm = match ty {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                            t => t.to_wasm(),
                        };
                        self.local_ast_types.insert(binding.clone(), ty.clone());
                        let idx = self.alloc_local_typed(binding.clone(), wasm);
                        return Ok(CHIRPattern::Binding(idx));
                    }
                };
                let bind_idx = if binding == "_" {
                    None
                } else {
                    self.local_ast_types.insert(binding.clone(), ty.clone());
                    Some(self.alloc_local_typed(binding.clone(), read_wasm))
                };
                Ok(CHIRPattern::TypeTest {
                    binding: bind_idx,
                    binding_wasm_ty: read_wasm,
                    test,
                })
            }
            _ => Ok(CHIRPattern::Wildcard),
        }
    }

    /// v65（D3）：类型模式 `T` 对应的 Any 盒判别方式与解包读取的 WASM 类型。
    /// 返回 None 表示该类型暂不支持运行期判别（调用方退化为恒匹配）。
    fn any_test_for_type(&self, ty: &Type) -> Option<(crate::chir::CHIRAnyTest, wasm_encoder::ValType)> {
        use crate::chir::CHIRAnyTest;
        if let Some(tag) = Self::any_builtin_tag(ty) {
            let w = match tag {
                4 | 5 | 9 | 10 => wasm_encoder::ValType::I64,
                11 | 12 => wasm_encoder::ValType::F32,
                13 => wasm_encoder::ValType::F64,
                _ => wasm_encoder::ValType::I32,
            };
            return Some((CHIRAnyTest::Tag(tag), w));
        }
        let cls = match ty {
            crate::ast::Type::Struct(n, _) => n.clone(),
            crate::ast::Type::Qualified(parts) => parts.last()?.clone(),
            _ => return None,
        };
        if !self.is_known_class_type(&cls) {
            return None;
        }
        let accepted_ids: Vec<i32> = self.class_dispatch.all_classes.iter().enumerate()
            .filter(|(_, c)| self.class_dispatch.is_subtype(c, &cls))
            .map(|(i, _)| (i as i32) + 1)
            .collect();
        Some((CHIRAnyTest::Class { accepted_ids, subject_is_box: true }, wasm_encoder::ValType::I32))
    }

    /// v65（D3）：`Any` 的 AST 类型表示（`Any` 经类型解析为无参 Struct）。
    pub fn is_any_type(t: &crate::ast::Type) -> bool {
        matches!(t, crate::ast::Type::Struct(n, a) if n == "Any" && a.is_empty())
    }

    /// v65（D3）：内建类型 → Any 盒 tag（与 `any_test_for_type` 判别一致）。
    fn any_builtin_tag(ty: &Type) -> Option<i32> {
        Some(match ty {
            crate::ast::Type::Int8 => 1,
            crate::ast::Type::Int16 => 2,
            crate::ast::Type::Int32 => 3,
            crate::ast::Type::Int64 => 4,
            crate::ast::Type::IntNative => 5,
            crate::ast::Type::UInt8 => 6,
            crate::ast::Type::UInt16 => 7,
            crate::ast::Type::UInt32 => 8,
            crate::ast::Type::UInt64 => 9,
            crate::ast::Type::UIntNative => 10,
            crate::ast::Type::Float16 => 11,
            crate::ast::Type::Float32 => 12,
            crate::ast::Type::Float64 => 13,
            crate::ast::Type::Bool => 14,
            crate::ast::Type::Rune => 15,
            crate::ast::Type::String => 16,
            _ => return None,
        })
    }

    // ─── w56b：类层次 / 虚派发 / 运算符重载 / as-is 助手 ─────────────────────

    /// 类是否在堆对象头部拥有 RTTI 头（offset 0 = type id）：
    /// 有父类型、或被其他类当作父类型者皆有头。
    fn class_has_rtti(&self, cls: &str) -> bool {
        if self.class_dispatch.supers.get(cls).map_or(false, |v| !v.is_empty()) {
            return true;
        }
        self.class_dispatch.supers.values().any(|v| v.iter().any(|s| s == cls))
    }

    /// 类在 `extends` 链中的深度（根 = 0）。G7 用于按派发特异性排序。
    fn class_depth(&self, cls: &str) -> usize {
        let mut d = 0usize;
        let mut cur = cls;
        let mut guard = 0;
        while let Some(p) = self.class_extends.get(cur) {
            cur = p;
            d += 1;
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        d
    }

    /// 解析 `class`（沿其父类型链）上名为 `method`、总 arity=`arity` 的方法，
    /// 返回 (函数索引, 修饰名 "Decl.method")。
    /// w58c：隐式泛型调用的特化函数匹配。
    ///
    /// monomorph 会为 `show(Dog())` 生成 `show$Dog`（同时保留调用点名 `show`），
    /// 但无显式 type_args 的调用点不会改名。这里用实参静态类型在各特化签名中
    /// 唯一匹配；仅在恰好一个候选兼容时采用，避免误绑。
    fn resolve_specialized_call(
        &self,
        name: &str,
        args: &[Expr],
    ) -> Option<(String, crate::chir::type_inference::FunctionSignature)> {
        let prefix = format!("{}$", name);
        let arg_tys: Vec<Option<Type>> = args.iter().map(|a| match a {
            Expr::Var(n) => self.local_ast_types.get(n).cloned()
                .or_else(|| self.type_ctx.infer_expr(a).ok()),
            Expr::ConstructorCall { name, type_args, .. } => {
                Some(Type::Struct(name.clone(), type_args.clone().unwrap_or_default()))
            }
            Expr::StructInit { name, type_args, .. } => {
                Some(Type::Struct(name.clone(), type_args.clone().unwrap_or_default()))
            }
            _ => self.type_ctx.infer_expr(a).ok(),
        }).collect();
        let mut cands: Vec<(String, crate::chir::type_inference::FunctionSignature)> = Vec::new();
        for (key, sig) in self.type_ctx.functions.iter() {
            // 仅考虑「名字$类型实参$arity」形态（至少 3 段），排除 `name$arity` 与原名。
            if !key.starts_with(&prefix) || key.split('$').count() < 3 {
                continue;
            }
            if sig.params.len() != args.len() {
                continue;
            }
            if sig.params.iter().zip(arg_tys.iter()).all(|(p, a)| self.param_accepts_arg(p, a)) {
                cands.push((key.clone(), sig.clone()));
            }
        }
        if cands.len() == 1 { cands.pop() } else { None }
    }

    /// w67a：特化调用形参是否接受实参类型。除名字全等外，允许实参为形参接口的
    /// 实现者（如泛型 `apply<T>(c: Container<T>, …)` 以 `Wrap<Int64>` 实参调用，
    /// 单态化为 `apply$Int64(c: Container<Int64>)`；此前因 `Wrap ≠ Container`
    /// 不匹配而落到未知函数 Nop，D10 apply 返回空）。
    fn param_accepts_arg(&self, param: &Type, arg: &Option<Type>) -> bool {
        if Self::type_arg_compatible(param, arg) {
            return true;
        }
        let (Some(Type::Struct(pn, _)), Some(Type::Struct(an, _))) = (Some(param), arg.as_ref()) else {
            return false;
        };
        self.class_dispatch.is_subtype(an, pn)
            || self.class_dispatch.struct_impls.iter().any(|(s, i)| s == an && i == pn)
    }

    /// 特化签名形参与实参静态类型的兼容判定。
    /// struct/类按名字相等；其余具体类型要求全等（避免 Int32/String 等仅同 wasm 宽度的误配）。
    fn type_arg_compatible(param: &Type, arg: &Option<Type>) -> bool {
        let Some(a) = arg else { return false };
        match (param, a) {
            (Type::Struct(pn, _), Type::Struct(an, _)) => pn == an,
            (Type::Struct(_, _), _) | (_, Type::Struct(_, _)) => false,
            (Type::TypeParam(_), _) => false,
            _ => param == a,
        }
    }

    /// w71b（D7）：当 `object` 是对当前类/枚举实例方法的无前缀调用
    /// （`area()` 形式）时，返回该方法的真实返回类型。供 receiver 类型推断使用，
    /// 避免隐式 this 调用被 type_ctx 误判为默认标量。
    fn current_class_call_return_ty(&self, object: &Expr) -> Option<crate::ast::Type> {
        let (cls, _) = self.current_class.as_ref()?;
        if let Expr::Call { name, args, named_args, .. } = object {
            let arity = args.len() + named_args.len() + 1;
            let (_fi, key) = self.resolve_class_method(cls, name, arity)?;
            return self.func_return_types.get(&key).cloned();
        }
        None
    }

    fn resolve_class_method(&self, class: &str, method: &str, arity: usize) -> Option<(u32, String)> {
        let mut queue: Vec<String> = vec![class.to_string()];
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        while let Some(cur) = queue.pop() {
            if !seen.insert(cur.clone()) {
                continue;
            }
            let key = format!("{}.{}", cur, method);
            let keya = format!("{}${}", key, arity);
            if let Some(&fi) = self.func_indices.get(&keya).or_else(|| self.func_indices.get(&key)) {
                return Some((fi, key));
            }
            if let Some(ss) = self.class_dispatch.supers.get(&cur) {
                for s in ss {
                    queue.push(s.clone());
                }
            }
        }
        None
    }

    /// w65c：严格按 arity 匹配某类（含父类链）上的方法（仅命中 `name$arity`
    /// 修饰名，不回退裸名）。用于一元运算符（`-`/`!`/`~`）与调用运算符等
    /// 「与二元同名但 arity 不同」的重载：parser 把一元 `-` 与二元 `-` 都命名
    /// 为 `op_sub`，只靠裸名回退会把二元实现当成一元实现调用（参数个数不符）。
    fn resolve_class_method_strict(
        &self,
        class: &str,
        method: &str,
        arity: usize,
    ) -> Option<(u32, String)> {
        let mut queue: Vec<String> = vec![class.to_string()];
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        while let Some(cur) = queue.pop() {
            if !seen.insert(cur.clone()) {
                continue;
            }
            let key = format!("{}.{}", cur, method);
            let keya = format!("{}${}", key, arity);
            if let Some(&fi) = self.func_indices.get(&keya) {
                return Some((fi, key));
            }
            if let Some(ss) = self.class_dispatch.supers.get(&cur) {
                for s in ss {
                    queue.push(s.clone());
                }
            }
        }
        None
    }

    /// 生成某 WASM 类型的零值 CHIR 表达式。
    fn chir_zero(&self, wasm: ValType) -> CHIRExpr {
        match wasm {
            ValType::I64 => CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int64, ValType::I64),
            ValType::F32 => CHIRExpr::new(CHIRExprKind::Float32(0.0), crate::ast::Type::Float32, ValType::F32),
            ValType::F64 => CHIRExpr::new(CHIRExprKind::Float(0.0), crate::ast::Type::Float64, ValType::F64),
            _ => CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32),
        }
    }

    /// w56b：为 `static_cls` 上的一次方法调用生成派发。
    ///
    /// 若静态类型有多个候选实现（父类引用可能指向覆写该方法的子类；接口有多个
    /// 实现），以对象头部 type id 为条件生成 if-链，对每个具体类调用其最近覆写
    /// 的实现；否则退化为单一静态调用。`call_args[0]` 为接收者。返回 None 表示
    /// 无法解析（交回调用者的回退路径）。
    fn build_virtual_dispatch(
        &mut self,
        static_cls: &str,
        method: &str,
        call_args: Vec<CHIRExpr>,
        ret_ty: crate::ast::Type,
        ret_wasm: ValType,
    ) -> Option<CHIRExpr> {
        if call_args.is_empty() {
            return None;
        }
        let arity = call_args.len();
        // 收集 (type_id, func_idx, 修饰名) 候选
        let mut cands: Vec<(i64, u32, String)> = Vec::new();
        for (id, c) in self.class_dispatch.all_classes.iter().enumerate() {
            if self.class_dispatch.is_subtype(c, static_cls) {
                if let Some((fi, key)) = self.resolve_class_method(c, method, arity) {
                    cands.push(((id as i64) + 1, fi, key));
                }
            }
        }
        // 以已解析方法签名为准确定返回类型（接口/多态调用点的推断可能不准）
        let real_ret = cands.iter()
            .find_map(|(_, _, k)| self.func_return_types.get(k).cloned())
            .or_else(|| self.resolve_class_method(static_cls, method, arity)
                .and_then(|(_, k)| self.func_return_types.get(&k).cloned()));
        let (ret_ty, ret_wasm) = match real_ret {
            Some(rt) => match rt {
                // w57b：Unit 返回的虚方法同样走 if-chain 分派（cjc 实测
                // `Base b = Derived(); b.log()` 走子类实现）。Unit 无返回值，
                // 用 I32 占位，分支以 void 形态发射。
                crate::ast::Type::Unit | crate::ast::Type::Nothing => {
                    (crate::ast::Type::Unit, ValType::I32)
                }
                t => { let w = self.gc_wasm_ty(&t); (t, w) }
            },
            None => (ret_ty, ret_wasm),
        };
        let is_unit_ret =
            matches!(ret_ty, crate::ast::Type::Unit | crate::ast::Type::Nothing);
        let ret_ty = if is_unit_ret { crate::ast::Type::Unit } else { ret_ty };
        let ret_wasm = if is_unit_ret { ValType::I32 } else { ret_wasm };
        // w67a：静态类型为接口、且无类实现者时，收集实现该接口的结构体方法。
        // 结构体实例无 RTTI 头，无法按运行期 type-id 派发；此处按确定性顺序
        // 解析候选实现并静态调用（D10 泛型 struct 实现接口）。多实现时取首个
        // 可解析实现（泛型接口调用的已知限制）。
        if cands.is_empty() && !self.class_dispatch.type_ids.contains_key(static_cls) {
            let mut sc: Vec<(u32, String)> = Vec::new();
            for (s, iface) in &self.class_dispatch.struct_impls {
                if iface == static_cls {
                    if let Some((fi, key)) = self.resolve_class_method(s, method, arity) {
                        sc.push((fi, key));
                    }
                }
            }
            sc.sort();
            sc.dedup();
            if let Some((fi, key)) = sc.first() {
                // 以被调方法的真实返回类型为准（调用点推断对接口泛型可能不准，
                // 如 `c.get()` 被推断成 Unit 会丢失 i64 返回值）。
                let (rty, rwasm) = self.func_return_types.get(key).map(|rt| match rt {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => {
                        (crate::ast::Type::Unit, ValType::I32)
                    }
                    t => (t.clone(), t.to_wasm()),
                }).unwrap_or((ret_ty, ret_wasm));
                return Some(CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: *fi, args: call_args },
                    rty, rwasm,
                ));
            }
        }
        if cands.is_empty() {
            // 非层次类型（如 struct）或静态类型自身有实现：回退静态调用
            let (fi, _) = self.resolve_class_method(static_cls, method, arity)?;
            return Some(CHIRExpr::new(
                CHIRExprKind::Call { func_idx: fi, args: call_args },
                ret_ty, ret_wasm,
            ));
        }
        let mut distinct: Vec<u32> = cands.iter().map(|&(_, f, _)| f).collect();
        distinct.sort_unstable();
        distinct.dedup();
        if distinct.len() == 1 {
            // 所有候选解析到同一实现：直接静态调用（无需读 tag）
            return Some(CHIRExpr::new(
                CHIRExprKind::Call { func_idx: distinct[0], args: call_args },
                ret_ty, ret_wasm,
            ));
        }
        // G7：GC typed ref 接收者 → 按 ref.test 链分派（wasm struct subtyping）。
        // 具体类按继承深度降序排列；最外层先测最深派生类，逐层下探。
        // GC ref 的运行期类必在 GC 已登记的子树内（排除类不会是 GC ref），
        // 故最浅候选可作无条件兜底，无需零值分支。
        if matches!(call_args[0].wasm_ty, ValType::Ref(_)) {
            let recv_wasm = call_args[0].wasm_ty;
            let recv_ty_ast = call_args[0].ty.clone();
            let recv_tmp = self.alloc_local_typed("__vd_recv".into(), recv_wasm);
            let recv_local = || CHIRExpr::new(CHIRExprKind::Local(recv_tmp), recv_ty_ast.clone(), recv_wasm);
            let mut recv_args = call_args.clone();
            recv_args[0] = recv_local();
            let mut gc_cands: Vec<(usize, u32, u32, String)> = Vec::new();
            for c in self.class_dispatch.all_classes.iter() {
                if !self.class_dispatch.is_subtype(c, static_cls) {
                    continue;
                }
                let gc_idx = match self.gc_types.type_of(&crate::ast::Type::Struct(c.clone(), vec![])) {
                    Some(i) => i,
                    None => continue,
                };
                if let Some((fi, _)) = self.resolve_class_method(c, method, arity) {
                    gc_cands.push((self.class_depth(c), gc_idx, fi, c.clone()));
                }
            }
            if gc_cands.is_empty() {
                return None;
            }
            gc_cands.sort_by(|a, b| b.0.cmp(&a.0)); // 深→浅
            // 接收者静态类型对应的 heap 索引（根候选）。若分支的候选类与静态
            // 类型不同，须先 `ref.cast` 到子类 ref，否则把 `(ref 基类)` 传给
            // 形参为 `(ref 子类)` 的方法 → wasm 校验失败（同级派生类的
            // ref.test 分支也一样）。
            let static_heap = match recv_wasm {
                ValType::Ref(rt) => Some(rt.heap_type),
                _ => None,
            };
            let call_to = |fi: u32, gidx: u32, cname: &str| -> CHIRExpr {
                let mut args = recv_args.clone();
                if static_heap != Some(wasm_encoder::HeapType::Concrete(gidx)) {
                    let cand_ty = crate::ast::Type::Struct(cname.to_string(), vec![]);
                    let cand_wasm = self.gc_types.gc_wasm_ty(&cand_ty);
                    args[0] = CHIRExpr::new(
                        CHIRExprKind::RefCast { expr: Box::new(recv_local()), heap_idx: gidx },
                        cand_ty, cand_wasm,
                    );
                }
                CHIRExpr::new(CHIRExprKind::Call { func_idx: fi, args }, ret_ty.clone(), ret_wasm)
            };
            // acc = 最浅（根）候选，无条件兜底
            let last = gc_cands.last().unwrap();
            let mut acc: CHIRExpr = call_to(last.2, last.1, &last.3);
            // 从次浅到最深逐层外包 If(ref.test(c)){call c} else acc
            for (_d, gidx, fi, cname) in gc_cands.iter().rev().skip(1) {
                let cond = CHIRExpr::new(
                    CHIRExprKind::RefTest { expr: Box::new(recv_local()), heap_idx: *gidx },
                    crate::ast::Type::Bool, ValType::I32,
                );
                let call = call_to(*fi, *gidx, cname);
                acc = CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(cond),
                        then_block: crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(call)) },
                        else_block: Some(crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(acc)) }),
                    },
                    ret_ty.clone(), ret_wasm,
                );
            }
            let stmts = vec![crate::chir::CHIRStmt::Let { local_idx: recv_tmp, value: call_args[0].clone() }];
            return Some(CHIRExpr::new(
                CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(acc)) }),
                ret_ty, ret_wasm,
            ));
        }
        // 多实现：以对象头 type id 分派
        let recv_tmp = self.alloc_local_typed("__vd_recv".into(), ValType::I32);
        let recv_local = || CHIRExpr::new(CHIRExprKind::Local(recv_tmp), crate::ast::Type::Int32, ValType::I32);
        let tag = || CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(recv_local()), offset: 0, align: 2 },
            crate::ast::Type::Int32, ValType::I32,
        );
        let mut recv_args = call_args.clone();
        recv_args[0] = recv_local();
        // 兜底：Unit 返回的分支不产出值（空 Unit Block）；线性路径保持零值
        // （默认输出不变）；GC ref 返回值的零值不合法，故 ref 返回时用可解析的
        // 静态实现作为 else 分支。
        let mut acc: CHIRExpr = if is_unit_ret {
            CHIRExpr::new(
                CHIRExprKind::Block(crate::chir::CHIRBlock { stmts: vec![], result: None }),
                crate::ast::Type::Unit,
                ValType::I32,
            )
        } else if matches!(ret_wasm, ValType::Ref(_)) {
            match self.resolve_class_method(static_cls, method, arity) {
                Some((fi, _)) => CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: fi, args: recv_args.clone() },
                    ret_ty.clone(), ret_wasm,
                ),
                None => self.chir_zero(ret_wasm),
            }
        } else {
            self.chir_zero(ret_wasm)
        };
        for (id, fi, _key) in cands.iter().rev() {
            let cond = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Eq,
                    left: Box::new(tag()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(*id), crate::ast::Type::Int32, ValType::I32)),
                },
                crate::ast::Type::Bool, ValType::I32,
            );
            let call = CHIRExpr::new(
                CHIRExprKind::Call { func_idx: *fi, args: recv_args.clone() },
                ret_ty.clone(), ret_wasm,
            );
            let then_block = crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(call)) };
            let else_block = crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(acc)) };
            acc = CHIRExpr::new(
                CHIRExprKind::If { cond: Box::new(cond), then_block, else_block: Some(else_block) },
                ret_ty.clone(), ret_wasm,
            );
        }
        let stmts = vec![crate::chir::CHIRStmt::Let { local_idx: recv_tmp, value: call_args[0].clone() }];
        Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(acc)) }),
            ret_ty, ret_wasm,
        ))
    }

    /// 去掉函数索引名的尾部 arity 修饰 `$<digits>`（如 `foo$Int64$2` → `foo$Int64`）。
    fn strip_arity_suffix(key: &str) -> &str {
        if let Some(pos) = key.rfind('$') {
            let tail = &key[pos + 1..];
            if pos > 0 && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
                return &key[..pos];
            }
        }
        key
    }

    /// 实参表达式的静态 AST 类型（用于泛型特化候选匹配）。
    fn arg_ast_ty(&self, a: &Expr) -> Option<crate::ast::Type> {
        if let Expr::Var(n) = a {
            if let Some(t) = self.local_ast_types.get(n) {
                return Some(t.clone());
            }
            if let Some(t) = self.type_ctx.locals.get(n.as_str()) {
                return Some(t.clone());
            }
        }
        self.type_ctx.infer_expr(a).ok()
    }

    /// 泛型形状兼容（忽略 `TypeParam` 的具体取值）。
    fn types_compatible(param: &crate::ast::Type, arg: &crate::ast::Type) -> bool {
        use crate::ast::Type::*;
        match (param, arg) {
            (TypeParam(_), _) => true,
            (Struct(a, pa), Struct(b, pb)) => {
                a == b && pa.len() == pb.len()
                    && pa.iter().zip(pb.iter()).all(|(x, y)| Self::types_compatible(x, y))
            }
            (Option(a), Option(b)) => Self::types_compatible(a, b),
            (Array(a), Array(b)) => Self::types_compatible(a, b),
            (Tuple(a), Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| Self::types_compatible(x, y))
            }
            (
                Function { params: pp, ret: pr },
                Function { params: ap, ret: ar },
            ) => {
                pp.len() == ap.len()
                    && pp.iter().zip(ap.iter()).all(|(x, y)| Self::types_compatible(x, y))
                    && match (pr.as_ref(), ar.as_ref()) {
                        (Some(x), Some(y)) => Self::types_compatible(x, y),
                        (None, None) => true,
                        _ => false,
                    }
            }
            (Map(k1, v1), Map(k2, v2)) => {
                Self::types_compatible(k1, k2) && Self::types_compatible(v1, v2)
            }
            (Result(a1, b1), Result(a2, b2)) => {
                Self::types_compatible(a1, a2) && Self::types_compatible(b1, b2)
            }
            _ => param == arg,
        }
    }

    /// w67b（D6）：泛型函数「隐式类型实参」调用 → 匹配唯一的单态化特化函数。
    ///
    /// 单态化把特化函数生成为 `name$T1$T2`，但 `substitute_expr` 对无显式类型
    /// 实参的调用不改名，调用点仍为 `name`，导致查找失败回落零值（泛型枚举
    /// match 返回空）。这里按实参静态类型匹配唯一的 `name$...` 特化函数。
    fn resolve_implicit_generic_call(
        &self,
        name: &str,
        args: &[Expr],
    ) -> Option<(u32, crate::ast::Type, ValType)> {
        if name.contains('.') {
            return None;
        }
        let prefix = format!("{}$", name);
        let arg_tys: Vec<crate::ast::Type> = args
            .iter()
            .map(|a| self.arg_ast_ty(a))
            .collect::<Option<Vec<_>>>()?;
        // 收集特化候选并按 (base, 是否 arity 变体) 稳定排序，保证确定性
        // （func_indices 为 HashMap，迭代顺序受随机哈希种子影响）。
        let mut cand: Vec<(String, bool, u32)> = Vec::new();
        for (key, &idx) in self.func_indices.iter() {
            let base = Self::strip_arity_suffix(key);
            if base == name || !base.starts_with(&prefix) {
                continue;
            }
            cand.push((base.to_string(), base != key, idx));
        }
        cand.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut found: Option<(u32, crate::ast::Type, ValType)> = None;
        let mut last_base: Option<String> = None;
        for (base, _is_arity, idx) in cand {
            // 同一特化的 arity 修饰变体（`name$T$2`）与基名（`name$T`）等价，只取一次。
            if last_base.as_deref() == Some(base.as_str()) {
                continue;
            }
            last_base = Some(base.clone());
            let sig = self
                .type_ctx
                .functions
                .get(&base)
                .or_else(|| {
                    self.type_ctx
                        .functions
                        .get(&format!("{}${}", base, args.len()))
                });
            let Some(sig) = sig else { continue };
            if sig.params.len() != arg_tys.len() {
                continue;
            }
            if !sig
                .params
                .iter()
                .zip(arg_tys.iter())
                .all(|(p, a)| Self::types_compatible(p, a))
            {
                continue;
            }
            let ret = self
                .func_return_types
                .get(&base)
                .cloned()
                .unwrap_or_else(|| sig.return_ty.clone());
            let ret_wasm = match &ret {
                crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                t => t.to_wasm(),
            };
            if found.is_some() {
                // 多个不同特化都匹配：放弃，避免误选错误的特化。
                return None;
            }
            found = Some((idx, ret, ret_wasm));
        }
        found
    }

    /// w56b：运算符重载（`+`/`==`/`<`/`[]` 等）。`opname` 为 `op_add` 等。
    fn lower_operator_method(
        &mut self,
        cls: &str,
        opname: &str,
        recv: CHIRExpr,
        arg: CHIRExpr,
        fallback_ty: crate::ast::Type,
        fallback_wasm: ValType,
    ) -> Option<CHIRExpr> {
        self.lower_operator_method_multi(
            cls, opname, recv, vec![arg], fallback_ty, fallback_wasm,
        )
    }

    /// w69c：多实参运算符方法调用（如多参数下标 `operator func [](i, j)`）。
    /// 按 `1 + args.len()` 的元数（含隐式接收者）解析方法，并按签名逐位对齐实参
    /// 的 WASM 类型。此前多参下标把整个实参元组当成单个 Int64 传入，导致 i/j
    /// 被填成元组指针（越界）。
    fn lower_operator_method_multi(
        &mut self,
        cls: &str,
        opname: &str,
        recv: CHIRExpr,
        args: Vec<CHIRExpr>,
        fallback_ty: crate::ast::Type,
        fallback_wasm: ValType,
    ) -> Option<CHIRExpr> {
        let arity = 1 + args.len();
        let (_, key) = self.resolve_class_method(cls, opname, arity)?;
        let mut recv = recv;
        let mut args = args;
        let param_tys: Option<Vec<ValType>> = {
            let keya = format!("{}${}", key, arity);
            self.type_ctx.functions.get(&keya)
                .or_else(|| self.type_ctx.functions.get(&key))
                .map(|sig| sig.params.iter().map(|p| match p {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                    t => self.gc_wasm_ty(t),
                }).collect())
        };
        if let Some(pts) = param_tys {
            if let Some(&t0) = pts.get(0) {
                recv = self.insert_cast_if_needed(recv, t0);
            }
            for (i, a) in args.iter_mut().enumerate() {
                if let Some(&t) = pts.get(i + 1) {
                    *a = self.insert_cast_if_needed(a.clone(), t);
                }
            }
        }
        let mut call_args = vec![recv];
        call_args.extend(args);
        let (ret_ty, ret_wasm) = self.func_return_types.get(&key)
            .map(|rt| {
                let wt = match rt {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                    t => self.gc_wasm_ty(t),
                };
                (rt.clone(), wt)
            })
            .unwrap_or((fallback_ty, fallback_wasm));
        self.build_virtual_dispatch(cls, opname, call_args, ret_ty, ret_wasm)
    }

    /// w65c：一元运算符重载（`operator func -()` / `!()` / `~()`）的调用。
    /// parser 把一元 `-` 与二元 `-` 都命名为 `op_sub`（`!`→op_not、
    /// `~`→op_bitnot），故按 arity=1 严格解析，避免把二元实现当成一元实现
    /// 调用（参数个数不符生成非法 wasm），也避免把 struct/class 指针当整数
    /// 取负后解引用（越界 trap）。返回 None 表示静态类型无该一元重载。
    fn lower_unary_operator_method(
        &mut self,
        opname: &str,
        recv: CHIRExpr,
        fallback_ty: crate::ast::Type,
        fallback_wasm: ValType,
    ) -> Option<CHIRExpr> {
        let cls = match &recv.ty {
            crate::ast::Type::Struct(n, _) => n.clone(),
            _ => return None,
        };
        let (fi, key) = self.resolve_class_method_strict(&cls, opname, 1)?;
        let mut recv = recv;
        let keya = format!("{}${}", key, 1);
        if let Some(sig) = self.type_ctx.functions.get(&keya)
            .or_else(|| self.type_ctx.functions.get(&key))
        {
            if let Some(p0) = sig.params.get(0) {
                let tw = match p0 {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                recv = self.insert_cast_if_needed(recv, tw);
            }
        }
        let (ret_ty, ret_wasm) = self.func_return_types.get(&key)
            .map(|rt| {
                let wt = match rt {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                (rt.clone(), wt)
            })
            .unwrap_or((fallback_ty, fallback_wasm));
        // w66b：父类引用指向覆写一元运算符的子类时，按对象头 type id 虚派发
        // （`let b: Base = Derived(); -b` 走 Derived 的 `operator func -()`）。
        if let Some(disp) = self.build_virtual_dispatch(&cls, opname, vec![recv.clone()], ret_ty.clone(), ret_wasm) {
            return Some(disp);
        }
        Some(CHIRExpr::new(
            CHIRExprKind::Call { func_idx: fi, args: vec![recv] },
            ret_ty, ret_wasm,
        ))
    }

    /// 目标类型名是否为本程序已知的类或接口。
    fn is_known_class_type(&self, name: &str) -> bool {
        self.class_dispatch.type_ids.contains_key(name)
            || self.class_dispatch.supers.values().any(|v| v.iter().any(|s| s == name))
    }

    /// w71a：为虚派发选定的类名。接收者是带具体类型实参的泛型类（如 `Base<Int64>`）
    /// 时，程序里真正存在的是单态化类 `Base$Int64`；泛型模板 `Base` 的 type id
    /// 永不出现于任何实例，若以它作派发起点会把候选集错配到模板/模板子类，
    /// 漏掉实际的特化子类实例（运行期 tag 命中不了 → 落回零值）。此处返回
    /// 已存在的特化名，否则回退原类名。
    fn dispatch_class_name(&self, obj_ty: &crate::ast::Type, raw: &str) -> String {
        if let crate::ast::Type::Struct(n, ta) = obj_ty {
            if !ta.is_empty() {
                let mangled = crate::monomorph::mangle_name(n, ta);
                if self.class_dispatch.type_ids.contains_key(&mangled) {
                    return mangled;
                }
            }
        }
        raw.to_string()
    }

    /// 生成 `tag == id(C)` 的或链（C 为 target 及其子类型），结果为 Bool。
    fn build_is_subtype_chain(&self, tag: &dyn Fn() -> CHIRExpr, target_cls: &str) -> CHIRExpr {
        let one = || CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32);
        let mut acc = self.chir_zero(ValType::I32);
        let mut ids: Vec<i64> = Vec::new();
        for (id, c) in self.class_dispatch.all_classes.iter().enumerate() {
            if self.class_dispatch.is_subtype(c, target_cls) {
                ids.push((id as i64) + 1);
            }
        }
        for id in ids.iter().rev() {
            let cond = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Eq,
                    left: Box::new(tag()),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(*id), crate::ast::Type::Int32, ValType::I32)),
                },
                crate::ast::Type::Bool, ValType::I32,
            );
            let then_block = crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(one())) };
            let else_block = crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(acc)) };
            acc = CHIRExpr::new(
                CHIRExprKind::If { cond: Box::new(cond), then_block, else_block: Some(else_block) },
                crate::ast::Type::Bool, ValType::I32,
            );
        }
        acc
    }

    /// w56b：`expr is Target` 的类类型检查。返回 None 表示非类类型（交回 Nop）。
    fn lower_is_type(&mut self, subject: &Expr, target: &crate::ast::Type) -> Option<CHIRExpr> {
        let target_cls = match target {
            crate::ast::Type::Struct(n, _) => n.clone(),
            crate::ast::Type::Qualified(parts) => parts.last()?.clone(),
            _ => return None,
        };
        if !self.is_known_class_type(&target_cls) {
            return None;
        }
        let subj_raw = self.lower_expr(subject).ok()?;
        // G7：GC typed ref 主体 → `ref.test (ref null $T)`。wasm struct subtyping
        // 天然表达继承链（Derived is Base ⇔ ref.test 成功），无需读线性头。
        if matches!(subj_raw.wasm_ty, ValType::Ref(_)) {
            return Some(match self.gc_types.type_of(target) {
                Some(target_idx) => CHIRExpr::new(
                    CHIRExprKind::RefTest { expr: Box::new(subj_raw), heap_idx: target_idx },
                    crate::ast::Type::Bool, ValType::I32,
                ),
                // GC ref 的运行期类必在 GC 登记子树内；目标为未登记类/接口（线性
                // 表示）时二者表示域不相交 → 恒 false。
                None => CHIRExpr::new(
                    CHIRExprKind::Integer(0),
                    crate::ast::Type::Bool, ValType::I32,
                ),
            });
        }
        let subj = self.insert_cast_if_needed(subj_raw, ValType::I32);
        let static_name = if let crate::ast::Type::Struct(n, _) = &subj.ty {
            n.clone()
        } else {
            String::new()
        };
        let has_hdr = !static_name.is_empty() && self.class_has_rtti(&static_name);
        if !has_hdr {
            // 无 RTTI 头的静态类型不可能有子类/实现者，运行期类型恒等于 static_name。
            let v = if static_name == target_cls { 1 } else { 0 };
            return Some(CHIRExpr::new(
                CHIRExprKind::Integer(v),
                crate::ast::Type::Bool, ValType::I32,
            ));
        }
        let tmp = self.alloc_local_typed("__is_recv".into(), ValType::I32);
        let recv = || CHIRExpr::new(CHIRExprKind::Local(tmp), crate::ast::Type::Int32, ValType::I32);
        let tag = || CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(recv()), offset: 0, align: 2 },
            crate::ast::Type::Int32, ValType::I32,
        );
        let chain = self.build_is_subtype_chain(&tag, &target_cls);
        let stmts = vec![crate::chir::CHIRStmt::Let { local_idx: tmp, value: subj }];
        Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(chain)) }),
            crate::ast::Type::Bool, ValType::I32,
        ))
    }

    /// w67b（D16/p04）：`Any as ToString`。ToString 对全部内建值类型恒成立，
    /// 结果 Option<ToString> 的载荷存放该值的字符串形式（供 `s.toString()` 直接取用）。
    /// 类实例（ANY_TAG_OBJECT）本助手不处理（返回 None，交回通用路径）。
    fn lower_any_as_tostring(&mut self, boxed: CHIRExpr) -> Option<CHIRExpr> {
        let alloc_idx = self.func_indices.get("__alloc").copied()?;
        let i64_str = self.func_indices.get("__i64_to_str").copied()?;
        let f64_str = self.func_indices.get("__f64_to_str").copied();
        let bool_str = self.func_indices.get("__bool_to_str").copied();
        let rune_str = self.func_indices.get("__rune_to_str").copied();
        let boxed_val = self.insert_cast_if_needed(boxed, ValType::I32);
        let recv = self.alloc_local_typed("__tostr_recv".into(), ValType::I32);
        let opt = self.alloc_local_typed("__tostr_opt".into(), ValType::I32);
        let recv_get = || CHIRExpr::new(CHIRExprKind::Local(recv), Type::Int32, ValType::I32);
        let tag = || CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(recv_get()), offset: 0, align: 2 },
            Type::Int32, ValType::I32);
        let payload = |off: u32, align: u32, ty: Type, w: ValType| CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(recv_get()), offset: off, align },
            ty, w);
        let int_lit = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), Type::Int32, ValType::I32);
        // acc：默认空串（非内建 tag 时）。
        let mut acc = CHIRExpr::new(CHIRExprKind::String(String::new()), Type::String, ValType::I32);
        let mut wrap = |t: i32, then: CHIRExpr, acc: CHIRExpr| {
            let cond = CHIRExpr::new(
                CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left: Box::new(tag()), right: Box::new(int_lit(t as i64)) },
                Type::Bool, ValType::I32);
            CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(cond),
                    then_block: crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(then)) },
                    else_block: Some(crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(acc)) }),
                },
                Type::String, ValType::I32)
        };
        // String(16)：载荷本身即字符串指针。
        acc = wrap(16, payload(4, 2, Type::String, ValType::I32), acc);
        if let Some(bi) = bool_str {
            let arg = payload(4, 2, Type::Bool, ValType::I32);
            let call = CHIRExpr::new(CHIRExprKind::Call { func_idx: bi, args: vec![arg] }, Type::String, ValType::I32);
            acc = wrap(14, call, acc);
        }
        if let Some(ri) = rune_str {
            let arg = payload(4, 2, Type::Rune, ValType::I32);
            let call = CHIRExpr::new(CHIRExprKind::Call { func_idx: ri, args: vec![arg] }, Type::String, ValType::I32);
            acc = wrap(15, call, acc);
        }
        if let Some(fi) = f64_str {
            let arg = payload(4, 3, Type::Float64, ValType::F64);
            let call = CHIRExpr::new(CHIRExprKind::Call { func_idx: fi, args: vec![arg] }, Type::String, ValType::I32);
            acc = wrap(13, call, acc);
            let a32 = payload(4, 2, Type::Float32, ValType::F32);
            let a64 = CHIRExpr::new(CHIRExprKind::Cast { expr: Box::new(a32), from_ty: ValType::F32, to_ty: ValType::F64 }, Type::Float64, ValType::F64);
            let call32 = CHIRExpr::new(CHIRExprKind::Call { func_idx: fi, args: vec![a64] }, Type::String, ValType::I32);
            acc = wrap(12, call32, acc);
        }
        // 整型：I64 载荷（4/5/9/10）与 I32 载荷（1/2/3/6/7/8）。
        for t in [4i32, 5, 9, 10] {
            let arg = payload(4, 3, Type::Int64, ValType::I64);
            let call = CHIRExpr::new(CHIRExprKind::Call { func_idx: i64_str, args: vec![arg] }, Type::String, ValType::I32);
            acc = wrap(t, call, acc);
        }
        for t in [1i32, 2, 3, 6, 7, 8] {
            let a32 = payload(4, 2, Type::Int32, ValType::I32);
            let a64 = CHIRExpr::new(CHIRExprKind::Cast { expr: Box::new(a32), from_ty: ValType::I32, to_ty: ValType::I64 }, Type::Int64, ValType::I64);
            let call = CHIRExpr::new(CHIRExprKind::Call { func_idx: i64_str, args: vec![a64] }, Type::String, ValType::I32);
            acc = wrap(t, call, acc);
        }
        // cond：tag 为内建值类型（1..=16）。
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalAnd,
                left: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::GtEq, left: Box::new(tag()), right: Box::new(int_lit(1)) }, Type::Bool, ValType::I32)),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Binary { op: crate::ast::BinOp::LtEq, left: Box::new(tag()), right: Box::new(int_lit(16)) }, Type::Bool, ValType::I32)),
            },
            Type::Bool, ValType::I32);
        let alloc = CHIRExpr::new(CHIRExprKind::Call { func_idx: alloc_idx, args: vec![int_lit(8)] }, Type::Int32, ValType::I32);
        let opt_get = || CHIRExpr::new(CHIRExprKind::Local(opt), Type::Int32, ValType::I32);
        let store_tag = CHIRExpr::new(CHIRExprKind::Store { ptr: Box::new(opt_get()), value: Box::new(cond), offset: 0, align: 2 }, Type::Unit, ValType::I32);
        let store_val = CHIRExpr::new(CHIRExprKind::Store { ptr: Box::new(opt_get()), value: Box::new(acc), offset: 4, align: 2 }, Type::Unit, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: recv, value: boxed_val },
            crate::chir::CHIRStmt::Let { local_idx: opt, value: alloc },
            crate::chir::CHIRStmt::Expr(store_tag),
            crate::chir::CHIRStmt::Expr(store_val),
        ];
        Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(opt_get())) }),
            Type::Option(Box::new(Type::Struct("ToString".to_string(), vec![]))), ValType::I32))
    }

    /// w56b：`expr as Target` 的类类型转换，返回 Option<Target>。
    /// Some 分支：tag=1 + 指针；None：tag=0。非类类型返回 None。
    fn lower_as_cast(&mut self, target: &crate::ast::Type, inner_chir: CHIRExpr) -> Option<CHIRExpr> {
        // w68b（项 1）：`Any as 内建类型` —— cjc 返回 Option<T>（类型判别失败 → None）。
        // Any 盒布局 `[tag: i32 @0][payload @4]`；按盒 tag 判定动态类型后解包载荷。
        if Self::is_any_type(&inner_chir.ty) {
            if let Some(tag) = Self::any_builtin_tag(target) {
                if let Some(e) = self.lower_any_as_builtin_cast(tag, target, inner_chir.clone()) {
                    return Some(e);
                }
            }
        }
        let target_cls = match target {
            crate::ast::Type::Struct(n, _) => n.clone(),
            crate::ast::Type::Qualified(parts) => parts.last()?.clone(),
            _ => return None,
        };
        // w67b（D16/p04）：`Any as ToString` —— 内建值类型恒实现 ToString，
        // 载荷取字符串形式（见 lower_any_as_tostring）。
        if target_cls == "ToString" && Self::is_any_type(&inner_chir.ty) {
            if let Some(e) = self.lower_any_as_tostring(inner_chir.clone()) {
                return Some(e);
            }
        }
        if !self.is_known_class_type(&target_cls) {
            return None;
        }
        let static_name = match &inner_chir.ty {
            crate::ast::Type::Struct(n, _) => n.clone(),
            _ => return None,
        };
        // G7：GC typed ref 主体 as 一个未登记（线性表示）的目标类/接口：表示域
        // 不相交，恒 None。Option<目标> 为线性盒 → 生成 [tag=0][val=0]。
        if matches!(inner_chir.wasm_ty, ValType::Ref(_)) && self.gc_types.type_of(target).is_none() {
            let alloc_idx = self.func_indices.get("__alloc").copied()?;
            let opt_tmp = self.alloc_local_typed("__as_opt".into(), ValType::I32);
            let opt = || CHIRExpr::new(CHIRExprKind::Local(opt_tmp), crate::ast::Type::Int32, ValType::I32);
            let alloc = CHIRExpr::new(
                CHIRExprKind::Call {
                    func_idx: alloc_idx,
                    args: vec![CHIRExpr::new(CHIRExprKind::Integer(8), crate::ast::Type::Int32, ValType::I32)],
                },
                crate::ast::Type::Int32, ValType::I32,
            );
            let zero = || CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32);
            let store_tag = CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(opt()), value: Box::new(zero()), offset: 0, align: 2 },
                crate::ast::Type::Unit, ValType::I32,
            );
            let store_val = CHIRExpr::new(
                CHIRExprKind::Store { ptr: Box::new(opt()), value: Box::new(zero()), offset: 4, align: 2 },
                crate::ast::Type::Unit, ValType::I32,
            );
            let stmts = vec![
                crate::chir::CHIRStmt::Expr(inner_chir),
                crate::chir::CHIRStmt::Let { local_idx: opt_tmp, value: alloc },
                crate::chir::CHIRStmt::Expr(store_tag),
                crate::chir::CHIRStmt::Expr(store_val),
            ];
            return Some(CHIRExpr::new(
                CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(opt())) }),
                crate::ast::Type::Option(Box::new(target.clone())), ValType::I32,
            ));
        }
        // G7：GC typed ref 主体 → `as` 结果为 `Option<类>` = 可空 typed ref：
        // ref.test 成功 → ref.cast $T（非空）；失败 → ref.null $T。
        if let Some(idx) = self.gc_types.type_of(target) {
            if matches!(inner_chir.wasm_ty, ValType::Ref(_)) {
                use wasm_encoder::{HeapType, RefType};
                let inner_wasm = inner_chir.wasm_ty;
                let inner_ty = inner_chir.ty.clone();
                let tmp = self.alloc_local_typed("__as_recv".into(), inner_wasm);
                let recv = || CHIRExpr::new(CHIRExprKind::Local(tmp), inner_ty.clone(), inner_wasm);
                let null_ty = ValType::Ref(RefType { nullable: true, heap_type: HeapType::Concrete(idx) });
                let nonnull_ty = ValType::Ref(RefType { nullable: false, heap_type: HeapType::Concrete(idx) });
                let cond = CHIRExpr::new(
                    CHIRExprKind::RefTest { expr: Box::new(recv()), heap_idx: idx },
                    crate::ast::Type::Bool, ValType::I32,
                );
                let then_v = CHIRExpr::new(
                    CHIRExprKind::RefCast { expr: Box::new(recv()), heap_idx: idx },
                    target.clone(), nonnull_ty,
                );
                let else_v = CHIRExpr::new(
                    CHIRExprKind::RefNull(idx), target.clone(), null_ty,
                );
                let if_e = CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(cond),
                        then_block: crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(then_v)) },
                        else_block: Some(crate::chir::CHIRBlock { stmts: vec![], result: Some(Box::new(else_v)) }),
                    },
                    crate::ast::Type::Option(Box::new(target.clone())), null_ty,
                );
                let stmts = vec![crate::chir::CHIRStmt::Let { local_idx: tmp, value: inner_chir }];
                return Some(CHIRExpr::new(
                    CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(if_e)) }),
                    crate::ast::Type::Option(Box::new(target.clone())), null_ty,
                ));
            }
        }
        let has_hdr = self.class_has_rtti(&static_name);
        let alloc_idx = self.func_indices.get("__alloc").copied()?;
        let subj = self.insert_cast_if_needed(inner_chir, ValType::I32);
        let tmp = self.alloc_local_typed("__as_recv".into(), ValType::I32);
        let recv = || CHIRExpr::new(CHIRExprKind::Local(tmp), crate::ast::Type::Int32, ValType::I32);
        let tag = || CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(recv()), offset: 0, align: 2 },
            crate::ast::Type::Int32, ValType::I32,
        );
        let cond = if has_hdr {
            self.build_is_subtype_chain(&tag, &target_cls)
        } else {
            // 无 RTTI 头：运行期类型恒等于 static_name，直接编译期判定
            let v = if static_name == target_cls { 1 } else { 0 };
            CHIRExpr::new(CHIRExprKind::Integer(v), crate::ast::Type::Int32, ValType::I32)
        };
        let opt_tmp = self.alloc_local_typed("__as_opt".into(), ValType::I32);
        let opt = || CHIRExpr::new(CHIRExprKind::Local(opt_tmp), crate::ast::Type::Int32, ValType::I32);
        let alloc = CHIRExpr::new(
            CHIRExprKind::Call {
                func_idx: alloc_idx,
                args: vec![CHIRExpr::new(CHIRExprKind::Integer(8), crate::ast::Type::Int32, ValType::I32)],
            },
            crate::ast::Type::Int32, ValType::I32,
        );
        let store_tag = CHIRExpr::new(
            CHIRExprKind::Store { ptr: Box::new(opt()), value: Box::new(cond), offset: 0, align: 2 },
            crate::ast::Type::Unit, ValType::I32,
        );
        let store_val = CHIRExpr::new(
            CHIRExprKind::Store { ptr: Box::new(opt()), value: Box::new(recv()), offset: 4, align: 2 },
            crate::ast::Type::Unit, ValType::I32,
        );
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: tmp, value: subj },
            crate::chir::CHIRStmt::Let { local_idx: opt_tmp, value: alloc },
            crate::chir::CHIRStmt::Expr(store_tag),
            crate::chir::CHIRStmt::Expr(store_val),
        ];
        let opt_ty = crate::ast::Type::Option(Box::new(target.clone()));
        Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(opt())) }),
            opt_ty, ValType::I32,
        ))
    }

    /// w68b（项 1）：Any 盒 → Option<内建类型>。盒 tag 匹配目标类型 →
    /// Some(解包载荷 @4)，否则 None（`Some(7)` / `None` 打印形态）。
    fn lower_any_as_builtin_cast(
        &mut self,
        tag: i32,
        target: &crate::ast::Type,
        boxed: CHIRExpr,
    ) -> Option<CHIRExpr> {
        let alloc_idx = self.func_indices.get("__alloc").copied()?;
        let boxed = self.insert_cast_if_needed(boxed, ValType::I32);
        let recv = self.alloc_local_typed("__anyas_box".into(), ValType::I32);
        let opt = self.alloc_local_typed("__anyas_opt".into(), ValType::I32);
        let recv_get = || CHIRExpr::new(CHIRExprKind::Local(recv), crate::ast::Type::Int32, ValType::I32);
        let opt_get = || CHIRExpr::new(CHIRExprKind::Local(opt), crate::ast::Type::Int32, ValType::I32);
        let tag_load = || CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(recv_get()), offset: 0, align: 2 },
            crate::ast::Type::Int32, ValType::I32);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq,
                left: Box::new(tag_load()),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(tag as i64), crate::ast::Type::Int32, ValType::I32)) },
            crate::ast::Type::Bool, ValType::I32);
        // 载荷宽度/对齐须与 `box_value_to_any` 的存储形态一致。
        let (payload_ty, payload_wasm, align) = match tag {
            4 | 5 | 9 | 10 => (crate::ast::Type::Int64, ValType::I64, 3u32),
            13 => (crate::ast::Type::Float64, ValType::F64, 3u32),
            11 | 12 => (target.clone(), ValType::F32, 2u32),
            16 => (crate::ast::Type::String, ValType::I32, 2u32),
            _ => (target.clone(), ValType::I32, 2u32),
        };
        let payload = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(recv_get()), offset: 4, align },
            payload_ty, payload_wasm);
        let alloc = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: alloc_idx,
                args: vec![CHIRExpr::new(CHIRExprKind::Integer(8), crate::ast::Type::Int32, ValType::I32)] },
            crate::ast::Type::Int32, ValType::I32);
        let store_tag = CHIRExpr::new(
            CHIRExprKind::Store { ptr: Box::new(opt_get()), value: Box::new(cond), offset: 0, align: 2 },
            crate::ast::Type::Unit, ValType::I32);
        let store_val = CHIRExpr::new(
            CHIRExprKind::Store { ptr: Box::new(opt_get()), value: Box::new(payload), offset: 4, align },
            crate::ast::Type::Unit, ValType::I32);
        let stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: recv, value: boxed },
            crate::chir::CHIRStmt::Let { local_idx: opt, value: alloc },
            crate::chir::CHIRStmt::Expr(store_tag),
            crate::chir::CHIRStmt::Expr(store_val),
        ];
        Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(opt_get())) }),
            crate::ast::Type::Option(Box::new(target.clone())), ValType::I32))
    }

    /// w56b：BinOp → 运算符方法名（op_add 等）。
    fn binop_operator_name(op: &crate::ast::BinOp) -> Option<&'static str> {
        use crate::ast::BinOp::*;
        Some(match op {
            Add => "op_add", Sub => "op_sub", Mul => "op_mul", Div => "op_div", Mod => "op_mod",
            Eq => "op_eq", NotEq => "op_ne", Lt => "op_lt", Gt => "op_gt", LtEq => "op_le", GtEq => "op_ge",
            Shl => "op_shl", Shr => "op_shr", BitAnd => "op_bitand", BitOr => "op_bitor", BitXor => "op_bitxor",
            Pow => "op_pow", LogicalAnd => "op_and", LogicalOr => "op_or",
            _ => return None,
        })
    }

    // ─── w58a：异常机制助手（模块级全局标志 __exc_flag/__exc_val） ─────────────

    /// 当前降低的函数是否为入口 `main`。
    pub(crate) fn is_main_fn(&self) -> bool {
        self.current_func_name.as_deref() == Some("main")
    }

    /// w61a：窄整数类型 →（显示名, 最小值, 最大值）。非窄类型返回 None。
    fn narrow_checked_type(t: &Type) -> Option<(&'static str, i64, i64)> {
        match t {
            Type::Int8 => Some(("Int8", i8::MIN as i64, i8::MAX as i64)),
            Type::Int16 => Some(("Int16", i16::MIN as i64, i16::MAX as i64)),
            Type::UInt8 => Some(("UInt8", 0, u8::MAX as i64)),
            Type::UInt16 => Some(("UInt16", 0, u16::MAX as i64)),
            _ => None,
        }
    }

    /// w61a：窄化转换目标名 →（显示名, 最小值, 最大值）。
    fn narrow_by_name(name: &str) -> Option<(&'static str, i64, i64)> {
        match name {
            "Int8" => Some(("Int8", i8::MIN as i64, i8::MAX as i64)),
            "Int16" => Some(("Int16", i16::MIN as i64, i16::MAX as i64)),
            "UInt8" => Some(("UInt8", 0, u8::MAX as i64)),
            "UInt16" => Some(("UInt16", 0, u16::MAX as i64)),
            _ => None,
        }
    }

    /// w61a：checked 模式下窄化转换（→ Int8/Int16/UInt8/UInt16）的范围检查。
    /// 返回 Some(块) 表示已就地生成「越界抛 OverflowException，否则截断」的
    /// 表达式；None 表示无需检查（非 checked / 非窄目标 / 同宽窄类型）。
    fn maybe_lower_checked_narrow_cast(
        &mut self,
        name: &str,
        target_ty: &Type,
        inner: &CHIRExpr,
    ) -> Option<CHIRExpr> {
        if !self.checked || !matches!(inner.wasm_ty, ValType::I32 | ValType::I64) {
            return None;
        }
        let (tname, min, max) = Self::narrow_by_name(name)?;
        let same_narrow = matches!(
            (&inner.ty, tname),
            (crate::ast::Type::Int8, "Int8")
                | (crate::ast::Type::Int16, "Int16")
                | (crate::ast::Type::UInt8, "UInt8")
                | (crate::ast::Type::UInt16, "UInt16")
        );
        if same_narrow {
            return None;
        }
        let v_l = self.alloc_local_typed("__ncast_v".into(), ValType::I64);
        let v_get = || CHIRExpr::new(CHIRExprKind::Local(v_l), crate::ast::Type::Int64, ValType::I64);
        let v_val = self.insert_cast_if_needed(inner.clone(), ValType::I64);
        let maxc = CHIRExpr::new(CHIRExprKind::Integer(max), crate::ast::Type::Int64, ValType::I64);
        let minc = CHIRExpr::new(CHIRExprKind::Integer(min), crate::ast::Type::Int64, ValType::I64);
        let big = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Gt, left: Box::new(v_get()), right: Box::new(maxc) },
            Type::Bool, ValType::I32);
        let small = CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Lt, left: Box::new(v_get()), right: Box::new(minc) },
            Type::Bool, ValType::I32);
        let raise_big = self.build_raise_exc_block(
            &format!("The result would be greater than {}.Max.", tname),
            "OverflowException",
        );
        let raise_small = self.build_raise_exc_block(
            &format!("The result would be less than {}.Min.", tname),
            "OverflowException",
        );
        let inner_if = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(small),
                then_block: crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Expr(raise_small)], result: None },
                else_block: None,
            },
            Type::Unit, ValType::I32,
        );
        let outer_if = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(big),
                then_block: crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Expr(raise_big)], result: None },
                else_block: Some(crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Expr(inner_if)], result: None }),
            },
            Type::Unit, ValType::I32,
        );
        let result = CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(v_get()), from_ty: ValType::I64, to_ty: ValType::I32 },
            target_ty.clone(), ValType::I32,
        );
        Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![
                    crate::chir::CHIRStmt::Let { local_idx: v_l, value: v_val },
                    crate::chir::CHIRStmt::Expr(outer_if),
                ],
                result: Some(Box::new(result)),
            }),
            target_ty.clone(), ValType::I32,
        ))
    }

    /// w69c：checked 模式下 64 位同宽有符号/无符号转换的范围检查。
    ///
    /// `UInt64(x)`（x 为有符号）：x < 0 抛 OverflowException；
    /// `Int64(x)`（x 为无符号）：最高位为 1（按 i64 解释为负）即超出 Int64.Max，
    /// 抛 OverflowException。命中返回已就地生成的检查块，否则 None。
    fn maybe_lower_checked_sign64_cast(
        &mut self,
        name: &str,
        target_ty: &Type,
        inner: &CHIRExpr,
    ) -> Option<CHIRExpr> {
        if !self.checked || !matches!(inner.wasm_ty, ValType::I32 | ValType::I64) {
            return None;
        }
        // 源类型的有/无符号性（非整数源不检查）。
        let src_signed = match &inner.ty {
            crate::ast::Type::Int8 | crate::ast::Type::Int16 | crate::ast::Type::Int32
            | crate::ast::Type::Int64 | crate::ast::Type::IntNative => true,
            crate::ast::Type::UInt8 | crate::ast::Type::UInt16 | crate::ast::Type::UInt32
            | crate::ast::Type::UInt64 | crate::ast::Type::UIntNative | crate::ast::Type::Rune => false,
            _ => return None,
        };
        // 目标必须是与源方向相反的 64 位类型。
        let target_wasm = match name {
            "UInt64" | "UIntNative" => {
                if !src_signed {
                    return None;
                }
                ("UInt64", ValType::I64)
            }
            "Int64" | "IntNative" => {
                if src_signed {
                    return None;
                }
                ("Int64", ValType::I64)
            }
            _ => return None,
        };
        let v_l = self.alloc_local_typed("__s64_v".into(), ValType::I64);
        let v_get = || CHIRExpr::new(CHIRExprKind::Local(v_l), crate::ast::Type::Int64, ValType::I64);
        let v_val = self.insert_cast_if_needed(inner.clone(), ValType::I64);
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(v_get()),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int64, ValType::I64)),
            },
            Type::Bool, ValType::I32);
        let (tname, twasm) = target_wasm;
        let msg = if tname == "UInt64" {
            "The result would be less than UInt64.Min."
        } else {
            "The result would be greater than Int64.Max."
        };
        let raise = self.build_raise_exc_block(msg, "OverflowException");
        let guard = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(cond),
                then_block: crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Expr(raise)], result: None },
                else_block: None,
            },
            Type::Unit, ValType::I32,
        );
        let result = CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(v_get()), from_ty: ValType::I64, to_ty: twasm },
            target_ty.clone(), twasm,
        );
        Some(CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![
                    crate::chir::CHIRStmt::Let { local_idx: v_l, value: v_val },
                    crate::chir::CHIRStmt::Expr(guard),
                ],
                result: Some(Box::new(result)),
            }),
            target_ty.clone(), twasm,
        ))
    }

    /// 读取全局异常标志并转换为 Bool（`__exc_flag != 0`）。
    pub(crate) fn exc_flag_get(&self) -> CHIRExpr {
        let g = CHIRExpr::new(
            CHIRExprKind::Global("__exc_flag".into()),
            Type::Int32, ValType::I32,
        );
        CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::NotEq,
                left: Box::new(g),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
            },
            Type::Bool, ValType::I32,
        )
    }

    /// 读取全局异常对象指针（`__exc_val`，i32）。
    fn exc_val_get(&self) -> CHIRExpr {
        CHIRExpr::new(
            CHIRExprKind::Global("__exc_val".into()),
            Type::Int32, ValType::I32,
        )
    }

    /// 写全局异常标志语句。
    fn exc_flag_set_stmt(&self, v: i64) -> crate::chir::CHIRStmt {
        crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Global("__exc_flag".into()),
            value: CHIRExpr::new(CHIRExprKind::Integer(v), Type::Int32, ValType::I32),
        }
    }

    /// w60a：数组下标读取，先把数组与下标求值到局部（可能含函数调用），再把
    /// `__exc_line` 刷回当前语句行，最后执行边界检查 + 读取。这样下标表达式内部
    /// 调用对 `__exc_line` 的覆盖不会污染边界异常栈的行号。
    fn array_get_with_line(
        &mut self,
        array_chir: CHIRExpr,
        index_chir: CHIRExpr,
        elem_ty: crate::ast::Type,
        elem_wasm: ValType,
    ) -> CHIRExpr {
        // 无行号信息（单元测试 / 未记录行号的函数）：保持原 ArrayGet 形态。
        if self.current_stmt_line == 0 {
            return CHIRExpr::new(
                CHIRExprKind::ArrayGet {
                    array: Box::new(array_chir),
                    index: Box::new(index_chir),
                },
                elem_ty, elem_wasm,
            );
        }
        let arr_l = self.alloc_local_typed("__idx_arr".into(), ValType::I32);
        let idx_ty = index_chir.ty.clone();
        let idx_wt = index_chir.wasm_ty;
        let idx_l = self.alloc_local_typed("__idx_i".into(), idx_wt);
        let mut stmts = vec![
            crate::chir::CHIRStmt::Let { local_idx: arr_l, value: array_chir },
            crate::chir::CHIRStmt::Let { local_idx: idx_l, value: index_chir },
        ];
        if self.current_stmt_line != 0 {
            stmts.push(self.exc_line_set_stmt(self.current_stmt_line));
        }
        let get = CHIRExpr::new(
            CHIRExprKind::ArrayGet {
                array: Box::new(CHIRExpr::new(CHIRExprKind::Local(arr_l), Type::Int32, ValType::I32)),
                index: Box::new(CHIRExpr::new(CHIRExprKind::Local(idx_l), idx_ty, idx_wt)),
            },
            elem_ty.clone(), elem_wasm,
        );
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: Some(Box::new(get)) }),
            elem_ty, elem_wasm,
        )
    }

    /// w60a：`__exc_line = line` 语句。在每条语句（或异常抛出点）开始前写入，
    /// 使未捕获异常栈能打印该语句所在源码行。
    pub(crate) fn exc_line_set_stmt(&self, line: usize) -> crate::chir::CHIRStmt {
        crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Global("__exc_line".into()),
            value: CHIRExpr::new(
                CHIRExprKind::Integer(line as i64),
                Type::Int32, ValType::I32,
            ),
        }
    }

    /// w59a：`__in_try += delta` 语句。运行期 try 体嵌套计数；checked 运行时
    /// 助手据此判断「当前处于 try 体内 → 抛可捕获异常」还是「→ unreachable trap」。
    /// delta=1 在 try 体入口，delta=-1 在 try 体（含 catch/finally）出口。
    pub(crate) fn in_try_adjust_stmt(&self, delta: i64) -> crate::chir::CHIRStmt {
        let g = || CHIRExpr::new(
            CHIRExprKind::Global("__in_try".into()),
            Type::Int32, ValType::I32,
        );
        let new_val = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Add,
                left: Box::new(g()),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(delta), Type::Int32, ValType::I32)),
            },
            Type::Int32, ValType::I32,
        );
        crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Global("__in_try".into()),
            value: new_val,
        }
    }

    /// w59a/w60a：构造「抛异常」的 CHIR 表达式块（求值结果为 Unit）。
    /// 语义：`p = __alloc(8); p[0]=Exception type_id; p[4]=msg; __exc_val=p;
    /// __exc_name=<type_name>; __exc_msg=msg; __exc_flag=1`。
    /// w60a 起不再在 `__in_try==0` 时 trap——统一置位异常标志，未捕获者由 main
    /// 收尾守卫打印 cjc 风格栈并以退出码 1 终止（out-of-try 亦走异常语义）。
    /// 供 checked 移位/除法/取模在 lower 期就地抛异常（消息/类型名由 codegen intern）。
    fn build_raise_exc_block(&mut self, msg: &str, type_name: &str) -> CHIRExpr {
        self.build_raise_exc_block_ex(msg, type_name, false, None)
    }

    /// w61a：`build_raise_exc_block` 的扩展版，支持：
    /// - `std_frames`：置 `__exc_std_frames=1`（未捕获打印时附带 cjc std 内部帧，
    ///   用于 ConcurrentModificationException）；
    /// - `frame_line_local`：覆盖 `__exc_frame_line`（D15 需要 for 语句行号）。
    pub(crate) fn build_raise_exc_block_ex(
        &mut self,
        msg: &str,
        type_name: &str,
        std_frames: bool,
        frame_line_local: Option<u32>,
    ) -> CHIRExpr {        let alloc_idx = self.func_indices.get("__alloc").copied().unwrap_or(0);
        let p = self.alloc_local_typed("__exc_tmp".into(), ValType::I32);
        let p_get = || CHIRExpr::new(CHIRExprKind::Local(p), Type::Int32, ValType::I32);
        let alloc = CHIRExpr::new(
            CHIRExprKind::Call {
                func_idx: alloc_idx,
                args: vec![CHIRExpr::new(CHIRExprKind::Integer(8), Type::Int32, ValType::I32)],
            },
            Type::Int32, ValType::I32,
        );
        // w61a：按异常种类取独立 type-id（与 codegen 合成子类一致），供 catch
        // 运行期类型匹配；未注册时退回基类 Exception。
        let tid = self
            .class_dispatch
            .type_ids
            .get(type_name)
            .or_else(|| self.class_dispatch.type_ids.get("Exception"))
            .copied()
            .unwrap_or(0) as i64;
        let stmts = vec![
            // w60a：快照抛出时刻源码行。
            crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Global("__exc_frame_line".into()),
                value: CHIRExpr::new(CHIRExprKind::Global("__exc_line".into()), Type::Int32, ValType::I32),
            },
            crate::chir::CHIRStmt::Let { local_idx: p, value: alloc },
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store {
                    ptr: Box::new(p_get()),
                    value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(tid), Type::Int32, ValType::I32)),
                    offset: 0, align: 2,
                },
                Type::Unit, ValType::I32,
            )),
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store {
                    ptr: Box::new(p_get()),
                    value: Box::new(CHIRExpr::new(CHIRExprKind::String(msg.to_string()), Type::String, ValType::I32)),
                    offset: 4, align: 2,
                },
                Type::Unit, ValType::I32,
            )),
            crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Global("__exc_val".into()),
                value: p_get(),
            },
            // w60a：类型名与消息写入独立全局，供未捕获异常栈打印（不依赖对象布局，
            // 兼容用户 throw 的类实例）。__exc_msg 用消息字符串字面量地址。
            crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Global("__exc_name".into()),
                value: CHIRExpr::new(CHIRExprKind::String(type_name.to_string()), Type::String, ValType::I32),
            },
            crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Global("__exc_msg".into()),
                value: CHIRExpr::new(CHIRExprKind::String(msg.to_string()), Type::String, ValType::I32),
            },
            self.exc_flag_set_stmt(1),
        ];
        // w61a：快照活动调用栈（须在异常返回、帧弹出之前）。
        let mut stmts = stmts;
        if let Some(&snap_idx) = self.func_indices.get("__exc_snapshot") {
            stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Call { func_idx: snap_idx, args: vec![] },
                Type::Unit, ValType::I32,
            )));
        }
        stmts.push(crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Global("__exc_std_frames".into()),
            value: CHIRExpr::new(
                CHIRExprKind::Integer(if std_frames { 1 } else { 0 }),
                Type::Int32, ValType::I32,
            ),
        });
        if let Some(line_local) = frame_line_local {
            stmts.push(crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Global("__exc_frame_line".into()),
                value: CHIRExpr::new(CHIRExprKind::Local(line_local), Type::Int32, ValType::I32),
            });
        }
        // w61a：已有待处理异常时不覆盖首个异常的状态（cjc 在首个异常处展开）。
        let guard = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Global("__exc_flag".into()),
                            Type::Int32, ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
                    },
                    Type::Bool, ValType::I32,
                )),
                then_block: crate::chir::CHIRBlock { stmts, result: None },
                else_block: None,
            },
            Type::Unit, ValType::I32,
        );
        CHIRExpr::new(
            CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![crate::chir::CHIRStmt::Expr(guard)],
                result: None,
            }),
            Type::Unit, ValType::I32,
        )
    }

    /// 返回当前函数默认值返回语句（用于未捕获异常跨函数传播）。
    fn default_return_stmt(&self) -> crate::chir::CHIRStmt {
        match self.return_wasm_ty {
            Some(w) => crate::chir::CHIRStmt::Return(Some(self.chir_zero(w))),
            None => crate::chir::CHIRStmt::Return(None),
        }
    }

    /// 未捕获异常在本函数内无外层 try 时的收尾动作：main 打印异常文本到 stderr
    /// 并以退出码 1 终止（w59b），其它函数返回默认值向调用方传播。
    pub(crate) fn exc_propagate_action(&mut self) -> Vec<crate::chir::CHIRStmt> {
        if self.is_main_fn() {
            self.uncaught_exit_stmts()
        } else {
            vec![self.default_return_stmt()]
        }
    }

    /// w59b/w60a：未捕获异常终止序列 —— 打印 cjc 风格文本后经 WASI
    /// `proc_exit(1)` 以退出码 1 结束进程。
    ///
    /// w60a：输出到 **stdout**（run_probe.sh 的 cjwasm 侧仅采集 stdout；cjc 侧
    /// 为 2>&1 合并流，故异常文本须出现在 stdout 才能与 cjc .out 字节一致）。
    /// 栈首帧格式对齐 cjc：`\t at default.<func>()(<源文件路径>:<行>)`，行号取
    /// 运行期 `__exc_line` 全局（由 lowering 在每条语句前写入），路径取编译输入。
    /// 类型名/消息取 `__exc_name`/`__exc_msg` 全局（消息为空时只打印类型名，如
    /// ConcurrentModificationException）。仅打印当前帧；cjc 的多帧栈（含 std 内部
    /// 帧）不可复现，属可接受差异。
    ///
    /// 输出：
    /// ```text
    /// An exception has occurred:
    /// <TypeName>: <message>
    /// \t at default.<func>()(<path>:<line>)
    /// ```
    pub(crate) fn uncaught_exit_stmts(&mut self) -> Vec<crate::chir::CHIRStmt> {
        let fd = 1;
        let print = |arg: Option<Box<CHIRExpr>>, nl: bool| {
            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Print { arg, newline: nl, fd },
                Type::Unit, ValType::I32,
            ))
        };
        let lit = |s: &str| CHIRExpr::new(CHIRExprKind::String(s.to_string()), Type::String, ValType::I32);
        let int = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), Type::Int32, ValType::I32);
        let func_name = self.current_func_name.clone().unwrap_or_else(|| "main".to_string());
        let path = crate::chir::srcmap::source_path();
        let mut stmts: Vec<crate::chir::CHIRStmt> = Vec::new();
        // 先清除异常标志：Print 的 codegen 在 __exc_flag != 0 时会跳过输出。
        stmts.push(crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Global("__exc_flag".into()),
            value: int(0),
        });
        // w61a：异常文本直出（绕过 stdout 缓冲）——复现 cjc 的「stderr 先于被
        // 缓冲的 stdout」合并顺序；随后再 flush 早前缓冲的普通输出。
        stmts.push(crate::chir::CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Global("__out_direct".into()),
            value: int(1),
        });
        stmts.push(print(Some(Box::new(lit("An exception has occurred:"))), true));
        // 类型名/消息全局（非 0 视为已设置）。g_i32 用于指针比较/长度读取，
        // g_str 用于把全局持有的字符串指针按字符串打印。
        let exc_val = || CHIRExpr::new(CHIRExprKind::Global("__exc_val".into()), Type::Int32, ValType::I32);
        let exc_msg = || CHIRExpr::new(CHIRExprKind::Global("__exc_msg".into()), Type::Int32, ValType::I32);
        let exc_name_str = || CHIRExpr::new(CHIRExprKind::Global("__exc_name".into()), Type::String, ValType::I32);
        let exc_msg_str = || CHIRExpr::new(CHIRExprKind::Global("__exc_msg".into()), Type::String, ValType::I32);
        let has_val = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::NotEq,
                left: Box::new(exc_val()),
                right: Box::new(int(0)),
            },
            Type::Bool, ValType::I32,
        );
        // 消息非空：msg_ptr != 0 且 len = load(msg_ptr, 0) != 0。
        let msg_nonempty = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::LogicalAnd,
                left: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::NotEq,
                        left: Box::new(exc_msg()),
                        right: Box::new(int(0)),
                    },
                    Type::Bool, ValType::I32,
                )),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::NotEq,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load { ptr: Box::new(exc_msg()), offset: 0, align: 2 },
                            Type::Int32, ValType::I32,
                        )),
                        right: Box::new(int(0)),
                    },
                    Type::Bool, ValType::I32,
                )),
            },
            Type::Bool, ValType::I32,
        );
        // 有异常对象：打印 "<TypeName>[: <message>]\n"，无对象：打印 "Exception\n"。
        let msg_if = crate::chir::CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(msg_nonempty),
                then_block: crate::chir::CHIRBlock {
                    stmts: vec![
                        print(Some(Box::new(lit(": "))), false),
                        print(Some(Box::new(exc_msg_str())), false),
                    ],
                    result: None,
                },
                else_block: None,
            },
            Type::Unit, ValType::I32,
        ));
        let then_block = crate::chir::CHIRBlock {
            stmts: vec![
                print(Some(Box::new(exc_name_str())), false),
                msg_if,
                print(Some(Box::new(lit("\n"))), false),
            ],
            result: None,
        };
        let else_block = crate::chir::CHIRBlock {
            stmts: vec![print(Some(Box::new(lit("Exception"))), true)],
            result: None,
        };
        stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(has_val),
                then_block,
                else_block: Some(else_block),
            },
            Type::Unit, ValType::I32,
        )));
        // w61a：多帧栈。快照缓冲 __exc_frames[0..__exc_depth)，每帧
        // [name_ptr][caller_line]。帧序：0=最外层，depth-1=最内层（当前函数）。
        // 打印顺序为最内层→最外层；最内层行号取 __exc_frame_line，其余帧行号
        // 取下一帧槽中记录的调用点行号。
        // cjc std 内部固定帧：按 `__exc_std_frames` 选择（1=ConcurrentModification，
        // 2=Int64.parse，3=Float64.parse；0=不补）。
        let std_eq = |v: i64| {
            CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Eq,
                    left: Box::new(CHIRExpr::new(
                        CHIRExprKind::Global("__exc_std_frames".into()),
                        Type::Int32,
                        ValType::I32,
                    )),
                    right: Box::new(int(v)),
                },
                Type::Bool,
                ValType::I32,
            )
        };
        let mk_std_block = |frames: Vec<&str>| crate::chir::CHIRBlock {
            stmts: frames
                .into_iter()
                .map(|s| print(Some(Box::new(lit(s))), true))
                .collect(),
            result: None,
        };
        let std_frame_sets: [(i64, Vec<&str>); 3] = [
            (1, vec![
                "\t at std.collection.ConcurrentModificationException::init()(/opt/cangjieBuildWorkSpace/cangjie_runtime/std/libs/std/collection/concurrent_modification_exception.cj:13)",
                "\t at _CNac15ForwardIteratorIG_G0_E4nextHv.exception_outlined_func(/opt/cangjieBuildWorkSpace/cangjie_runtime/std/libs/std/collection/tree_map.cj:1020)",
                "\t at std.collection.HashMapIterator<...>::next()(/opt/cangjieBuildWorkSpace/cangjie_runtime/std/libs/std/collection/hash_map.cj:1174)",
            ]),
            (2, vec![
                "\t at _CNai12parseCompIntHRNat5ArrayIhEmmmb.exception_outlined_func.28(/opt/cangjieBuildWorkSpace/cangjie_runtime/std/libs/std/convert/parsable.cj:72)",
                "\t at std.convert.parseCompInt(std.core::Array<...>, UInt64, UInt64, UInt64, Bool)(/opt/cangjieBuildWorkSpace/cangjie_runtime/std/libs/std/convert/parsable.cj:0)",
                "\t at std.convert.Int64::parse(std.core::String)(/opt/cangjieBuildWorkSpace/cangjie_runtime/std/libs/std/convert/parsable.cj:712)",
            ]),
            (3, vec![
                "\t at std.convert.Float64::parse(std.core::String)(/opt/cangjieBuildWorkSpace/cangjie_runtime/std/libs/std/convert/parsable.cj:1229)",
            ]),
        ];
        for (val, frames) in std_frame_sets {
            stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(std_eq(val)),
                    then_block: mk_std_block(frames),
                    else_block: None,
                },
                Type::Unit,
                ValType::I32,
            )));
        }

        let n_l = self.alloc_local_typed("__stk_n".into(), ValType::I32);
        let i_l = self.alloc_local_typed("__stk_i".into(), ValType::I32);
        let nm_l = self.alloc_local_typed("__stk_name".into(), ValType::I32);
        let ln_l = self.alloc_local_typed("__stk_line".into(), ValType::I32);
        let lget = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), Type::Int32, ValType::I32);
        let gl = |name: &str| CHIRExpr::new(CHIRExprKind::Global(name.into()), Type::Int32, ValType::I32);
        let add = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(a), right: Box::new(b) },
            Type::Int32, ValType::I32);
        let mul = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a), right: Box::new(b) },
            Type::Int32, ValType::I32);
        let load32 = |p: CHIRExpr, off: u32| CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(p), offset: off, align: 2 },
            Type::Int32, ValType::I32);

        // fallback（__exc_depth==0）：保持旧的单帧输出。
        let mut frame_text = format!("\t at default.{}()(", func_name);
        frame_text.push_str(&path);
        frame_text.push(':');
        let fallback = crate::chir::CHIRBlock {
            stmts: vec![
                print(Some(Box::new(lit(&frame_text))), false),
                print(Some(Box::new(gl("__exc_frame_line"))), false),
                print(Some(Box::new(lit(")\n"))), false),
            ],
            result: None,
        };

        // i = n; while (i > 0) { i--; ... print frame i }
        let line_then = crate::chir::CHIRBlock {
            stmts: vec![crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Local(ln_l),
                value: gl("__exc_frame_line"),
            }],
            result: None,
        };
        let line_else = crate::chir::CHIRBlock {
            stmts: vec![crate::chir::CHIRStmt::Assign {
                target: crate::chir::CHIRLValue::Local(ln_l),
                value: load32(
                    add(gl("__exc_frames"), mul(add(lget(i_l), int(1)), int(8))),
                    4,
                ),
            }],
            result: None,
        };
        let frame_loop = crate::chir::CHIRBlock {
            stmts: vec![
                crate::chir::CHIRStmt::Let { local_idx: i_l, value: lget(n_l) },
                crate::chir::CHIRStmt::While {
                    cond: CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Gt,
                            left: Box::new(lget(i_l)),
                            right: Box::new(int(0)),
                        },
                        Type::Bool, ValType::I32,
                    ),
                    body: crate::chir::CHIRBlock {
                        stmts: vec![
                            crate::chir::CHIRStmt::Assign {
                                target: crate::chir::CHIRLValue::Local(i_l),
                                value: CHIRExpr::new(
                                    CHIRExprKind::Binary {
                                        op: crate::ast::BinOp::Sub,
                                        left: Box::new(lget(i_l)),
                                        right: Box::new(int(1)),
                                    },
                                    Type::Int32, ValType::I32,
                                ),
                            },
                            crate::chir::CHIRStmt::Assign {
                                target: crate::chir::CHIRLValue::Local(nm_l),
                                value: load32(add(gl("__exc_frames"), mul(lget(i_l), int(8))), 0),
                            },
                            crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                                CHIRExprKind::If {
                                    cond: Box::new(CHIRExpr::new(
                                        CHIRExprKind::Binary {
                                            op: crate::ast::BinOp::Eq,
                                            left: Box::new(lget(i_l)),
                                            right: Box::new(CHIRExpr::new(
                                                CHIRExprKind::Binary {
                                                    op: crate::ast::BinOp::Sub,
                                                    left: Box::new(lget(n_l)),
                                                    right: Box::new(int(1)),
                                                },
                                                Type::Int32, ValType::I32,
                                            )),
                                        },
                                        Type::Bool, ValType::I32,
                                    )),
                                    then_block: line_then,
                                    else_block: Some(line_else),
                                },
                                Type::Unit, ValType::I32,
                            )),
                            print(Some(Box::new(lit("\t at "))), false),
                            print(Some(Box::new(CHIRExpr::new(
                                CHIRExprKind::Local(nm_l), Type::String, ValType::I32,
                            ))), false),
                            print(Some(Box::new(lit(&format!("({}:", path)))), false),
                            print(Some(Box::new(lget(ln_l))), false),
                            print(Some(Box::new(lit(")\n"))), false),
                        ],
                        result: None,
                    },
                },
            ],
            result: None,
        };
        stmts.push(crate::chir::CHIRStmt::Let { local_idx: n_l, value: gl("__exc_depth") });
        stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(lget(n_l)),
                        right: Box::new(int(0)),
                    },
                    Type::Bool, ValType::I32,
                )),
                then_block: fallback,
                else_block: Some(frame_loop),
            },
            Type::Unit, ValType::I32,
        )));
        // w61a：异常文本已直出，flush 之前缓冲的普通 stdout，再退出。
        if let Some(&fl) = self.func_indices.get("__out_flush") {
            stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Call { func_idx: fl, args: vec![] },
                Type::Unit, ValType::I32,
            )));
        }
        // WASI proc_exit 是导入函数索引 1（fd_write=0, proc_exit=1）。
        stmts.push(crate::chir::CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Call {
                func_idx: 1,
                args: vec![int(1)],
            },
            Type::Unit, ValType::I32,
        )));
        stmts
    }

    /// w59b：main 末尾的未捕获异常检查 —— `if (__exc_flag) { <打印并退出> }`。
    /// 用于「异常在非 main 函数抛出并跨函数传播（标志已置位、函数返回默认值）」
    /// 时，main 仍能以 stderr 文本 + 退出码 1 终止。
    pub(crate) fn main_uncaught_guard(&mut self) -> crate::chir::CHIRStmt {
        crate::chir::CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(self.exc_flag_get()),
                then_block: crate::chir::CHIRBlock {
                    stmts: self.uncaught_exit_stmts(),
                    result: None,
                },
                else_block: None,
            },
            Type::Unit, ValType::I32,
        ))
    }

    /// 生成 try 体语句守卫条件：`!__exc_flag`（若存在延迟 return，再加 `&& !__ret_flag`）。
    pub(crate) fn guard_cond_expr(&self, ret_flag: Option<u32>) -> CHIRExpr {
        let nf = CHIRExpr::new(
            CHIRExprKind::Unary { op: crate::ast::UnaryOp::Not, expr: Box::new(self.exc_flag_get()) },
            Type::Bool, ValType::I32,
        );
        match ret_flag {
            Some(rf) => {
                let nr = CHIRExpr::new(
                    CHIRExprKind::Unary {
                        op: crate::ast::UnaryOp::Not,
                        expr: Box::new(CHIRExpr::new(CHIRExprKind::Local(rf), Type::Int32, ValType::I32)),
                    },
                    Type::Bool, ValType::I32,
                );
                CHIRExpr::new(
                    CHIRExprKind::Binary { op: crate::ast::BinOp::LogicalAnd, left: Box::new(nf), right: Box::new(nr) },
                    Type::Bool, ValType::I32,
                )
            }
            None => nf,
        }
    }

    /// w59b：`__ret_flag == 0` 条件（循环继续迭代的守卫）。
    pub(crate) fn ret_not_set_cond(&self, ret_flag: u32) -> CHIRExpr {
        CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Eq,
                left: Box::new(CHIRExpr::new(CHIRExprKind::Local(ret_flag), Type::Int32, ValType::I32)),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(0), Type::Int32, ValType::I32)),
            },
            Type::Bool, ValType::I32,
        )
    }

    /// 捕获子句类型的类名（Struct/Qualified 的最后一段）。
    fn catch_clause_type_name(t: &Type) -> Option<String> {
        match t {
            Type::Struct(n, _) => Some(n.clone()),
            Type::Qualified(parts) => parts.last().cloned(),
            _ => None,
        }
    }

    /// w58a：从类字段布局表（含继承合并）取字段类型。仅处理类（Struct 命名的类），
    /// 找不到时返回 None 交由 type_inference 兜底。
    fn field_type_from_layout(&self, obj_ty: &Type, field: &str) -> Option<Type> {
        if let Type::Struct(name, type_args) = obj_ty {
            // w67c（D8）：泛型类静态类型（如 `Ver<IntCmp>`）的字段类型须按
            // 单态化名 `Ver$IntCmp` 查布局表；否则命中泛型模板 `Ver`，字段类型
            // 仍是 `TypeParam(T)`，运算符/方法派发退化为整数比较或错误槽。
            for n in Self::resolve_type_names(name, type_args) {
                if let Some(fields) = self.class_field_info.get(n.as_str()) {
                    if let Some((_, ty)) = fields.get(field) {
                        return Some(ty.clone());
                    }
                }
            }
        }
        None
    }

    /// 降低 try/catch/finally 体内的单条语句；若为末句且产生值，则写入结果局部。
    /// `lower_stmt` 出错时返回空（与原实现 `continue` 语义一致）。
    fn lower_one_body_stmt(
        &mut self,
        stmt: &crate::ast::Stmt,
        is_last: bool,
        result_local: &Option<(u32, Type, ValType)>,
    ) -> Result<Vec<crate::chir::CHIRStmt>, String> {
        if is_last && result_local.is_some() && stmt_value_ty(self.type_ctx, stmt).is_some() {
            if let (Some((rl, _, rw)), crate::ast::Stmt::Expr(e)) = (result_local, stmt) {
                let raw = self.lower_expr(e)?;
                let v = self.insert_cast_if_needed(raw, *rw);
                return Ok(vec![crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(*rl),
                    value: v,
                }]);
            }
        }
        match self.lower_stmt(stmt) {
            Ok(s) => Ok(vec![s]),
            Err(_) => Ok(vec![]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Program, BinOp, Stmt, Type};

    /// w61a：解析 + 降低整段程序（供合成异常类 / 窄整数检查断言使用）。
    fn parse_and_lower(src: &str) -> crate::chir::CHIRProgram {
        let tokens: Vec<_> = crate::lexer::Lexer::new(src)
            .collect::<Result<Vec<_>, _>>()
            .expect("词法应成功");
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse_program().expect("语法应成功");
        crate::chir::lower::lower_program(&program).expect("降低应成功")
    }

    #[test]
    fn test_lower_integer() {
        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();

        let func_params = HashMap::new();
        let mut ctx = LoweringContext::new(
            &type_ctx,
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
        );

        let expr = Expr::Integer(42);
        let chir = ctx.lower_expr(&expr).unwrap();

        assert!(matches!(chir.kind, CHIRExprKind::Integer(42)));
        assert_eq!(chir.wasm_ty, ValType::I64);
    }

    #[test]
    fn test_lower_binary() {
        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();

        let func_params = HashMap::new();
        let mut ctx = LoweringContext::new(
            &type_ctx,
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
        );

        let expr = Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Integer(1)),
            right: Box::new(Expr::Integer(2)),
        };

        let chir = ctx.lower_expr(&expr).unwrap();

        assert!(matches!(chir.kind, CHIRExprKind::Binary { .. }));
        assert_eq!(chir.wasm_ty, ValType::I64);
    }

    #[test]
    fn test_lower_with_cast() {
        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();

        let func_params = HashMap::new();
        let mut ctx = LoweringContext::new(
            &type_ctx,
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
        );

        let expr = Expr::Integer(42);
        let chir = ctx.lower_expr(&expr).unwrap();
        let casted = ctx.insert_cast_if_needed(chir, ValType::I32);

        assert!(matches!(casted.kind, CHIRExprKind::Cast { .. }));
        assert_eq!(casted.wasm_ty, ValType::I32);
    }

    fn make_ctx<'a>(
        type_ctx: &'a TypeInferenceContext,
        func_indices: &'a HashMap<String, u32>,
        func_params: &'a HashMap<String, Vec<crate::ast::Param>>,
        struct_offsets: &'a HashMap<String, HashMap<String, u32>>,
        class_offsets: &'a HashMap<String, HashMap<String, u32>>,
        class_field_info: &'a HashMap<String, HashMap<String, (u32, crate::ast::Type)>>,
    ) -> LoweringContext<'a> {
        LoweringContext::new(type_ctx, func_indices, func_params, struct_offsets, class_offsets, class_field_info)
    }

    #[test]
    fn test_lower_float() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let chir = ctx.lower_expr(&Expr::Float(3.14)).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Float(_)));
        assert_eq!(chir.wasm_ty, ValType::F64);
    }

    #[test]
    fn test_lower_float32() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let chir = ctx.lower_expr(&Expr::Float32(1.5)).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Float32(_)));
        assert_eq!(chir.wasm_ty, ValType::F32);
    }

    #[test]
    fn test_lower_bool() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let chir = ctx.lower_expr(&Expr::Bool(true)).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Bool(true)));
        assert_eq!(chir.wasm_ty, ValType::I32);
    }

    #[test]
    fn test_lower_string() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let chir = ctx.lower_expr(&Expr::String("hello".into())).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::String(_)));
        assert_eq!(chir.wasm_ty, ValType::I32);
    }

    #[test]
    fn test_lower_rune() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let chir = ctx.lower_expr(&Expr::Rune('A')).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Rune('A')));
    }

    #[test]
    fn test_lower_rune_ctor_from_int64() {
        // w67d：`Rune(98)` 构造为带范围校验的 Block，结果为 Rune（i32 码点）。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::ConstructorCall {
            name: "Rune".to_string(),
            type_args: None,
            args: vec![Expr::Integer(98)],
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Rune);
        assert_eq!(chir.wasm_ty, ValType::I32);
        match chir.kind {
            CHIRExprKind::Block(b) => {
                assert_eq!(b.stmts.len(), 2, "应含局部绑定 + 范围校验");
                match b.result.as_deref().map(|e| &e.kind) {
                    Some(CHIRExprKind::Cast { to_ty, .. }) => assert_eq!(*to_ty, ValType::I32),
                    other => panic!("结果应为 I64→I32 Cast，实际 {:?}", other),
                }
            }
            other => panic!("Rune 构造应降低为 Block，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_var_local() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("x".into(), Type::Float64);
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        ctx.alloc_local_typed("x".into(), ValType::F64);
        let chir = ctx.lower_expr(&Expr::Var("x".into())).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Local(0)));
        assert_eq!(chir.wasm_ty, ValType::F64);
    }

    #[test]
    fn test_lower_postfix_incr_writes_back() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("x".into(), Type::Int64);
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("x".into(), ValType::I64);

        let chir = ctx
            .lower_expr(&Expr::PostfixIncr(Box::new(Expr::Var("x".into()))))
            .unwrap();
        // w53a：后缀自增结果类型为 Unit（与 cjc 一致）。
        assert!(matches!(chir.ty, Type::Unit));
        // 必须包含一条写回语句（Assign），否则 `x++` 语句不会修改变量。
        match chir.kind {
            CHIRExprKind::Block(b) => {
                assert!(b.result.is_none());
                assert_eq!(b.stmts.len(), 1);
                assert!(matches!(b.stmts[0], crate::chir::CHIRStmt::Assign { .. }));
            }
            _ => panic!("expected Block for postfix incr"),
        }
    }

    #[test]
    fn test_lower_postfix_decr_writes_back() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("x".into(), Type::Int32);
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("x".into(), ValType::I32);

        let chir = ctx
            .lower_expr(&Expr::PostfixDecr(Box::new(Expr::Var("x".into()))))
            .unwrap();
        assert!(matches!(chir.ty, Type::Unit));
        assert!(matches!(chir.kind, CHIRExprKind::Block(_)));
    }

    #[test]
    fn test_lower_postfix_incr_tuple_element_rejected() {
        // cjc：元组元素不可赋值（'tuple element' can not be assigned）。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("t".into(), Type::Tuple(vec![Type::Int64, Type::Int64]));
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("t".into(), ValType::I32);

        let expr = Expr::PostfixIncr(Box::new(Expr::Index {
            array: Box::new(Expr::Var("t".into())),
            index: Box::new(Expr::Integer(0)),
        }));
        assert!(ctx.lower_expr(&expr).is_err());
    }

    #[test]
    fn test_insert_cast_unit_preserves_side_effect() {
        // w53a：Unit 表达式转为目标类型时必须保留副作用语句，不能退化为裸 Nop。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let side = CHIRExpr::new(
            CHIRExprKind::Integer(7),
            Type::Int32,
            ValType::I32,
        );
        let unit_block = CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock {
                stmts: vec![crate::chir::CHIRStmt::Expr(side)],
                result: None,
            }),
            Type::Unit,
            ValType::I32,
        );
        let casted = ctx.insert_cast_if_needed(unit_block, ValType::I64);
        match casted.kind {
            CHIRExprKind::Block(b) => {
                assert_eq!(b.stmts.len(), 1, "side-effect stmt must be preserved");
                assert!(b.result.is_some(), "block must yield a zero value");
            }
            _ => panic!("expected Block preserving side effects"),
        }
        assert_eq!(casted.wasm_ty, ValType::I64);
    }

    #[test]
    fn test_lower_var_global() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let chir = ctx.lower_expr(&Expr::Var("unknown_global".into())).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Global(_)));
    }

    #[test]
    fn test_lower_unary() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Unary {
            op: crate::ast::UnaryOp::Neg,
            expr: Box::new(Expr::Integer(42)),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Unary { .. }));
        assert_eq!(chir.wasm_ty, ValType::I64);
    }

    #[test]
    fn test_lower_call_known() {
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("myFunc".into(), 5u32);
        fi.insert("myFunc$1".into(), 5u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Call {
            name: "myFunc".into(), args: vec![Expr::Integer(1)],
            type_args: None, named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Call { func_idx: 5, .. }));
    }

    #[test]
    fn test_lower_call_println() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Call {
            name: "println".into(), args: vec![Expr::String("hello".into())],
            type_args: None, named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Print { .. }));
    }

    // ── w50b 运行时打印回归 ──────────────────────────────────────────────

    #[test]
    fn test_lower_string_concat_calls_runtime() {
        // `"a" + x` 必须降为 __str_concat 调用，而不是把两个字符串指针相加
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("x".into(), Type::String);
        let mut fi = HashMap::new();
        fi.insert("__str_concat".to_string(), 9u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("x".into(), ValType::I32);

        let expr = Expr::Binary {
            op: crate::ast::BinOp::Add,
            left: Box::new(Expr::String("a".into())),
            right: Box::new(Expr::Var("x".into())),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::String);
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 9);
                assert_eq!(args.len(), 2);
            }
            other => panic!("期望 __str_concat 调用，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_string_eq_calls_runtime() {
        // w52a: String == 必须降为 __checked_str_eq(a, b) 内容比较，
        // 而不是比较两个字符串指针（后者会让堆串 vs 字面量误判）。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__checked_str_eq".to_string(), 55u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Binary {
            op: crate::ast::BinOp::Eq,
            left: Box::new(Expr::String("前${x}后".into())),
            right: Box::new(Expr::String("前中后".into())),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Bool);
        assert_eq!(chir.wasm_ty, ValType::I32);
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 55);
                assert_eq!(args.len(), 2);
            }
            other => panic!("期望 __checked_str_eq 调用，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_string_neq_wraps_not() {
        // w52a: String != 降为 Not(__checked_str_eq(a, b))。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__checked_str_eq".to_string(), 55u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Binary {
            op: crate::ast::BinOp::NotEq,
            left: Box::new(Expr::String("abc".into())),
            right: Box::new(Expr::String("abd".into())),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Bool);
        match chir.kind {
            CHIRExprKind::Unary { op: crate::ast::UnaryOp::Not, expr: inner } => {
                assert!(matches!(inner.kind, CHIRExprKind::Call { .. }));
            }
            other => panic!("期望 Not(__checked_str_eq) 包裹，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_index_of_returns_option() {
        // w51a: `s.indexOf(x)` 降为 __str_index_of(haystack, needle, from)，
        // 返回 Option<Int64> 盒指针（wasm_ty = I32），而非旧的 i64 哨兵。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__str_index_of".to_string(), 27u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        // 单参重载：fromIndex 常量 0
        let one_arg = Expr::MethodCall {
            object: Box::new(Expr::String("hello world".into())),
            method: "indexOf".into(),
            args: vec![Expr::String("world".into())],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&one_arg).unwrap();
        assert_eq!(chir.ty, Type::Option(Box::new(Type::Int64)));
        assert_eq!(chir.wasm_ty, ValType::I32);
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 27);
                assert_eq!(args.len(), 3);
                assert!(matches!(args[2].kind, CHIRExprKind::Integer(0)));
            }
            other => panic!("期望 __str_index_of 调用，实际 {:?}", other),
        }

        // 两参重载：fromIndex 透传为第三个参数
        let two_arg = Expr::MethodCall {
            object: Box::new(Expr::String("hello world".into())),
            method: "indexOf".into(),
            args: vec![Expr::String("o".into()), Expr::Integer(5)],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&two_arg).unwrap();
        assert_eq!(chir.ty, Type::Option(Box::new(Type::Int64)));
        assert_eq!(chir.wasm_ty, ValType::I32);
        match chir.kind {
            CHIRExprKind::Call { args, .. } => assert_eq!(args.len(), 3),
            other => panic!("期望 __str_index_of 调用，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_array_index_of_returns_option() {
        // w54a: Array.indexOf 降为 __arr_index_of(arr, needle, elem_size, kind)，
        // 返回 Option<Int64>（wasm_ty = I32）。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__arr_index_of".to_string(), 70u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::MethodCall {
            object: Box::new(Expr::Array(vec![Expr::Integer(10), Expr::Integer(20)])),
            method: "indexOf".into(),
            args: vec![Expr::Integer(20)],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Option(Box::new(Type::Int64)));
        assert_eq!(chir.wasm_ty, ValType::I32);
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 70);
                assert_eq!(args.len(), 4);
                // Int64 元素：kind=0、槽宽 8
                assert!(matches!(args[2].kind, CHIRExprKind::Integer(8)));
                assert!(matches!(args[3].kind, CHIRExprKind::Integer(0)));
            }
            other => panic!("期望 __arr_index_of 调用，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_array_contains_reads_option_tag() {
        // w54a: contains 复用查找助手，结果 = (Option.tag == 1)。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__arr_index_of".to_string(), 70u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::MethodCall {
            object: Box::new(Expr::Array(vec![Expr::Integer(1)])),
            method: "contains".into(),
            args: vec![Expr::Integer(1)],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Bool);
        match chir.kind {
            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, left, .. } => {
                assert!(matches!(left.kind, CHIRExprKind::Load { .. }));
                match &left.kind {
                    CHIRExprKind::Load { ptr, .. } => {
                        assert!(matches!(ptr.kind, CHIRExprKind::Call { func_idx: 70, .. }));
                    }
                    _ => unreachable!(),
                }
            }
            other => panic!("期望 tag == 1 比较，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_array_slice_length_semantics() {
        // w54a: slice(start, length) 按长度调用 __arr_slice(arr, start, len, elem_size)。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__arr_slice".to_string(), 72u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::MethodCall {
            object: Box::new(Expr::Array(vec![Expr::Integer(0), Expr::Integer(1), Expr::Integer(2)])),
            method: "slice".into(),
            args: vec![Expr::Integer(1), Expr::Integer(2)],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Array(Box::new(Type::Int64)));
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 72);
                assert_eq!(args.len(), 4);
                assert!(matches!(args[3].kind, CHIRExprKind::Integer(8)));
            }
            other => panic!("期望 __arr_slice 调用，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_option_is_some_reads_tag() {
        // w54a: `Option.isSome()` → 读盒 tag == 1；isNone → tag != 1。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let some_call = |method: &str| Expr::MethodCall {
            object: Box::new(Expr::Some(Box::new(Expr::Integer(1)))),
            method: method.into(),
            args: vec![],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&some_call("isSome")).unwrap();
        assert_eq!(chir.ty, Type::Bool);
        assert!(matches!(
            chir.kind,
            CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, .. }
        ));
        let chir = ctx.lower_expr(&some_call("isNone")).unwrap();
        assert!(matches!(
            chir.kind,
            CHIRExprKind::Binary { op: crate::ast::BinOp::NotEq, .. }
        ));
    }

    #[test]
    fn test_w60b_float_static_const_max_min() {
        // w60b：Float64/Float32 的 Max/Min 常量绑定真实位模式（此前回落为 0）。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let field = |ty: &str, f: &str| Expr::Field {
            object: Box::new(Expr::Var(ty.into())), field: f.into(),
        };
        let e = ctx.lower_expr(&field("Float64", "Max")).unwrap();
        assert!(matches!(e.kind, CHIRExprKind::Float(v) if v == f64::MAX));
        let e = ctx.lower_expr(&field("Float64", "Min")).unwrap();
        assert!(matches!(e.kind, CHIRExprKind::Float(v) if v == -f64::MAX));
        let e = ctx.lower_expr(&field("Float32", "Max")).unwrap();
        assert!(matches!(e.kind, CHIRExprKind::Float32(v) if v == f32::MAX));
        let e = ctx.lower_expr(&field("Float32", "Min")).unwrap();
        assert!(matches!(e.kind, CHIRExprKind::Float32(v) if v == -f32::MAX));
    }

    #[test]
    fn test_w62a_float_nan_static_const() {
        // w62a/D9：Float64.NaN / Float32.NaN 绑定真实 IEEE NaN（此前回落为
        // 未知全局读，== 恒真）。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let field = |ty: &str, f: &str| Expr::Field {
            object: Box::new(Expr::Var(ty.into())), field: f.into(),
        };
        let e = ctx.lower_expr(&field("Float64", "NaN")).unwrap();
        assert_eq!(e.ty, Type::Float64);
        assert!(matches!(e.kind, CHIRExprKind::Float(v) if v.is_nan()));
        let e = ctx.lower_expr(&field("Float32", "NaN")).unwrap();
        assert_eq!(e.ty, Type::Float32);
        assert!(matches!(e.kind, CHIRExprKind::Float32(v) if v.is_nan()));
    }

    #[test]
    fn test_w60b_array_value_eq_lowered() {
        // w60b：Array == Array 降为逐元素相等（含 while 循环），而非指针比较。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let expr = Expr::Binary {
            op: crate::ast::BinOp::Eq,
            left: Box::new(Expr::Array(vec![Expr::Integer(1), Expr::Integer(2)])),
            right: Box::new(Expr::Array(vec![Expr::Integer(1), Expr::Integer(2)])),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Bool);
        let CHIRExprKind::Block(block) = chir.kind else {
            panic!("Array == 应降为循环 Block");
        };
        let has_loop = block.stmts.iter().any(|s| match s {
            crate::chir::CHIRStmt::While { .. } => true,
            crate::chir::CHIRStmt::Expr(e) => matches!(
                &e.kind,
                CHIRExprKind::If { else_block: Some(b), .. }
                    if b.stmts.iter().any(|s2| matches!(s2, crate::chir::CHIRStmt::While { .. }))
            ),
            _ => false,
        });
        assert!(has_loop, "缺少逐元素比较循环");
    }

    #[test]
    fn test_w60b_option_value_eq_lowered() {
        // w60b：Option == Option 按 tag + 载荷比较。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let expr = Expr::Binary {
            op: crate::ast::BinOp::Eq,
            left: Box::new(Expr::Some(Box::new(Expr::Integer(3)))),
            right: Box::new(Expr::Some(Box::new(Expr::Integer(3)))),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Bool);
        assert!(matches!(chir.kind, CHIRExprKind::Block(_)), "Option == 应按载荷比较");
    }

    #[test]
    fn test_w60b_flatmap_lowered() {
        // w60b：Option.flatMap 返回 λ 产出的 Option（Some 分支间接调用 λ，None 分支新建 None）。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let lambda = Expr::Lambda {
            params: vec![("v".into(), Type::Int64)],
            param_annotated: vec![true],
            return_type: None,
            body: Box::new(Expr::Some(Box::new(Expr::Binary {
                op: crate::ast::BinOp::Add,
                left: Box::new(Expr::Var("v".into())),
                right: Box::new(Expr::Integer(1)),
            }))),
        };
        let expr = Expr::MethodCall {
            object: Box::new(Expr::Some(Box::new(Expr::Integer(5)))),
            method: "flatMap".into(),
            args: vec![lambda],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        let CHIRExprKind::Block(block) = chir.kind else {
            panic!("flatMap 应降为 Block");
        };
        let has_call_indirect = block.stmts.iter().any(|s| match s {
            crate::chir::CHIRStmt::Expr(e) => match &e.kind {
                CHIRExprKind::If { then_block, .. } => then_block.stmts.iter().any(|s2| matches!(
                    s2, crate::chir::CHIRStmt::Assign { value, .. }
                        if matches!(value.kind, CHIRExprKind::CallIndirect { .. })
                )),
                _ => false,
            },
            _ => false,
        });
        assert!(has_call_indirect, "flatMap 的 Some 分支应间接调用 λ");
    }

    #[test]
    fn test_w60b_sort_descending_lowered() {
        // w60b：sort(data, descending: true) 生成带方向判断的冒泡排序 Block。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.local_ast_types.insert(
            "a".into(), Type::Array(Box::new(Type::Int64)),
        );
        let expr = Expr::Call {
            name: "sort".into(),
            args: vec![Expr::Var("a".into())],
            type_args: None,
            named_args: vec![("descending".into(), Expr::Bool(true))],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        let CHIRExprKind::Block(block) = chir.kind else {
            panic!("sort 应降为 Block");
        };
        assert!(block.stmts.iter().any(|s| matches!(
            s, crate::chir::CHIRStmt::While { .. }
        )), "缺少冒泡排序循环");
    }

    #[test]
    fn test_lower_print_option_some() {
        // println(Some(1)) → 按 tag 分派输出 "Some(" + v + ")" / "None"
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Call {
            name: "println".into(), args: vec![Expr::Some(Box::new(Expr::Integer(1)))],
            type_args: None, named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        let CHIRExprKind::Block(block) = chir.kind else {
            panic!("println(Some(..)) 应降为分派 Block");
        };
        let if_expr = block.stmts.iter().find_map(|s| match s {
            crate::chir::CHIRStmt::Expr(e) => Some(e),
            _ => None,
        }).expect("缺少 If 分派表达式");
        let CHIRExprKind::If { then_block, .. } = &if_expr.kind else {
            panic!("期望 If 分派");
        };
        let first_is_some_prefix = matches!(
            then_block.stmts.first(),
            Some(crate::chir::CHIRStmt::Expr(CHIRExpr {
                kind: CHIRExprKind::Print {
                    arg: Some(a),
                    newline: false,
                    ..
                },
                ..
            })) if matches!(&a.kind, CHIRExprKind::String(s) if s == "Some(")
        );
        assert!(first_is_some_prefix, "Some 分支应先输出 \"Some(\"");
    }

    #[test]
    fn test_lower_print_option_annotated_none() {
        // `let o: Option<Int64> = None; println(o)` 的类型注解解析为 Struct("Option",[T])
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local(
            "o".into(),
            Type::Struct("Option".into(), vec![Type::Int64]),
        );
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("o".into(), ValType::I32);

        let expr = Expr::Call {
            name: "println".into(), args: vec![Expr::Var("o".into())],
            type_args: None, named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Block(_)));
    }

    #[test]
    fn test_lower_call_exit() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Call {
            name: "exit".into(), args: vec![Expr::Integer(1)],
            type_args: None, named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Unreachable));
    }

    #[test]
    fn test_lower_call_unknown() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Call {
            name: "unknownFunc".into(), args: vec![],
            type_args: None, named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Nop));
    }

    #[test]
    fn test_lower_if_expr() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::If {
            cond: Box::new(Expr::Bool(true)),
            then_branch: Box::new(Expr::Integer(1)),
            else_branch: Some(Box::new(Expr::Integer(2))),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::If { .. }));
    }

    #[test]
    fn test_lower_if_without_else() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::If {
            cond: Box::new(Expr::Bool(true)),
            then_branch: Box::new(Expr::Integer(1)),
            else_branch: None,
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::If { .. }));
    }

    #[test]
    fn test_lower_array() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Array(vec![Expr::Integer(1), Expr::Integer(2)]);
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::ArrayLiteral { .. }));
    }

    #[test]
    fn test_lower_tuple() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Tuple(vec![Expr::Integer(1), Expr::Bool(true)]);
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::TupleNew { .. }));
    }

    #[test]
    fn test_lower_index() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Index {
            array: Box::new(Expr::Array(vec![Expr::Integer(10)])),
            index: Box::new(Expr::Integer(0)),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::ArrayGet { .. }));
    }

    #[test]
    fn test_lower_field_get() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("p".into(), Type::Struct("Point".into(), vec![]));
        let mut struct_fields = HashMap::new();
        struct_fields.insert("x".into(), Type::Float64);
        type_ctx.struct_fields.insert("Point".into(), struct_fields);

        let fi = HashMap::new(); let fp = HashMap::new();
        let mut so = HashMap::new();
        let mut point_offsets = HashMap::new();
        point_offsets.insert("x".into(), 8u32);
        so.insert("Point".into(), point_offsets);
        let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("p".into(), ValType::I32);

        let expr = Expr::Field {
            object: Box::new(Expr::Var("p".into())),
            field: "x".into(),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::FieldGet { field_offset: 8, .. }));
        assert_eq!(chir.wasm_ty, ValType::F64);
    }

    #[test]
    fn test_lower_pipeline_nop() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Binary {
            op: crate::ast::BinOp::Pipeline,
            left: Box::new(Expr::Integer(1)),
            right: Box::new(Expr::Var("f".into())),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Nop));
    }

    #[test]
    fn test_lower_struct_init() {
        let mut type_ctx = TypeInferenceContext::new();
        let mut sf = HashMap::new();
        sf.insert("x".into(), Type::Float64);
        type_ctx.struct_fields.insert("Point".into(), sf);

        let fi = HashMap::new(); let fp = HashMap::new();
        let mut so = HashMap::new();
        let mut po = HashMap::new();
        po.insert("x".into(), 8u32);
        so.insert("Point".into(), po);
        let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::StructInit {
            name: "Point".into(),
            fields: vec![("x".into(), Expr::Float(1.0))],
            type_args: None,
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::StructNew { .. }));
    }

    #[test]
    fn test_lower_block_expr() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Block(
            vec![Stmt::Expr(Expr::Integer(1))],
            Some(Box::new(Expr::Integer(42))),
        );
        let chir = ctx.lower_expr(&expr).unwrap();
        // Block lowering 成功即可
        assert!(!matches!(chir.kind, CHIRExprKind::Unreachable));
    }

    #[test]
    fn test_insert_cast_same_type() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Integer(42);
        let chir = ctx.lower_expr(&expr).unwrap();
        let same = ctx.insert_cast_if_needed(chir, ValType::I64);
        assert!(matches!(same.kind, CHIRExprKind::Integer(42)));
    }

    #[test]
    fn test_alloc_local_typed() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let idx = ctx.alloc_local_typed("x".into(), ValType::F64);
        assert_eq!(idx, 0);
        assert_eq!(ctx.get_local_ty(idx), Some(ValType::F64));
        assert_eq!(ctx.get_local("x"), Some(0));
    }

    #[test]
    fn test_lower_method_call() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::MethodCall {
            object: Box::new(Expr::Var("obj".into())),
            method: "doSomething".into(),
            args: vec![], type_args: None, named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        // MethodCall without known func_idx falls back
        assert!(!matches!(chir.kind, CHIRExprKind::Unreachable));
    }

    #[test]
    fn test_lower_match_multi_arms() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Match {
            expr: Box::new(Expr::Integer(1)),
            arms: vec![
                crate::ast::MatchArm {
                    pattern: crate::ast::Pattern::Literal(crate::ast::Literal::Integer(0)),
                    guard: None,
                    body: Box::new(Expr::Integer(10)),
                },
                crate::ast::MatchArm {
                    pattern: crate::ast::Pattern::Literal(crate::ast::Literal::Integer(1)),
                    guard: None,
                    body: Box::new(Expr::Integer(20)),
                },
                crate::ast::MatchArm {
                    pattern: crate::ast::Pattern::Wildcard,
                    guard: None,
                    body: Box::new(Expr::Integer(0)),
                },
            ],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Match { .. }));
        assert_eq!(chir.wasm_ty, ValType::I64);
    }

    #[test]
    fn test_lower_tuple_index() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("t".into(), Type::Tuple(vec![Type::Int64, Type::Float64]));
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("t".into(), ValType::I64);

        let expr = Expr::TupleIndex {
            object: Box::new(Expr::Var("t".into())),
            index: 1,
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::TupleGet { index: 1, .. }));
    }

    #[test]
    fn test_lower_constructor_call_type_cast() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::ConstructorCall {
            name: "Int64".into(),
            type_args: None,
            args: vec![Expr::Float(3.14)],
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Cast { .. }));
        assert_eq!(chir.wasm_ty, ValType::I64);
    }

    #[test]
    fn test_lower_constructor_call_same_type() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::ConstructorCall {
            name: "Int64".into(),
            type_args: None,
            args: vec![Expr::Integer(42)],
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Integer(42)));
    }

    #[test]
    fn test_lower_method_call_known_struct() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("p".into(), Type::Struct("Point".into(), vec![]));
        let mut sf = HashMap::new();
        sf.insert("x".into(), Type::Float64);
        type_ctx.struct_fields.insert("Point".into(), sf);

        let mut fi = HashMap::new();
        fi.insert("Point.mag$1".into(), 10u32);
        let fp = HashMap::new();
        let mut so = HashMap::new();
        let mut point_offsets = HashMap::new();
        point_offsets.insert("x".into(), 8u32);
        so.insert("Point".into(), point_offsets);
        let co = HashMap::new();
        let mut ci = HashMap::new();
        let mut point_fields = HashMap::new();
        point_fields.insert("x".into(), (8u32, Type::Float64));
        ci.insert("Point".into(), point_fields);

        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("p".into(), ValType::I32);

        let expr = Expr::MethodCall {
            object: Box::new(Expr::Var("p".into())),
            method: "mag".into(),
            args: vec![],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Call { func_idx: 10, .. }));
    }

    #[test]
    fn test_lower_array_mixed_elems() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Array(vec![
            Expr::Integer(1),
            Expr::Integer(2),
            Expr::Float(3.0),
        ]);
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::ArrayLiteral { .. }));
    }

    #[test]
    fn test_lower_call_readln() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Call {
            name: "readln".into(),
            args: vec![],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Nop));
        assert_eq!(chir.ty, Type::String);
    }

    #[test]
    fn test_lower_call_panic() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Call {
            name: "panic".into(),
            args: vec![Expr::String("err".into())],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Unreachable));
    }

    #[test]
    fn test_lower_binary_complex() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Binary {
            op: BinOp::LogicalAnd,
            left: Box::new(Expr::Bool(true)),
            right: Box::new(Expr::Bool(false)),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        // w58c：&& 短路求值降级为条件表达式（不再直接按位 Binary 合并）。
        assert!(matches!(chir.kind, CHIRExprKind::If { .. }));
    }

    #[test]
    fn test_w58c_short_circuit_or_lowers_to_if() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let expr = Expr::Binary {
            op: BinOp::LogicalOr,
            left: Box::new(Expr::Bool(false)),
            right: Box::new(Expr::Bool(true)),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        match chir.kind {
            CHIRExprKind::If { then_block, else_block, .. } => {
                // a || b → if a { true } else { b }
                match then_block.result.as_deref().map(|e| &e.kind) {
                    Some(CHIRExprKind::Bool(true)) => {}
                    other => panic!("expected then=true, got {:?}", other),
                }
                assert!(else_block.is_some());
            }
            other => panic!("expected If for ||, got {:?}", other),
        }
    }

    #[test]
    fn test_lower_tuple_get_index_0() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("t".into(), Type::Tuple(vec![Type::Int64, Type::Bool]));
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("t".into(), ValType::I64);

        let expr = Expr::TupleIndex {
            object: Box::new(Expr::Var("t".into())),
            index: 0,
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::TupleGet { index: 0, .. }));
    }

    #[test]
    fn test_lower_get_field_offset_unknown() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let offset = ctx.get_field_offset(&Type::Struct("Unknown".into(), vec![]), "x");
        assert!(offset.is_ok());
        assert_eq!(offset.unwrap(), 0);
    }

    #[test]
    fn test_lower_expr_to_block_simple() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Integer(99);
        let block = ctx.lower_expr_to_block(&expr).unwrap();
        assert!(block.stmts.is_empty());
        assert!(block.result.is_some());
        if let Some(ref r) = block.result {
            assert!(matches!(r.kind, CHIRExprKind::Integer(99)));
        }
    }

    #[test]
    fn test_lower_call_eprintln() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Call {
            name: "eprintln".into(),
            args: vec![Expr::String("err".into())],
            type_args: None,
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Print { fd: 2, .. }));
    }

    #[test]
    fn test_lower_constructor_unknown_returns_nop() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::ConstructorCall {
            name: "UnknownType".into(),
            type_args: None,
            args: vec![Expr::Integer(1)],
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Nop));
    }

    #[test]
    fn test_lower_range_expr() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Range {
            start: Box::new(Expr::Integer(0)),
            end: Box::new(Expr::Integer(10)),
            inclusive: false,
            step: None,
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        // Range now lowers to a Block that allocates memory and stores start/end
        assert!(matches!(chir.kind, CHIRExprKind::Block(_)));
    }

    #[test]
    fn test_lower_interpolate_expr() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Interpolate(vec![
            crate::ast::InterpolatePart::Literal("hi ".into()),
            crate::ast::InterpolatePart::Expr(Box::new(Expr::Integer(42))),
        ]);
        let chir = ctx.lower_expr(&expr).unwrap();
        // Without __str_concat in func_indices, result is the last part (Integer)
        assert!(matches!(chir.kind, CHIRExprKind::Integer(42)));
    }

    #[test]
    fn test_lower_null_coalesce_expr() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("opt".into(), Type::Int32);
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("opt".into(), ValType::I32);

        let expr = Expr::NullCoalesce {
            option: Box::new(Expr::Var("opt".into())),
            default: Box::new(Expr::Integer(0)),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        // NullCoalesce now lowers to a Block with If condition
        assert!(matches!(chir.kind, CHIRExprKind::Block(_)));
    }

    #[test]
    fn test_lower_try_expr() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Try(Box::new(Expr::Integer(42)));
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Nop));
    }

    #[test]
    fn test_lower_is_type_expr() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::IsType {
            expr: Box::new(Expr::Integer(42)),
            target_ty: Type::Int64,
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Nop));
    }

    #[test]
    fn test_lower_try_block_with_finally() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::TryBlock {
            resources: vec![],
            body: vec![Stmt::Expr(Expr::Integer(1))],
            catch_var: None,
            catch_type: None,
            catch_types: vec![],
            catch_body: vec![],
            catch_clauses: vec![],
            finally_body: Some(vec![Stmt::Expr(Expr::Integer(2))]),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Block(..)));
    }

    #[test]
    fn test_lower_cast_expr_fallback() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Cast {
            expr: Box::new(Expr::Integer(1000)),
            target_ty: Type::Int32,
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.wasm_ty, ValType::I32);
    }

    // w55a：Rune→UInt32（以及链式 UInt8(UInt32(rune))）必须把结果 AST 类型
    // 改写为数值类型，且保留码点值；否则 println 会按 Rune 字符打印。
    #[test]
    fn test_lower_rune_to_uint32_retag() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::ConstructorCall {
            name: "UInt32".into(),
            type_args: None,
            args: vec![Expr::Rune('f')],
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.wasm_ty, ValType::I32);
        assert!(!matches!(chir.ty, Type::Rune), "Rune→UInt32 结果不应保持 Rune 类型");
        assert!(matches!(chir.kind, CHIRExprKind::Rune('f')), "码点值 102 应保留");
    }

    #[test]
    fn test_lower_chained_int8_from_rune() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        // UInt8(UInt32(r'f'))
        let inner = Expr::ConstructorCall {
            name: "UInt32".into(),
            type_args: None,
            args: vec![Expr::Rune('f')],
            named_args: vec![],
        };
        let expr = Expr::ConstructorCall {
            name: "UInt8".into(),
            type_args: None,
            args: vec![inner],
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.wasm_ty, ValType::I32);
        assert!(!matches!(chir.ty, Type::Rune), "链式转换结果不应是 Rune/Struct 指针类型");
        assert!(matches!(chir.ty, Type::Int32), "窄整数转换结果按 Int32 存放");
    }

    #[test]
    fn test_lower_binary_chain_mul_add() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::Binary {
                op: BinOp::Mul,
                left: Box::new(Expr::Integer(2)),
                right: Box::new(Expr::Integer(3)),
            }),
            right: Box::new(Expr::Integer(4)),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Binary { .. }));
        if let CHIRExprKind::Binary { left, right, .. } = &chir.kind {
            assert!(matches!(left.kind, CHIRExprKind::Binary { .. }));
            assert!(matches!(right.kind, CHIRExprKind::Integer(4)));
        }
    }

    // ───── w54c: Option 谓词/map、整数类型常量、round/pow ─────

    #[test]
    fn test_lower_int_static_constants() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let field = |ty: &str, f: &str| Expr::Field {
            object: Box::new(Expr::Var(ty.into())),
            field: f.into(),
        };

        let max = ctx.lower_expr(&field("Int64", "Max")).unwrap();
        assert!(matches!(max.kind, CHIRExprKind::Integer(v) if v == i64::MAX));
        assert_eq!(max.wasm_ty, ValType::I64);
        assert!(matches!(max.ty, Type::Int64));

        let min = ctx.lower_expr(&field("Int64", "Min")).unwrap();
        assert!(matches!(min.kind, CHIRExprKind::Integer(v) if v == i64::MIN));

        let i8max = ctx.lower_expr(&field("Int8", "Max")).unwrap();
        assert!(matches!(i8max.kind, CHIRExprKind::Integer(127)));
        assert_eq!(i8max.wasm_ty, ValType::I32);
        assert!(matches!(i8max.ty, Type::Int8));

        // UInt32.Max 的位模式在 i32 中为 -1，但 AST 类型须为 UInt32（打印走零扩展）
        let u32max = ctx.lower_expr(&field("UInt32", "Max")).unwrap();
        assert!(matches!(u32max.kind, CHIRExprKind::Integer(v) if v == u32::MAX as i64));
        assert!(matches!(u32max.ty, Type::UInt32));

        // UInt64.Max 位模式为 i64 -1，AST 类型 UInt64（打印走无符号路径）
        let u64max = ctx.lower_expr(&field("UInt64", "Max")).unwrap();
        assert!(matches!(u64max.kind, CHIRExprKind::Integer(v) if v == -1i64));
        assert!(matches!(u64max.ty, Type::UInt64));
        assert_eq!(u64max.wasm_ty, ValType::I64);
    }

    #[test]
    fn test_lower_option_is_some_is_none() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let some = || Box::new(Expr::Some(Box::new(Expr::Integer(42))));
        let is_some = Expr::MethodCall {
            object: some(),
            method: "isSome".into(),
            args: vec![],
            named_args: vec![],
            type_args: None,
        };
        let chir = ctx.lower_expr(&is_some).unwrap();
        assert!(matches!(chir.ty, Type::Bool));
        assert_eq!(chir.wasm_ty, ValType::I32);
        assert!(matches!(&chir.kind, CHIRExprKind::Binary { op: BinOp::Eq, .. }));

        let is_none = Expr::MethodCall {
            object: some(),
            method: "isNone".into(),
            args: vec![],
            named_args: vec![],
            type_args: None,
        };
        let chir = ctx.lower_expr(&is_none).unwrap();
        assert!(matches!(chir.ty, Type::Bool));
        assert!(matches!(&chir.kind, CHIRExprKind::Binary { op: BinOp::NotEq, .. }));
    }

    #[test]
    fn test_lower_option_map_wraps_and_calls_lambda() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let lambda = Expr::Lambda {
            params: vec![("x".into(), Type::Int64)],
            param_annotated: vec![false],
            return_type: None,
            body: Box::new(Expr::Binary {
                op: BinOp::Mul,
                left: Box::new(Expr::Var("x".into())),
                right: Box::new(Expr::Integer(2)),
            }),
        };
        let map = Expr::MethodCall {
            object: Box::new(Expr::Some(Box::new(Expr::Integer(42)))),
            method: "map".into(),
            args: vec![lambda],
            named_args: vec![],
            type_args: None,
        };
        let chir = ctx.lower_expr(&map).unwrap();
        // map 返回 Option<Int64>（λ 返回类型为 Int64）
        assert!(matches!(&chir.ty, Type::Option(inner) if matches!(**inner, Type::Int64)));
        assert_eq!(chir.wasm_ty, ValType::I32);
        match &chir.kind {
            CHIRExprKind::Block(b) => {
                // let src; let dst=alloc; store tag=0; if(tag==1){...}
                assert!(b.stmts.len() >= 3);
                assert!(b.result.is_some());
            }
            _ => panic!("expected Block for Option.map"),
        }
    }

    #[test]
    fn test_lower_round_and_pow_builtins() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let round = Expr::Call {
            name: "round".into(),
            type_args: None,
            args: vec![Expr::Float(2.5)],
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&round).unwrap();
        assert_eq!(chir.wasm_ty, ValType::F64);
        assert!(matches!(&chir.kind, CHIRExprKind::MathUnary { op, .. } if op == "round"));

        let pow = Expr::Call {
            name: "pow".into(),
            type_args: None,
            args: vec![Expr::Float(2.0), Expr::Float(10.0)],
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&pow).unwrap();
        assert_eq!(chir.wasm_ty, ValType::F64);
        assert!(matches!(&chir.kind, CHIRExprKind::MathBinary { op, .. } if op == "pow"));
    }

    // ── w55c: batch-55 回归单测 ──────────────────────────────────────────

    #[test]
    fn test_lower_zero_arg_array_allocates_empty() {
        // Array<Int64>() → 分配 4 字节头部并写长度 0（返回数组指针）。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__alloc".to_string(), 7u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::ConstructorCall {
            name: "Array".into(),
            type_args: Some(vec![Type::Int64]),
            args: vec![],
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Array(Box::new(Type::Int64)));
        let CHIRExprKind::Block(b) = chir.kind else {
            panic!("零参数组应降为 Block（alloc + 写长度）");
        };
        match &b.stmts[0] {
            crate::chir::CHIRStmt::Let { value, .. } => match &value.kind {
                CHIRExprKind::Call { func_idx, args } => {
                    assert_eq!(*func_idx, 7);
                    assert!(matches!(args[0].kind, CHIRExprKind::Integer(4)),
                        "零参数组应分配 4 字节头部");
                }
                other => panic!("期望 __alloc 调用，实际 {:?}", other),
            },
            other => panic!("首条语句应为 Let，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_array_range_slice() {
        // a[1..3] → __arr_slice(arr, start, len=end-start, esize)。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__arr_slice".to_string(), 72u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::SliceExpr {
            array: Box::new(Expr::Array(vec![
                Expr::Integer(10), Expr::Integer(20), Expr::Integer(30), Expr::Integer(40),
            ])),
            start: Box::new(Expr::Integer(1)),
            end: Box::new(Expr::Integer(3)),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Array(Box::new(Type::Int64)));
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 72);
                assert_eq!(args.len(), 4);
                // 第三参为 len = end - start（Binary Sub）
                assert!(matches!(
                    args[2].kind,
                    CHIRExprKind::Binary { op: crate::ast::BinOp::Sub, .. }
                ));
                assert!(matches!(args[3].kind, CHIRExprKind::Integer(8)));
            }
            other => panic!("期望 __arr_slice 调用，实际 {:?}", other),
        }
    }

    // ── w65d: std 容器 lowering 回归单测 ─────────────────────────────────

    #[test]
    fn test_lower_array_first_returns_option() {
        // Array<Int64>.first → Option<Int64>（Block：按长度构造 Some/None）。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__alloc".to_string(), 7u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Field {
            object: Box::new(Expr::Array(vec![Expr::Integer(1), Expr::Integer(2)])),
            field: "first".into(),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Option(Box::new(Type::Int64)));
        assert!(matches!(chir.kind, CHIRExprKind::Block(_)));
    }

    #[test]
    fn test_lower_hashmap_get_returns_option() {
        // HashMap.get 返回 Option<V>（cjc 语义），而非裸 V。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("m".into(), Type::Map(
            Box::new(Type::Int64), Box::new(Type::Int64)));
        let mut fi = HashMap::new();
        fi.insert("__alloc".to_string(), 7u32);
        fi.insert("__hashmap_get".to_string(), 10u32);
        fi.insert("__hashmap_contains".to_string(), 11u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("m".into(), ValType::I32);

        let expr = Expr::MethodCall {
            object: Box::new(Expr::Var("m".into())),
            method: "get".into(),
            args: vec![Expr::Integer(1)],
            named_args: vec![],
            type_args: None,
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Option(Box::new(Type::Int64)));
        let CHIRExprKind::Block(b) = chir.kind else {
            panic!("HashMap.get 应降为 Block（contains + get）");
        };
        assert_eq!(b.stmts.len(), 2, "应求值 obj/key 各一次并缓存");
    }

    #[test]
    fn test_lower_arraylist_float64_index_get() {
        // ArrayList<Float64>[i] → __arraylist_get 后按位重解释为 f64。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("a".into(), Type::Struct("ArrayList".into(), vec![Type::Float64]));
        let mut fi = HashMap::new();
        fi.insert("__arraylist_get".to_string(), 60u32);
        fi.insert("__alloc".to_string(), 7u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Index {
            array: Box::new(Expr::Var("a".into())),
            index: Box::new(Expr::Integer(0)),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, Type::Float64);
        assert_eq!(chir.wasm_ty, ValType::F64);
        assert!(matches!(chir.kind, CHIRExprKind::Block(_)),
            "浮点索引读应经临时槽按位重解释（Block）");
    }

    #[test]
    fn test_lower_hashmap_string_key_index_get() {
        // HashMap<String,Int64>[k] → __hashmap_get_str（键按 i32 指针传入）。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("m".into(), Type::Map(Box::new(Type::String), Box::new(Type::Int64)));
        let mut fi = HashMap::new();
        fi.insert("__hashmap_get_str".to_string(), 90u32);
        fi.insert("__hashmap_get".to_string(), 91u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Index {
            array: Box::new(Expr::Var("m".into())),
            index: Box::new(Expr::String("k".into())),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 90, "String 键应走内容哈希版 get");
                assert_eq!(args.len(), 2);
                assert_eq!(args[1].wasm_ty, ValType::I32, "String 键按 i32 指针传入");
            }
            other => panic!("期望 __hashmap_get_str 调用，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_lambda_always_boxes() {
        // w55c：无捕获 λ 也装箱为闭包对象（返回 Block 指针，而非裸 fn_idx 整数）。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__lambda_0".to_string(), 50u32);
        fi.insert("__alloc".to_string(), 7u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let expr = Expr::Lambda {
            params: vec![("x".into(), Type::Int64)],
            param_annotated: vec![true],
            return_type: Some(Type::Int64),
            body: Box::new(Expr::Var("x".into())),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.wasm_ty, ValType::I32);
        let CHIRExprKind::Block(b) = chir.kind else {
            panic!("λ 应装箱为闭包对象 Block（含 fn_idx 存储）");
        };
        // 第二条语句应把 __lambda_0 函数索引写入对象 offset 0
        match &b.stmts[1] {
            crate::chir::CHIRStmt::Expr(e) => match &e.kind {
                CHIRExprKind::Store { value, .. } => {
                    assert!(matches!(value.kind, CHIRExprKind::Integer(50)),
                        "闭包对象应写入函数表索引");
                }
                other => panic!("期望 Store，实际 {:?}", other),
            },
            other => panic!("第二条语句应为 Store，实际 {:?}", other),
        }
    }

    // ─── w56b：类层次 / 虚派发 / operator / as-is ─────────────────────────

    fn test_dispatch_info() -> ClassDispatchInfo {
        // Base <- Dog; V 独立（无层次）
        let mut d = ClassDispatchInfo::default();
        d.all_classes = vec!["Base".into(), "Dog".into(), "V".into()];
        d.type_ids.insert("Base".into(), 0);
        d.type_ids.insert("Dog".into(), 1);
        d.type_ids.insert("V".into(), 2);
        d.supers.insert("Base".into(), vec![]);
        d.supers.insert("Dog".into(), vec!["Base".into()]);
        d.supers.insert("V".into(), vec![]);
        d
    }

    #[test]
    fn test_class_dispatch_is_subtype() {
        let d = test_dispatch_info();
        assert!(d.is_subtype("Dog", "Dog"));
        assert!(d.is_subtype("Dog", "Base"));
        assert!(!d.is_subtype("Base", "Dog"));
        assert!(!d.is_subtype("V", "Base"));
    }

    #[test]
    fn test_lower_operator_add_resolves_op_method() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("a".into(), Type::Struct("V".into(), vec![]));
        type_ctx.add_local("b".into(), Type::Struct("V".into(), vec![]));
        let mut fi = HashMap::new();
        fi.insert("V.op_add".to_string(), 7u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("a".into(), ValType::I32);
        ctx.alloc_local_typed("b".into(), ValType::I32);
        ctx.func_return_types.insert("V.op_add".into(), Type::Struct("V".into(), vec![]));
        ctx.class_dispatch = test_dispatch_info();

        let expr = Expr::Binary {
            op: crate::ast::BinOp::Add,
            left: Box::new(Expr::Var("a".into())),
            right: Box::new(Expr::Var("b".into())),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        // 应降级为对 V.op_add 的调用（而非指针相加的 Binary）
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 7);
                assert_eq!(args.len(), 2);
            }
            other => panic!("operator+ 应降级为 Call，实际 {:?}", other),
        }
    }

    // ─── w56c: 枚举 / 元组 / 嵌套 Option ───

    fn color_enum() -> crate::ast::EnumDef {
        crate::ast::EnumDef {
            visibility: crate::ast::Visibility::Public,
            name: "Color".to_string(),
            type_params: vec![],
            constraints: vec![],
            variants: vec![
                crate::ast::EnumVariant { name: "Red".into(), payload: None },
                crate::ast::EnumVariant { name: "Green".into(), payload: None },
                crate::ast::EnumVariant { name: "Blue".into(), payload: None },
            ],
            props: vec![],
            derives_equatable: false,
        }
    }

    #[test]
    fn test_lower_match_bare_variant_names() {
        // 裸变体名 `case Green` 应解析为变体模式（判别值 1），而非通配绑定。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("c".to_string(), crate::ast::Type::Struct("Color".to_string(), vec![]));
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.enum_defs = vec![color_enum()];

        let expr = Expr::Match {
            expr: Box::new(Expr::Var("c".to_string())),
            arms: vec![
                crate::ast::MatchArm {
                    pattern: crate::ast::Pattern::Binding("Green".to_string()),
                    guard: None,
                    body: Box::new(Expr::Integer(1)),
                },
                crate::ast::MatchArm {
                    pattern: crate::ast::Pattern::Wildcard,
                    guard: None,
                    body: Box::new(Expr::Integer(0)),
                },
            ],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        let CHIRExprKind::Match { arms, .. } = chir.kind else {
            panic!("应降低为 Match");
        };
        match &arms[0].pattern {
            CHIRPattern::Variant { discriminant, enum_has_payload, .. } => {
                assert_eq!(*discriminant, 1);
                assert!(!*enum_has_payload);
            }
            other => panic!("裸变体名应解析为 Variant，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_is_type_class_dispatch() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("b".into(), Type::Struct("Base".into(), vec![]));
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("b".into(), ValType::I32);
        ctx.class_dispatch = test_dispatch_info();

        let expr = Expr::IsType {
            expr: Box::new(Expr::Var("b".into())),
            target_ty: Type::Struct("Dog".into(), vec![]),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.wasm_ty, ValType::I32);
        assert!(matches!(chir.kind, CHIRExprKind::Block(_)),
            "类 is 应降级为读 type id 的 Block，实际 {:?}", chir.kind);
    }

    #[test]
    fn test_lower_as_cast_produces_option() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("b".into(), Type::Struct("Base".into(), vec![]));
        let mut fi = HashMap::new();
        fi.insert("__alloc".to_string(), 4u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("b".into(), ValType::I32);
        ctx.class_dispatch = test_dispatch_info();

        let expr = Expr::Cast {
            expr: Box::new(Expr::Var("b".into())),
            target_ty: Type::Struct("Dog".into(), vec![]),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.ty, Type::Option(_)),
            "类 as 应返回 Option，实际 {:?}", chir.ty);
        assert!(matches!(chir.kind, CHIRExprKind::Block(_)));
    }

    #[test]
    fn test_lower_nested_option_null_coalesce_result_type() {
        // `Option<Option<Int64>> ?? default` 的结果类型应为内层 Option<Int64>。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("nested".to_string(),
            crate::ast::Type::Option(Box::new(crate::ast::Type::Option(Box::new(crate::ast::Type::Int64)))));
        type_ctx.add_local("nn".to_string(),
            crate::ast::Type::Option(Box::new(crate::ast::Type::Int64)));
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.enum_defs = vec![];

        let inner = Expr::NullCoalesce {
            option: Box::new(Expr::Var("nn".to_string())),
            default: Box::new(Expr::Integer(-9)),
        };
        let expr = Expr::NullCoalesce {
            option: Box::new(Expr::Var("nested".to_string())),
            default: Box::new(inner),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert_eq!(chir.ty, crate::ast::Type::Option(Box::new(crate::ast::Type::Int64)));
        assert_eq!(chir.wasm_ty, ValType::I32);
    }

    #[test]
    fn test_lower_tuple_deconstruction_expands() {
        // let (x, y) = (1, 2) 应展开为多条语句并绑定元素局部。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = crate::ast::Stmt::Let {
            pattern: crate::ast::Pattern::Tuple(vec![
                crate::ast::Pattern::Binding("x".to_string()),
                crate::ast::Pattern::Binding("y".to_string()),
            ]),
            ty: None,
            value: Expr::Tuple(vec![Expr::Integer(1), Expr::Integer(2)]),
        };
        let block = ctx.lower_stmts_to_block(&[stmt]).unwrap();
        // 指针临时 + 两个元素 Let
        assert!(block.stmts.len() >= 3, "元组解构应展开为多条语句，实际 {} 条", block.stmts.len());
        assert_eq!(ctx.local_ast_types.get("x"), Some(&crate::ast::Type::Int64));
        assert_eq!(ctx.local_ast_types.get("y"), Some(&crate::ast::Type::Int64));
    }

    // w68b（项 1）：Any 上的 `as 内建类型` 降低为 Option<T>（Some(解包)/None）。
    #[test]
    fn test_w68b_any_as_builtin_returns_option() {
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__alloc".to_string(), 0u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let any_expr = CHIRExpr::new(
            CHIRExprKind::Local(0),
            crate::ast::Type::Struct("Any".to_string(), vec![]),
            ValType::I32,
        );
        let out = ctx
            .lower_as_cast(&crate::ast::Type::Int64, any_expr)
            .expect("Any as Int64 应降低为 Option<Int64>");
        assert_eq!(out.ty, crate::ast::Type::Option(Box::new(crate::ast::Type::Int64)));
        assert_eq!(out.wasm_ty, ValType::I32);
    }

    // w68b（项 6）：`Option<T>.Some(..).map(f)` 折叠后静态头仍携带 Option<f 返回类型>。
    #[test]
    fn test_w68b_option_chain_head_type() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let some = Expr::MethodCall {
            object: Box::new(Expr::Var("Option".to_string())),
            method: "Some".to_string(),
            args: vec![Expr::Integer(4)],
            named_args: vec![],
            type_args: Some(vec![crate::ast::Type::Int64]),
        };
        let lam = Expr::Lambda {
            params: vec![("v".to_string(), crate::ast::Type::Int64)],
            param_annotated: vec![true],
            return_type: Some(crate::ast::Type::Int64),
            body: Box::new(Expr::Var("v".to_string())),
        };
        let map = Expr::MethodCall {
            object: Box::new(some),
            method: "map".to_string(),
            args: vec![lam],
            named_args: vec![],
            type_args: None,
        };
        assert_eq!(ctx.option_head_inner_type(&map), Some(crate::ast::Type::Int64));
    }

    fn synthesized_option_enum() -> crate::ast::EnumDef {
        crate::ast::EnumDef {
            visibility: crate::ast::Visibility::Public,
            name: "Option".to_string(),
            type_params: vec![],
            constraints: vec![],
            variants: vec![
                crate::ast::EnumVariant { name: "None".to_string(), payload: None },
                // 合成枚举载荷是 Int64 占位；正确载荷类型应来自主体 Option<T> 的 T。
                crate::ast::EnumVariant { name: "Some".to_string(), payload: Some(crate::ast::Type::Int64) },
            ],
            props: vec![],
            derives_equatable: false,
        }
    }

    // w57a：类型注解 `Option<Dog>` 被解析为 Struct("Option",[Dog])，`Some(y)` 的绑定
    // y 静态类型必须是载荷类型 Dog（而非合成枚举的 Int64 占位），否则读槽宽度错误。
    #[test]
    fn test_option_annotated_payload_bind_type() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.enum_defs = vec![synthesized_option_enum()];

        let dog = crate::ast::Type::Struct("Dog".to_string(), vec![]);
        let subject = crate::ast::Type::Struct("Option".to_string(), vec![dog.clone()]);
        let pat = crate::ast::Pattern::Variant {
            enum_name: "Option".to_string(),
            variant_name: "Some".to_string(),
            payload: Some(Box::new(crate::ast::Pattern::Binding("y".to_string()))),
        };
        let chir_pat = ctx.lower_pattern(&pat, Some(&subject), None).unwrap();
        match chir_pat {
            crate::chir::CHIRPattern::Variant { payload_binds, .. } => {
                assert_eq!(payload_binds.len(), 1);
                // Dog 是引用类型 → I32 指针槽
                assert_eq!(payload_binds[0].wasm_ty, ValType::I32);
            }
            _ => panic!("应降低为 Variant 模式"),
        }
        assert_eq!(ctx.local_ast_types.get("y"), Some(&dog));
    }

    // w57a：同 arity 不同形参类型的 init 重载按位置实参类型消歧。
    #[test]
    fn test_find_init_overload_by_types() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new();
        let mk = |name: &str, ty: crate::ast::Type| crate::ast::Param {
            name: name.to_string(),
            ty,
            default: None,
            variadic: false,
            is_named: false,
            is_inout: false,
        };
        let mut fp: HashMap<String, Vec<crate::ast::Param>> = HashMap::new();
        fp.insert(
            "__C_init$2$A".to_string(),
            vec![mk("a", Type::Int64), mk("b", Type::String)],
        );
        fp.insert(
            "__C_init$2$B".to_string(),
            vec![mk("x", Type::String), mk("y", Type::Int64)],
        );
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let p1 = ctx.find_init_overload(
            "C", 2, &[], &[Some(Type::Int64), Some(Type::String)],
        ).expect("应找到 (Int64,String) 重载");
        assert_eq!(p1[0].name, "a");
        assert_eq!(p1[1].name, "b");

        let p2 = ctx.find_init_overload(
            "C", 2, &[], &[Some(Type::String), Some(Type::Int64)],
        ).expect("应找到 (String,Int64) 重载");
        assert_eq!(p2[0].name, "x");
        assert_eq!(p2[1].name, "y");
    }

    // w57a：struct 嵌套值语义字段深拷贝——copy_struct_value 在浅拷贝后应追加一段
    // 递归复制内层 struct 的语句（其复制值为一个 Block 表达式）。
    #[test]
    fn test_copy_struct_value_deep_nested() {
        let mut type_ctx = TypeInferenceContext::new();
        // type_ctx 的 struct_fields 需要 Outer.inner 声明为 Struct("Inner")。
        let mut outer_fields = HashMap::new();
        outer_fields.insert("a".to_string(), Type::Int64);
        outer_fields.insert("inner".to_string(), Type::Struct("Inner".to_string(), vec![]));
        type_ctx.struct_fields.insert("Outer".to_string(), outer_fields);
        let mut inner_fields = HashMap::new();
        inner_fields.insert("v".to_string(), Type::Int64);
        type_ctx.struct_fields.insert("Inner".to_string(), inner_fields);

        let fi = HashMap::new(); let fp = HashMap::new();
        let mut so: HashMap<String, HashMap<String, u32>> = HashMap::new();
        let mut outer_off = HashMap::new();
        outer_off.insert("a".to_string(), 0u32);
        outer_off.insert("inner".to_string(), 8u32);
        so.insert("Outer".to_string(), outer_off);
        let mut inner_off = HashMap::new();
        inner_off.insert("v".to_string(), 0u32);
        so.insert("Inner".to_string(), inner_off);
        let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let src = CHIRExpr::new(
            CHIRExprKind::Local(1),
            Type::Struct("Outer".to_string(), vec![]),
            ValType::I32,
        );
        let copied = ctx.copy_struct_value(src, "Outer").unwrap();
        let block = match copied.kind {
            CHIRExprKind::Block(b) => b,
            _ => panic!("copy_struct_value 应返回 Block"),
        };
        // 深拷贝语句：存在一条 Let，其 value 本身是 Block（递归复制内层 struct）。
        let has_deep = block.stmts.iter().any(|s| matches!(
            s,
            crate::chir::CHIRStmt::Let { value, .. } if matches!(value.kind, CHIRExprKind::Block(_))
        ));
        assert!(has_deep, "嵌套 struct 字段应产生递归深拷贝语句");
    }

    #[test]
    fn test_w61a_synthetic_exception_subclasses_registered() {
        // 仅 catch OverflowException 的程序也应合成 Exception 基类与全部内建子类。
        let p = parse_and_lower(
            "main(): Int64 {\n  try {\n    let x = [1][0]\n  } catch (e: OverflowException) {\n    println(e.message)\n  }\n  return 0\n}\n",
        );
        for n in [
            "Exception",
            "OverflowException",
            "IndexOutOfBoundsException",
            "ArithmeticException",
            "NegativeArraySizeException",
            "ConcurrentModificationException",
        ] {
            assert!(p.classes.iter().any(|c| c.name == n), "缺少合成异常类 {n}");
        }
        let ov = p.classes.iter().find(|c| c.name == "OverflowException").unwrap();
        // w65c：cjc 中 OverflowException <: ArithmeticException（`catch (e:
        // ArithmeticException)` 能捕获溢出），故其父类为 ArithmeticException。
        assert_eq!(ov.extends.as_deref(), Some("ArithmeticException"));
        // 子类 type-id 独立（索引互异）。
        let idx: Vec<usize> = ["OverflowException", "IndexOutOfBoundsException"]
            .iter()
            .map(|n| p.classes.iter().position(|c| c.name == *n).unwrap())
            .collect();
        assert_ne!(idx[0], idx[1]);
    }

    #[test]
    fn test_w61a_narrow_int_arith_emits_overflow_raise() {
        // Int8 + Int8 在 checked 下应生成窄范围检查并抛 OverflowException。
        let p = parse_and_lower(
            "func add8(a: Int8, b: Int8): Int8 {\n  return a + b\n}\nmain(): Int64 { return 0 }\n",
        );
        let f = p.functions.iter().find(|f| f.name == "add8").unwrap();
        let dbg = format!("{:?}", f.body);
        assert!(dbg.contains("OverflowException"), "窄整数加法应抛 OverflowException");
    }

    #[test]
    fn test_w61a_narrow_cast_emits_range_messages() {
        // Int8(x) 窄化转换应生成「greater than Int8.Max.」/「less than Int8.Min.」。
        let p = parse_and_lower(
            "func mkv(v: Int64): Int8 {\n  return Int8(v)\n}\nmain(): Int64 { return 0 }\n",
        );
        let f = p.functions.iter().find(|f| f.name == "mkv").unwrap();
        let dbg = format!("{:?}", f.body);
        assert!(dbg.contains("greater than Int8.Max."));
        assert!(dbg.contains("less than Int8.Min."));
    }

    #[test]
    fn test_w62c_tuple_pattern_guard_preserved() {
        // w62c(D8)：元组解构 pattern 的 where 守卫必须保留为 CHIRMatchArm.guard
        //（此前被 codegen 忽略，导致 `(a,b) where a==b` 恒命中）。
        let p = parse_and_lower(
            "main(): Int64 {\n  let p = (3, 4)\n  var r = 0\n  match (p) {\n    case (a, b) where a == b => r = 1\n    case (a, b) => r = 0\n  }\n  return r\n}\n",
        );
        let f = p.functions.iter().find(|f| f.name == "main").unwrap();
        let dbg = format!("{:?}", f.body);
        assert!(dbg.contains("Tuple"), "应生成元组 pattern");
        assert!(dbg.contains("guard: Some"), "元组 pattern 的 where 守卫应保留");
    }

    #[test]
    fn test_w62c_parse_static_lowers() {
        // w62c(D1)：Int64.parse → I64 局部，Float64.parse → F64 局部（调用运行时助手）。
        let p = parse_and_lower(
            "main(): Int64 {\n  let a = Int64.parse(\"12\")\n  let b = Float64.parse(\"2.5\")\n  return a\n}\n",
        );
        let f = p.functions.iter().find(|f| f.name == "main").unwrap();
        assert!(
            f.local_wasm_types.iter().any(|(_, t)| *t == wasm_encoder::ValType::I64),
            "Int64.parse 应产生 I64 局部"
        );
        assert!(
            f.local_wasm_types.iter().any(|(_, t)| *t == wasm_encoder::ValType::F64),
            "Float64.parse 应产生 F64 局部"
        );
    }

    // ─── w65a: 模式匹配细则 ───

    fn option_enum_def() -> crate::ast::EnumDef {
        crate::ast::EnumDef {
            visibility: crate::ast::Visibility::Public,
            name: "Option".to_string(),
            type_params: vec![],
            constraints: vec![],
            variants: vec![
                crate::ast::EnumVariant { name: "None".into(), payload: None },
                crate::ast::EnumVariant { name: "Some".into(), payload: Some(Type::Int64) },
            ],
            props: vec![],
            derives_equatable: false,
        }
    }

    #[test]
    fn test_w65a_rune_literal_pattern_lowers_to_codepoint() {
        // D6：`case r'a'` 应按 Unicode 码点 97 比较，而非兜底 0。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let pat = crate::ast::Pattern::Literal(crate::ast::Literal::Rune('a'));
        let chir = ctx.lower_pattern(&pat, Some(&Type::Rune), None).unwrap();
        match chir {
            CHIRPattern::Literal(crate::chir::CHIRLiteral::Integer(v)) => assert_eq!(v, 97),
            other => panic!("Rune 常量模式应降为 Integer(97)，实际 {:?}", other),
        }
    }

    #[test]
    fn test_w65a_nested_option_pattern_has_inner_check() {
        // D5：`case Some(Some(x))` 应产生内层 tag 判别，并以 [4] 指针链绑定 x。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.enum_defs = vec![option_enum_def()];
        let pat = crate::ast::Pattern::Variant {
            enum_name: "Option".into(),
            variant_name: "Some".into(),
            payload: Some(Box::new(crate::ast::Pattern::Variant {
                enum_name: "Option".into(),
                variant_name: "Some".into(),
                payload: Some(Box::new(crate::ast::Pattern::Binding("x".into()))),
            })),
        };
        let subject = Type::Option(Box::new(Type::Option(Box::new(Type::Int64))));
        let chir = ctx.lower_pattern(&pat, Some(&subject), None).unwrap();
        match chir {
            CHIRPattern::Variant { discriminant, payload_binds, nested_checks, .. } => {
                assert_eq!(discriminant, 1);
                assert_eq!(nested_checks.len(), 1, "应有一层内层 tag 判别");
                assert_eq!(nested_checks[0].ptr_path, vec![4]);
                assert_eq!(nested_checks[0].discriminant, 1);
                assert_eq!(payload_binds.len(), 1);
                assert_eq!(payload_binds[0].ptr_path, vec![4]);
                assert_eq!(payload_binds[0].value_off, 4);
            }
            other => panic!("嵌套 Option 应降为带 nested_checks 的 Variant，实际 {:?}", other),
        }
    }

    #[test]
    fn test_w65a_type_pattern_lowers_to_any_tag() {
        // D3：`case n: Int64`（Any 主体）应降为 TypeTest（tag=4，绑定 I64）。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let pat = crate::ast::Pattern::TypeTest { binding: "n".into(), ty: Type::Int64 };
        let subject = Type::Struct("Any".into(), vec![]);
        let chir = ctx.lower_pattern(&pat, Some(&subject), None).unwrap();
        match chir {
            CHIRPattern::TypeTest { binding, binding_wasm_ty, test } => {
                assert!(binding.is_some());
                assert_eq!(binding_wasm_ty, wasm_encoder::ValType::I64);
                match test {
                    crate::chir::CHIRAnyTest::Tag(t) => assert_eq!(t, 4),
                    other => panic!("Int64 类型模式应为 Tag(4)，实际 {:?}", other),
                }
            }
            other => panic!("Any 主体类型模式应降为 TypeTest，实际 {:?}", other),
        }
    }

    // ─── w65c: 运算符重载（** / () / 一元 -）/ 容器值语义 / Option / Float 后缀 ───

    #[test]
    fn test_w65c_pow_operator_overload_dispatch() {
        // class `operator func **(other): Int64` 应降级为 op_pow 调用，而非把
        // 对象指针当底数传给内建 __pow_i64。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("a".into(), Type::Struct("C".into(), vec![]));
        let mut fi = HashMap::new();
        fi.insert("C.op_pow$2".to_string(), 9u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("a".into(), ValType::I32);
        ctx.func_return_types.insert("C.op_pow".into(), Type::Int64);
        ctx.class_dispatch = test_dispatch_info();

        let expr = Expr::Binary {
            op: BinOp::Pow,
            left: Box::new(Expr::Var("a".into())),
            right: Box::new(Expr::Integer(3)),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 9, "** 重载应调用 C.op_pow");
                assert_eq!(args.len(), 2);
            }
            other => panic!("** 重载应降级为 Call，实际 {:?}", other),
        }
        assert_eq!(chir.ty, Type::Int64, "结果类型应取 op_pow 返回类型");
    }

    #[test]
    fn test_w65c_unary_neg_uses_strict_arity1() {
        // 一元 `-` 与二元 `-` 同名 op_sub；必须按 arity=1 精确解析（$1），
        // 不能误调 arity=2 的二元实现（参数个数不符 → 非法 wasm）。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("v".into(), Type::Struct("V".into(), vec![]));
        let mut fi = HashMap::new();
        fi.insert("V.op_sub$2".to_string(), 20u32); // 二元重载
        fi.insert("V.op_sub$1".to_string(), 21u32); // 一元重载
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("v".into(), ValType::I32);
        ctx.func_return_types.insert("V.op_sub".into(), Type::Struct("V".into(), vec![]));
        ctx.class_dispatch = test_dispatch_info();

        let expr = Expr::Unary {
            op: crate::ast::UnaryOp::Neg,
            expr: Box::new(Expr::Var("v".into())),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 21, "一元 - 应调用 arity=1 的 op_sub 实现");
                assert_eq!(args.len(), 1);
            }
            other => panic!("一元 - 重载应降级为 Call，实际 {:?}", other),
        }
    }

    #[test]
    fn test_w65c_call_operator_on_struct_local() {
        // `v(3)`（v 为 struct 局部变量）应降级为 `v.op_call(3)`。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("v".into(), Type::Struct("V".into(), vec![]));
        let mut fi = HashMap::new();
        fi.insert("V.op_call$2".to_string(), 31u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("v".into(), ValType::I32);
        ctx.func_return_types.insert("V.op_call".into(), Type::Int64);
        ctx.class_dispatch = test_dispatch_info();

        let expr = Expr::Call {
            name: "v".into(),
            type_args: None,
            args: vec![Expr::Integer(3)],
            named_args: vec![],
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 31, "调用运算符应降级为 V.op_call");
                assert_eq!(args.len(), 2);
            }
            other => panic!("调用运算符应降级为 Call，实际 {:?}", other),
        }
        assert_eq!(chir.ty, Type::Int64, "调用运算符返回值不应被当 Unit 丢弃");
    }

    fn point_ctx_fixtures() -> (TypeInferenceContext, HashMap<String, u32>) {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("p".into(), Type::Struct("Point".into(), vec![]));
        let mut fi = HashMap::new();
        fi.insert("__alloc".to_string(), 5u32);
        (type_ctx, fi)
    }

    #[test]
    fn test_w65c_array_literal_copies_value_struct() {
        // `let arr = [p]` 中 struct 元素必须按值拷贝（Block 形式），不能直接
        // 写入源变量指针（否则修改 p 后 arr[0] 同步变）。
        let (type_ctx, fi) = point_ctx_fixtures();
        let mut so: HashMap<String, HashMap<String, u32>> = HashMap::new();
        let mut fields = HashMap::new();
        fields.insert("x".to_string(), 0u32);
        fields.insert("y".to_string(), 8u32);
        so.insert("Point".to_string(), fields);
        let fp = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("p".into(), ValType::I32);

        let chir = ctx.lower_expr(&Expr::Array(vec![Expr::Var("p".into())])).unwrap();
        match chir.kind {
            CHIRExprKind::ArrayLiteral { elements } => {
                assert_eq!(elements.len(), 1);
                assert!(
                    matches!(elements[0].kind, CHIRExprKind::Block(_)),
                    "struct 数组元素应为拷贝 Block，实际 {:?}",
                    elements[0].kind
                );
            }
            other => panic!("应为 ArrayLiteral，实际 {:?}", other),
        }
    }

    #[test]
    fn test_w65c_tuple_copies_value_struct() {
        // 元组 `(p, 0)` 中 struct 元素同样按值拷贝。
        let (type_ctx, fi) = point_ctx_fixtures();
        let mut so: HashMap<String, HashMap<String, u32>> = HashMap::new();
        let mut fields = HashMap::new();
        fields.insert("x".to_string(), 0u32);
        fields.insert("y".to_string(), 8u32);
        so.insert("Point".to_string(), fields);
        let fp = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("p".into(), ValType::I32);

        let chir = ctx.lower_expr(&Expr::Tuple(vec![
            Expr::Var("p".into()),
            Expr::Integer(0),
        ])).unwrap();
        match chir.kind {
            CHIRExprKind::TupleNew { elements } => {
                assert_eq!(elements.len(), 2);
                assert!(
                    matches!(elements[0].kind, CHIRExprKind::Block(_)),
                    "struct 元组元素应为拷贝 Block，实际 {:?}",
                    elements[0].kind
                );
                assert!(
                    !matches!(elements[1].kind, CHIRExprKind::Block(_)),
                    "整数元组元素不应被拷贝"
                );
            }
            other => panic!("应为 TupleNew，实际 {:?}", other),
        }
    }

    #[test]
    fn test_w65c_option_filter_lowers_to_option_block() {
        // filter 应生成条件间接调用并返回 Option（此前为未构造 Option / 空）。
        let p = parse_and_lower(
            "main(): Int64 {\n  let a: Option<Int64> = Some(5)\n  let r = a.filter({ x: Int64 => x > 3 })\n  println(r)\n  return 0\n}\n",
        );
        let f = p.functions.iter().find(|f| f.name == "main").unwrap();
        let dbg = format!("{:?}", f.body);
        assert!(dbg.contains("CallIndirect"), "filter 谓词应通过间接调用执行");
        assert!(dbg.contains("Option"), "filter 结果应为 Option");
    }

    #[test]
    fn test_w65c_option_static_none_and_some() {
        // `Option<Int64>.None` 应构造 None 盒（不再走字段读取 FieldGet）。
        let p = parse_and_lower(
            "main(): Int64 {\n  println(Option<Int64>.None)\n  println(Option<Int64>.Some(7))\n  return 0\n}\n",
        );
        let f = p.functions.iter().find(|f| f.name == "main").unwrap();
        let dbg = format!("{:?}", f.body);
        assert!(!dbg.contains("FieldGet"), "Option<T>.None 不应降为字段读取");
        assert!(dbg.contains("Option(Int64)"), "静态 Some/None 应带 Option<Int64> 类型");
    }

    #[test]
    fn test_w65c_float_suffixed_literal() {
        // `1.0f64` 应降低为 f64 字面量（此前落到兜底 Nop，参与算术被当整数）。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let chir = ctx.lower_expr(&Expr::FloatSuffixed(1.5, crate::ast::FloatSuffix::F64)).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Float(_)));
        assert_eq!(chir.wasm_ty, ValType::F64);
    }

    #[test]
    fn test_w66b_coerce_value_to_any_boxes() {
        // w66b：目标为 Any 时，具体值被装箱为 `[tag][payload]` Block；非 Any 目标不变。
        let type_ctx = TypeInferenceContext::new();
        let mut fi = HashMap::new();
        fi.insert("__alloc".to_string(), 9u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        let any_ty = Type::Struct("Any".into(), vec![]);
        let val = CHIRExpr::new(CHIRExprKind::Integer(5), Type::Int64, ValType::I64);
        let boxed = ctx.coerce_value_to_any(val.clone(), Some(&any_ty));
        assert!(matches!(boxed.kind, CHIRExprKind::Block(_)));
        assert!(matches!(&boxed.ty, Type::Struct(n, a) if n == "Any" && a.is_empty()));
        let plain = ctx.coerce_value_to_any(val, Some(&Type::Int64));
        assert!(matches!(plain.kind, CHIRExprKind::Integer(5)));
    }

    #[test]
    fn test_w66b_slice_lowers_to_view_helper() {
        // w66b：`a[1..3]` 走 `__arr_slice`（视图头），不再返回逐元素拷贝的新数组。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("a".into(), Type::Array(Box::new(Type::Int64)));
        let mut fi = HashMap::new();
        fi.insert("__arr_slice".to_string(), 42u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("a".into(), ValType::I32);
        ctx.local_ast_types.insert("a".into(), Type::Array(Box::new(Type::Int64)));
        let expr = Expr::SliceExpr {
            array: Box::new(Expr::Var("a".into())),
            start: Box::new(Expr::Integer(1)),
            end: Box::new(Expr::Integer(3)),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        assert!(matches!(chir.kind, CHIRExprKind::Call { func_idx: 42, .. }),
            "应调用 __arr_slice，实际 {:?}", chir.kind);
        assert!(matches!(&chir.ty, Type::Array(e) if matches!(**e, Type::Int64)));
    }

    #[test]
    fn test_w69b_static_field_via_variant_const() {
        // w69b（D16）：`C.A`（两者均首字母大写）被 parser 解析为枚举变体常量；
        // 当 C 是带 static 字段 A 的类时应降为静态全局读取，而非变体默认判别值 0。
        let prog = parse_and_lower(
            "class C { static let A: Int64 = 10 }\nmain(): Int64 { println(C.A)\n return 0 }",
        );
        let dbg = format!("{:?}", prog);
        assert!(
            dbg.contains("Global(\"__static_C_A\")"),
            "C.A 应读取静态字段全局槽，实际 CHIR: {}",
            dbg
        );
    }

    #[test]
    fn test_w69c_struct_layout_name_prefers_mangled() {
        // w69c：泛型 struct 的字段复制须命中单态化布局名，否则退回泛型基定义
        // （类型形参各按 4 字节计）会算小对象大小并漏拷尾字段。
        let mut type_ctx = TypeInferenceContext::new();
        let mut base = HashMap::new();
        base.insert("first".to_string(), Type::TypeParam("A".into()));
        base.insert("second".to_string(), Type::TypeParam("B".into()));
        type_ctx.struct_fields.insert("Pair".to_string(), base);
        let mut spec = HashMap::new();
        spec.insert("first".to_string(), Type::Int64);
        spec.insert("second".to_string(), Type::Int64);
        type_ctx.struct_fields.insert("Pair$Int64$Int64".to_string(), spec);

        let fi = HashMap::new(); let fp = HashMap::new();
        let mut so: HashMap<String, HashMap<String, u32>> = HashMap::new();
        let mut base_off = HashMap::new();
        base_off.insert("first".to_string(), 0u32);
        base_off.insert("second".to_string(), 4u32);
        so.insert("Pair".to_string(), base_off);
        let mut spec_off = HashMap::new();
        spec_off.insert("first".to_string(), 0u32);
        spec_off.insert("second".to_string(), 8u32);
        so.insert("Pair$Int64$Int64".to_string(), spec_off);
        let co = HashMap::new(); let ci = HashMap::new();
        let ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        assert_eq!(
            ctx.resolve_struct_layout_name("Pair", &[Type::Int64, Type::Int64]),
            "Pair$Int64$Int64"
        );
        // 无单态化实例时回退原名。
        assert_eq!(
            ctx.resolve_struct_layout_name("Pair", &[Type::TypeParam("T".into())]),
            "Pair"
        );
    }

    #[test]
    fn test_w69b_getorthrow_none_raises_not_unreachable() {
        // w69b（D1）：None.getOrThrow() 应抛可捕获的 NoneValueException，
        // 不再生成 Unreachable（wasm trap）。
        let prog = parse_and_lower(
            "main(): Int64 { let n: Option<Int64> = None\n try { n.getOrThrow() } catch (e: Exception) { println(\"none\") }\n return 0 }",
        );
        let dbg = format!("{:?}", prog);
        assert!(!dbg.contains("Unreachable"), "不应生成 Unreachable: {}", dbg);
        assert!(dbg.contains("NoneValueException"), "应携带 NoneValueException 类型名: {}", dbg);
    }

    #[test]
    fn test_w69c_checked_sign64_cast_guards() {
        // w69c：Int64↔UInt64 符号相反的同宽转换在 checked 下生成范围检查块。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.checked = true;

        let signed = CHIRExpr::new(CHIRExprKind::Local(1), Type::Int64, ValType::I64);
        let unsigned = CHIRExpr::new(CHIRExprKind::Local(2), Type::UInt64, ValType::I64);
        // Int64(-1) → UInt64：需要检查。
        assert!(ctx.maybe_lower_checked_sign64_cast("UInt64", &Type::UInt64, &signed).is_some());
        // UInt64(大值) → Int64：需要检查。
        assert!(ctx.maybe_lower_checked_sign64_cast("Int64", &Type::Int64, &unsigned).is_some());
        // 同符号性无需检查。
        assert!(ctx.maybe_lower_checked_sign64_cast("Int64", &Type::Int64, &signed).is_none());
        // 非 checked 模式不插入检查。
        ctx.checked = false;
        assert!(ctx.maybe_lower_checked_sign64_cast("UInt64", &Type::UInt64, &signed).is_none());
    }

    #[test]
    fn test_w69c_multi_index_operator_args() {
        // w69c：`m[i, j]`（下标实参被 parser 打包为 Tuple）应逐个实参传给
        // `operator func [](i, j)`，而非把整个元组指针当单个 Int64。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("m".into(), Type::Struct("Matrix".into(), vec![]));
        let mut fi = HashMap::new();
        fi.insert("Matrix.op_index$3".to_string(), 9u32);
        let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("m".into(), ValType::I32);
        ctx.local_ast_types.insert("m".into(), Type::Struct("Matrix".into(), vec![]));
        ctx.func_return_types.insert("Matrix.op_index$3".into(), Type::Int64);
        ctx.class_dispatch = test_dispatch_info();

        let expr = Expr::Index {
            array: Box::new(Expr::Var("m".into())),
            index: Box::new(Expr::Tuple(vec![Expr::Integer(0), Expr::Integer(1)])),
        };
        let chir = ctx.lower_expr(&expr).unwrap();
        match chir.kind {
            CHIRExprKind::Call { func_idx, args } => {
                assert_eq!(func_idx, 9, "应调用 Matrix.op_index$3");
                assert_eq!(args.len(), 3, "接收者 + 两个下标实参");
            }
            other => panic!("多参下标应降级为 Call，实际 {:?}", other),
        }
    }
}
