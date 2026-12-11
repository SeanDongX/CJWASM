mod type_;

pub use type_::{FloatSuffix, IntSuffix, Type};

/// 一元运算符
#[derive(Debug, Clone, PartialEq)]
pub enum UnaryOp {
    Not,     // !
    Neg,     // - 负号
    BitNot,  // ~ 按位取反
}

/// 二元运算符 (与 cjc release/1.0 对齐, 移除 >>>)
#[derive(Debug, Clone, PartialEq)]
pub enum BinOp {
    Add,    // +
    Sub,    // -
    Mul,    // *
    Div,    // /
    Mod,    // %
    Eq,     // ==
    NotEq,  // !=
    Lt,     // <
    Gt,     // >
    LtEq,   // <=
    GtEq,   // >=
    LogicalAnd,  // &&
    LogicalOr,   // ||
    Pow,         // ** 幂运算
    BitAnd,      // &
    BitOr,       // |
    BitXor,      // ^
    Shl,         // <<
    Shr,         // >>
    NotIn,       // !in (集合不包含)
    Pipeline,    // |> 管道：left |> right 表示 right(left)
}

/// 字符串插值的部分
#[derive(Debug, Clone)]
pub enum InterpolatePart {
    /// 字面量文本
    Literal(String),
    /// 插值表达式
    Expr(Box<Expr>),
}

/// w58a：单个 catch 子句（catch (var: T1 | T2) { body }）。
#[derive(Debug, Clone)]
pub struct CatchClause {
    /// 捕获变量名（`catch (_: T)` 为 None）。
    pub var: Option<String>,
    /// 该子句接受的全部异常类型（`catch (e: E1 | E2)` 按声明顺序）。
    pub types: Vec<Type>,
    /// 捕获处理体。
    pub body: Vec<Stmt>,
}

/// 表达式
#[derive(Debug, Clone)]
pub enum Expr {
    /// 整数字面量
    Integer(i64),
    /// 带显式类型后缀的整数字面量（如 `1u8`、`1i64`）。
    ///
    /// 语义分析据此判定字面量的具体整型（用于混合后缀运算检测、窄类型
    /// 声明/返回类型匹配）；代码生成与 [`Expr::Integer`] 完全等价。
    IntegerSuffixed(i64, IntSuffix),
    /// 十进制整数字面量，其数值超出 `i64` 可表示范围（但不超过 `u64`）。
    ///
    /// 词法器在回绕为 `i64` 前保留原始无符号值（`u64`）与显式后缀，供语义
    /// 分析在“可确定为有符号 64 位上下文”时报错（2.1.1(9)）；若无上下文，
    /// 按默认 `Int64` 处理。代码生成取回绕位模式（`value as i64`）。
    IntegerOverflow(u64, Option<IntSuffix>),
    /// 浮点数字面量 (Float64)
    Float(f64),
    /// Float32 字面量 (后缀 f)
    Float32(f32),
    /// 带显式浮点后缀的字面量（`f16` / `f64`；`f32` 走 [`Expr::Float32`]）。
    ///
    /// 保留后缀以便语义分析判定 f16/f32/f64 互斥（2.1.1.2(5)）；代码生成
    /// 依据后缀发出 f32 或 f64 常量。
    FloatSuffixed(f64, FloatSuffix),
    /// 布尔字面量
    Bool(bool),
    /// Rune 字面量 (Unicode code point, cjc: Rune)
    Rune(char),
    /// 字符串字面量
    String(String),
    /// 字符串插值 "Hello, ${name}!"
    /// 各部分依次为字面量文本或表达式
    Interpolate(Vec<InterpolatePart>),
    /// quote(...) 表达式（14.1）：结果类型为 Tokens。
    ///
    /// 流水线在词法前把 quote 内容替换为 `quote(__Q__(interp, ...))`，解析器
    /// 仅保留其中的代码插值表达式（14.1.1）用于类型检查：
    /// - 插值表达式须实现 `ToTokens`（14.1.1(6)）；
    /// - `quote(x)` 的结果为 Tokens，只支持与 Tokens 相加（14.1.2(4)）。
    /// 直接解析未经流水线转换的源码（单元测试等）时 `interpolations` 为空。
    Quote {
        /// `$ident` / `$(expr)` 插值内的表达式，按出现顺序。
        interpolations: Vec<Expr>,
    },
    /// 变量引用
    Var(String),
    /// C 互操作：按引用传递实参 `inout x`（13.1.2.3）。
    ///
    /// 仅出现在 CFunc/foreign/@C 函数调用实参位置。语义上等价于内部表达式
    /// （按值传递，C 侧经指针修改内存后由调用方读回）；保留该包装以便语义
    /// 分析判定 inout 修饰符是否合法（13.1.2.3(3)、13.1.3.4(4)/(6)/(8)）。
    Inout(Box<Expr>),
    /// 泛型函数名带显式类型实参、但**未调用**时作为值引用（如 `let g = identity<Int64>`）。
    ///
    /// 4.2(8)/(9)：泛型函数名只有在给出全部类型实参时才可作为表达式（闭包值）；
    /// 不带类型实参的裸泛型函数名不是合法表达式。解析器原本把该形态折叠为
    /// [`Expr::Var`]，导致两者无法区分；此变体保留类型实参，使语义分析可以
    /// (a) 放行带类型实参的函数值引用，(b) 拒绝裸泛型函数名，(c) 对类型实参做
    /// 作用域检查（如 `generic<T>` 中 `T` 越界）。
    ///
    /// 代码生成与 [`Expr::Var`] 等价（当前以函数值占位处理）。
    GenericFunctionRef {
        name: String,
        type_args: Vec<Type>,
    },
    /// 一元运算 (! 等)
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    /// 二元运算
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// 函数调用 (可选显式类型实参，如 identity<Int64>(42))
    Call {
        name: String,
        type_args: Option<Vec<Type>>,
        args: Vec<Expr>,
        /// P2.9: 命名参数 name!: value
        named_args: Vec<(String, Expr)>,
    },
    /// 方法调用 (obj.method(args) 或 obj.method<T>(args))
    MethodCall {
        object: Box<Expr>,
        method: String,
        args: Vec<Expr>,
        /// P2.9: 命名参数
        named_args: Vec<(String, Expr)>,
        /// 泛型类型参数 (如 obj.method<T, U>(args))
        type_args: Option<Vec<Type>>,
        /// w90b(D3)：是否为可选链方法调用 `obj?.method(args)`。为 true 时
        /// sema 要求接收者为 Option 类型（cjc：cannot use optional chaining on
        /// non-optional value）。运行期语义与普通方法调用一致（Option 以可空
        /// 指针表示），故 lowering/codegen 忽略此标志。
        optional: bool,
    },
    /// super 调用：super.method(args) 或 super(args) 调用父类
    SuperCall {
        method: String,
        args: Vec<Expr>,
        /// P2.9: 命名参数
        named_args: Vec<(String, Expr)>,
    },
    /// super 字段访问：super.field
    SuperFieldAccess {
        field: String,
    },
    /// if 表达式
    If {
        cond: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Option<Box<Expr>>,
    },
    /// if-let 表达式：若 pattern 匹配 expr 则求值 then_branch，否则 else_branch
    IfLet {
        pattern: Pattern,
        expr: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Option<Box<Expr>>,
    },
    /// 代码块
    Block(Vec<Stmt>, Option<Box<Expr>>),
    /// 元组字面量 (a, b, c)
    Tuple(Vec<Expr>),
    /// 元组索引访问 tuple.0, tuple.1
    TupleIndex {
        object: Box<Expr>,
        index: u32,
        /// w126a：是否来自源码显式 `tuple.N` 写法。cjc 1.0.5 把 `.0` 视作字面量
        /// 并在解析期拒收（"expected ';' or '<NL>', found literal '.0'"）；
        /// 本字段仅用于 sema 拒收源码写法，解析器内部为元组解构生成的下标
        /// 置 false（这些是合法展开，不能误拒）。cjc 的元组下标语法为 `t[0]`。
        from_source: bool,
    },
    /// 数组字面量 [1, 2, 3]
    Array(Vec<Expr>),
    /// 数组访问 arr[index]
    Index {
        array: Box<Expr>,
        index: Box<Expr>,
    },
    /// 结构体实例化 Point { x: 1, y: 2 } 或 Pair<Int64,String> { first: 1, second: "hi" }
    StructInit {
        name: String,
        type_args: Option<Vec<Type>>,
        fields: Vec<(String, Expr)>,
    },
    /// 构造函数调用 Point(1, 2) 或 Pair<Int64,String>(1, "hi")，在 codegen 中转换为 StructInit
    ConstructorCall {
        name: String,
        type_args: Option<Vec<Type>>,
        args: Vec<Expr>,
        /// P2.9: 命名参数
        named_args: Vec<(String, Expr)>,
    },
    /// 字段访问 point.x
    Field {
        object: Box<Expr>,
        field: String,
    },
    /// 范围表达式 0..10 或 0..=10，可选步长 : step
    Range {
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,  // true 表示 ..=
        step: Option<Box<Expr>>,  // P2.6: for-in 带步长 `0..=10 : 2`
    },
    /// 枚举变体构造 Color.Red 或 Result.Ok(42)（无关联值时值为 i32 判别式，有关联值为堆指针）
    VariantConst {
        enum_name: String,
        variant_name: String,
        /// 关联值，如 Ok(42) 的 42
        arg: Option<Box<Expr>>,
        /// w60c：显式类型实参（`Box2<Int64>.Has(3)` 的 `[Int64]`）。用于语义阶段
        /// 判定类型实参是否已显式给出（2.1.11.2(3)），以及单态化时收集枚举实例。
        type_args: Option<Vec<Type>>,
    },
    /// match 表达式
    Match {
        expr: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    /// 类型转换 expr as Type
    Cast {
        expr: Box<Expr>,
        target_ty: Type,
    },
    /// Lambda 表达式 (x: Int64) -> Int64 { x * 2 } 或 { x: Int64 => x * 2 }
    Lambda {
        params: Vec<(String, Type)>,
        /// 与 `params` 一一对应：`true` 表示该形参在源码中写了类型注解。
        /// 未注解形参的 `Type` 只是占位（Int64/Float64），实际类型必须由上下文
        /// 函数类型推断；无上下文的未注解形参在语义分析阶段报错（5.5(9)/(10)）。
        param_annotated: Vec<bool>,
        return_type: Option<Type>,
        body: Box<Expr>,
        /// w120a：该 λ 在源码中被一对**冗余括号**包裹（如 `({ => ... })()`）。
        /// cjc 1.0.5 把「括号包裹的 λ 直接调用」视为非直接调用：捕获可变变量的
        /// 此类 λ 仍拒收（`lambda capturing mutable variables needs to be called
        /// directly`）。parser 折叠括号后需保留该信息供 sema 判定。
        parenthesized: bool,
    },
    /// Some(value) 表达式
    Some(Box<Expr>),
    /// None 表达式；`typed` 表示源码显式给出类型实参（`None<T>`），
    /// 供 sema 区分裸 `None`（无期望类型时拒收，cjc 1.0.5 同拒）。
    None { typed: bool },
    /// Ok(value) 表达式
    Ok(Box<Expr>),
    /// Err(value) 表达式
    Err(Box<Expr>),
    /// 空值合并: a ?? b，若 a 为 Some(v) 则返回 v，否则返回 b
    NullCoalesce {
        option: Box<Expr>,
        default: Box<Expr>,
    },
    /// ? 运算符 (expr?)，若为 Err/None 则提前返回
    Try(Box<Expr>),
    /// throw 表达式
    Throw(Box<Expr>),
    /// return 在表达式上下文（如 match arm body）解析为表达式
    Return(Option<Box<Expr>>),
    /// try 块表达式（支持 try-catch-finally 和 try-with-resources）
    TryBlock {
        /// try-with-resources 的资源声明（变量名, 表达式）
        resources: Vec<(String, Expr)>,
        body: Vec<Stmt>,
        catch_var: Option<String>,
        /// P2: 异常类型模式 catch (e: ExceptionType)
        catch_type: Option<Type>,
        /// 多异常类型模式 `catch (e: E1 | E2 | ...)` 的全部类型（按声明顺序）。
        /// 当只有一个类型时与 `catch_type` 相同；无类型模式时为空。
        /// 12.1.1(20)/(22)：捕获变量的静态类型为这些类型的最小公共超类型。
        catch_types: Vec<Type>,
        catch_body: Vec<Stmt>,
        /// w58a：全部 catch 子句（按声明顺序）。此前 parser 只保留第一个 catch，
        /// 其余按语法接纳后丢弃，导致多 catch 的类型分派无法实现。lowering 优先
        /// 使用此字段；为空时回退到上面的首个子句字段（兼容旧构造）。
        catch_clauses: Vec<CatchClause>,
        /// finally 块（无论是否异常都执行）
        finally_body: Option<Vec<Stmt>>,
    },
    /// 切片表达式 arr[start..end]
    SliceExpr {
        array: Box<Expr>,
        start: Box<Expr>,
        end: Box<Expr>,
    },
    /// 后缀自增 expr++
    PostfixIncr(Box<Expr>),
    /// 后缀自减 expr--
    PostfixDecr(Box<Expr>),
    /// 前缀自增 ++expr
    PrefixIncr(Box<Expr>),
    /// 前缀自减 --expr
    PrefixDecr(Box<Expr>),
    /// break 在表达式上下文（如 match arm body）
    Break,
    /// continue 在表达式上下文
    Continue,
    /// Map 字面量 Map<K, V> { key1 => val1, key2 => val2 }
    MapLiteral {
        entries: Vec<(Expr, Expr)>,
    },
    /// P3.4: 类型检查 expr is Type — 返回 Bool
    IsType {
        expr: Box<Expr>,
        target_ty: Type,
    },
    /// P5.1: spawn { block } — 单线程桩实现（直接执行）
    Spawn {
        body: Vec<Stmt>,
    },
    /// P5.2: synchronized(lock) { block } — 单线程桩实现（直接执行）
    Synchronized {
        lock: Box<Expr>,
        body: Vec<Stmt>,
    },
    /// P6.1: 可选链 obj?.field — 若 obj 为 None 返回 None，否则访问字段
    OptionalChain {
        object: Box<Expr>,
        field: String,
        /// 显式类型实参（`s?.id<T>` 的 `<T>`）。`None` 表示没有类型实参：
        /// 若被引用的成员是泛型方法则非法（4.13.4(5)：`s?.id` 缺类型实参）；
        /// `Some(..)`（含空）等价于合法的泛型成员值引用。
        type_args: Option<Vec<Type>>,
    },
    /// P6.2: 尾随闭包调用 f(args) { params => body }
    TrailingClosure {
        callee: Box<Expr>,
        args: Vec<Expr>,
        closure: Box<Expr>,
    },
    /// 函数值调用：任意表达式作为被调用者，如 arr[0](x)、{x => x}(1)、f?(7)
    Invoke {
        callee: Box<Expr>,
        args: Vec<Expr>,
        named_args: Vec<(String, Expr)>,
    },
    /// 宏调用 @MacroName(args)
    Macro {
        name: String,
        args: Vec<Expr>,
    },
}

/// match 分支
#[derive(Debug, Clone)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub guard: Option<Box<Expr>>,  // if 守卫条件
    pub body: Box<Expr>,
}

/// 模式
#[derive(Debug, Clone)]
pub enum Pattern {
    /// 通配符 _
    Wildcard,
    /// 字面量模式 1, "hello", true
    Literal(Literal),
    /// 变量绑定 x
    Binding(String),
    /// 范围模式 1..10, 'a'..='z'
    Range {
        start: Literal,
        end: Literal,
        inclusive: bool,
    },
    /// 多模式 1 | 2 | 3
    Or(Vec<Pattern>),
    /// 结构体解构 Point { x, y }
    Struct {
        name: String,
        fields: Vec<(String, Pattern)>,
    },
    /// 元组解构 (a, b)
    Tuple(Vec<Pattern>),
    /// 枚举变体模式 Color.Red 或 Result.Ok(v)（匹配时用，payload 为关联值模式）
    Variant {
        enum_name: String,
        variant_name: String,
        /// 关联值模式，如 Ok(v) 的 v，或 Some((x, y)) 的 (x, y)
        payload: Option<Box<Pattern>>,
    },
    /// P3.5: 类型测试模式 x: Type — 匹配时检查对象类型，成功则绑定到 x
    TypeTest {
        binding: String,
        ty: Type,
    },
    /// 字段模式 obj.field（cjc 兼容，match 时匹配/绑定字段访问）
    Field { object: String, field: String },
    /// 表达式守卫模式（用于无主体 match { case expr => ... }）
    Guard(Box<Expr>),
}

/// 字面量值 (用于模式匹配)
#[derive(Debug, Clone)]
pub enum Literal {
    Integer(i64),
    Float(f64),
    Bool(bool),
    String(String),
    Rune(char),
}

/// 语句
#[derive(Debug, Clone)]
pub enum Stmt {
    /// let 绑定 (不可变)，pattern 为 Binding(name) 或 Struct 解构
    Let {
        pattern: Pattern,
        ty: Option<Type>,
        value: Expr,
    },
    /// var 绑定 (可变)，支持单变量或解构 pattern
    Var {
        pattern: Pattern,
        ty: Option<Type>,
        value: Expr,
    },
    /// 赋值
    Assign {
        target: AssignTarget,
        value: Expr,
    },
    /// 表达式语句
    Expr(Expr),
    /// return 语句
    Return(Option<Expr>),
    /// while 循环
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    /// while-let 循环：当 expr 匹配 pattern 时执行 body，否则退出
    WhileLet {
        pattern: Pattern,
        expr: Box<Expr>,
        body: Vec<Stmt>,
    },
    /// do-while 循环：先执行 body，再检查 cond
    DoWhile {
        body: Vec<Stmt>,
        cond: Expr,
    },
    /// for 循环 (for i in 0..10 { ... })
    For {
        var: String,
        iterable: Expr,
        body: Vec<Stmt>,
    },
    /// loop 无限循环 loop { ... }
    Loop { body: Vec<Stmt> },
    /// break（跳出当前循环）
    Break,
    /// continue（跳到当前循环下一轮）
    Continue,
    /// @Assert(left, right) — 断言 left == right，失败则立即终止
    Assert {
        left: Expr,
        right: Expr,
        line: usize,
    },
    /// @Expect(left, right) — 断言 left == right，失败则记录但继续执行
    Expect {
        left: Expr,
        right: Expr,
        line: usize,
    },
    /// const 声明（编译期常量，语义等同于 let 但表达意图不同）
    Const {
        name: String,
        ty: Option<Type>,
        value: Expr,
    },
    /// unsafe { ... } 块：允许不安全操作的语句块
    UnsafeBlock { body: Vec<Stmt> },
    /// 块内局部函数声明（如 lambda 体内的 func putValue ...）
    LocalFunc(Function),
}

/// 赋值目标
#[derive(Debug, Clone)]
pub enum AssignTarget {
    /// 变量
    Var(String),
    /// 数组元素 arr[i]
    Index { array: String, index: Box<Expr> },
    /// 结构体字段 obj.field
    Field { object: String, field: String },
    /// 链式字段 obj.field1.field2（如 this.outputBOS.curPos）
    FieldPath { base: String, fields: Vec<String> },
    /// 链式字段后索引 obj.field1.field2[i]（如 this.outputBOS.outBuf[i]）
    IndexPath { base: String, fields: Vec<String>, index: Box<Expr> },
    /// 复杂表达式索引 expr[i]（如 obj.method()[i]）
    ExprIndex { expr: Box<Expr>, index: Box<Expr> },
    /// 复杂表达式的字段 expr.field（如 obj.method().field、arr[i].field）
    ExprField { object: Box<Expr>, field: String },
    /// 可选链字段赋值 a?.b = v（保留可选链形态供语义检查 4.23(15)/4.13.4）
    OptionalField { object: Box<Expr>, field: String },
    /// 切片赋值 arr[start..end] = value
    Slice {
        array: Box<Expr>,
        start: Box<Expr>,
        end: Box<Expr>,
    },
    /// 元组解构 (a, b) = expr
    Tuple(Vec<AssignTarget>),
    /// super 字段访问 super.field
    SuperField { field: String },
}

/// 结构体字段定义
#[derive(Debug, Clone)]
pub struct FieldDef {
    pub name: String,
    pub ty: Type,
    /// cjc 兼容: 字段默认值 (如 `var x: Int64 = 0`)
    pub default: Option<Expr>,
    /// 字段是否可变（`var` 为 true，`let`/`const` 为 false）。
    /// 仅用于语义检查（不可变字段赋值），不影响代码生成。
    pub is_mut: bool,
    /// 是否为 static 字段（static let/var）。
    pub is_static: bool,
    /// 字段声明是否显式带有 `let`/`var`/`const` 关键字（或来自主构造函数成员参数）。
    /// 本方言兼容 `struct S { x: Int64 }` 这种无关键字的字面量构造形态，
    /// 此类字段不参与“隐式构造函数要求初始值”（2.1.10.2(44)）检查。
    pub decl_kw: bool,
    /// 是否为 `const` 成员（16.1(2)/16.2）：须在定义处用常量表达式初始化，
    /// 且不可作为赋值左值；const 函数/const init 只能访问 const 的外部 static 成员。
    pub is_const: bool,
    /// 字段可见性（接口/结构体字段未标注时按 public 处理）。
    pub visibility: Visibility,
}

/// 顶层常量定义 (let/var name: Type = expr)
#[derive(Debug, Clone)]
pub struct ConstDef {
    pub name: String,
    pub ty: Type,
    pub init: Expr,
    /// 顶层绑定的可见性（`public`/`internal`/…，11.2(7)-(12)）。
    pub visibility: Visibility,
    /// 顶层绑定是否可变（`var` 为 true，`let`/`const` 为 false）。
    pub is_mut: bool,
    /// 是否为顶层 `const`（其初始化式须为常量表达式，16.1(2)）。
    pub is_const: bool,
    /// w117c：该顶层绑定来自第几个源文件（多文件编译时由 `merge_programs` 编号；
    /// 单文件解析恒为 0）。用于 3.2.3.1(4)「同一文件内先定义后使用」判定——
    /// 跨文件的顶层变量相互可见，不受声明顺序限制。
    pub file_id: u32,
    /// w201a：本绑定在该源文件顶层声明序列中的序号（0 起，由 parser 的
    /// `parse_program` 与类/结构体的 `decl_order` 统一编号，一次顶层声明占一个
    /// 序号；同一元组绑定产生的多个 `ConstDef` 共享同一序号）。`merge_programs`
    /// 多文件合并时按文件的初始化名次重映射为全局序号，使 main 启动序可按源码
    /// 声明顺序把顶层绑定初始化与类型静态初始化交错求值（3.3.2.2/6.1.2.2）。
    pub decl_order: usize,
}

/// 结构体定义
#[derive(Debug, Clone)]
pub struct StructDef {
    pub visibility: Visibility,
    pub name: String,
    /// 泛型类型参数，如 struct Pair<T,U> 的 ["T","U"]
    pub type_params: Vec<String>,
    /// 类型约束
    pub constraints: Vec<TypeConstraint>,
    pub fields: Vec<FieldDef>,
    /// 全部构造函数（按声明顺序；主构造函数展开为首项）。
    /// 语义校验（2.1.10.2 结构体构造器规则）遍历 `inits`。
    pub inits: Vec<InitDef>,
    /// 主构造函数参数（含普通参数与成员变量参数），按声明顺序。
    pub primary_ctor_params: Vec<Param>,
    /// 主构造函数参数是否为成员变量参数（`let`/`var` 前缀，或带可见性前缀），
    /// 与 `primary_ctor_params` 一一对应。
    pub primary_ctor_member_flags: Vec<bool>,
    /// 是否定义了主构造函数（`StructName(...) { ... }`）。
    pub has_primary_ctor: bool,
    /// 主构造函数的可访问性修饰符（无修饰符时为 internal）。
    pub primary_ctor_visibility: Visibility,
    /// 是否为 `@C` 修饰的结构体（13.1.3.5）：隐式满足 CType，且字段/用法受
    /// C 互操作约束。语义阶段据此区分 @C 结构体与普通结构体。
    pub is_c: bool,
    /// w119c：本类型在该源文件顶层声明序列中的序号（0 起，由 parser 的
    /// `parse_program` 统一编号）。用于 6.1.2.2 静态字段初始化序的跨类别
    /// （类↔结构体）交错比较；非 parser 构造处填 0（不参与该判定）。
    pub decl_order: usize,
}

impl StructDef {
    /// 计算结构体总大小
    pub fn size(&self) -> u32 {
        self.fields.iter().map(|f| f.ty.size()).sum()
    }

    /// 获取字段偏移量
    pub fn field_offset(&self, field_name: &str) -> Option<u32> {
        let mut offset = 0;
        for f in &self.fields {
            if f.name == field_name {
                return Some(offset);
            }
            offset += f.ty.size();
        }
        None
    }

    /// 获取字段类型
    pub fn field_type(&self, field_name: &str) -> Option<&Type> {
        self.fields.iter().find(|f| f.name == field_name).map(|f| &f.ty)
    }
}

/// 函数参数（可选默认值、可变参数）
#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    /// 默认值，如 power(base, exp = 2) 的 2
    pub default: Option<Expr>,
    /// 可变参数，如 sum(args: Int64...)，调用时 args 展开为数组
    pub variadic: bool,
    /// P2.9: 命名参数 name!: Type = default
    pub is_named: bool,
    /// P6: inout 参数（传引用）
    pub is_inout: bool,
}

/// 函数定义
/// 外部函数导入：WASM 从宿主导入 (module, name)
#[derive(Debug, Clone, Default)]
pub struct ExternImport {
    /// 模块名，如 "env"、"wasi_snapshot_preview1"
    pub module: String,
    /// 导入名，如 "print"、"fd_write"
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct Function {
    pub visibility: Visibility,
    pub name: String,
    /// 泛型类型参数，如 func identity<T>(x: T) 的 ["T"]
    pub type_params: Vec<String>,
    /// 类型约束（来自 `<T: Bound>` 或 `where T: Bound`）
    pub constraints: Vec<TypeConstraint>,
    pub params: Vec<Param>,
    pub return_type: Option<Type>,
    /// throws 声明的异常类型（如 func f() throws MyError -> Int64）
    pub throws: Option<String>,
    pub body: Vec<Stmt>,
    /// 若为 Some，则为 extern 函数，从 (module, name) 导入；无 body
    pub extern_import: Option<ExternImport>,
    /// 是否为 const 函数（`const func`）：可用于常量表达式/常量初始化（16.2(6)）。
    pub is_const: bool,
    /// `unsafe func` 修饰符（13.1.1(3)-(5)）：只能在 unsafe 上下文中调用，
    /// 且不得作为一等值使用。
    pub is_unsafe: bool,
    /// `@C` 修饰的函数或 `foreign func`（13.1.2.2(10)）：只能在 unsafe 上下文外调用。
    pub is_c_func: bool,
    /// `mut func` 修饰符（5.8）：仅可修饰 struct / 接口的实例成员函数
    /// （以及 struct 扩展成员），表示允许修改 `this` 的字段。
    pub is_mut: bool,
}

/// 枚举变体（可选关联类型）
#[derive(Debug, Clone)]
pub struct EnumVariant {
    pub name: String,
    /// 关联值类型，如 Ok(Int64) 的 Int64
    pub payload: Option<Type>,
}

/// 接口方法签名（可选默认实现）
#[derive(Debug, Clone)]
pub struct InterfaceMethod {
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Option<Type>,
    /// 默认实现体（若有则为 Some）
    pub default_body: Option<Vec<Stmt>>,
    /// 成员可见性（接口成员未标注时默认为 public）。
    pub visibility: Visibility,
    /// 是否为 static 成员函数。
    pub is_static: bool,
    /// 方法级泛型参数名（如 `func f<T>()` 的 ["T"]）。
    pub type_params: Vec<String>,
    /// 方法级泛型约束（来自 `<T: Bound>` 与 `where T: Bound`）。
    /// 用于实现/覆写时比较约束宽松度（6.2.4.1(5)、6.3.4.1(5)）。
    pub constraints: Vec<TypeConstraint>,
    /// 是否为 const 函数（const func）。const 接口函数必须由 const 函数实现。
    pub is_const: bool,
    /// 是否由 `mut prop` 脱糖出的访问器（用于接口属性 mut 规则，7.1(6)）。
    pub is_prop_mut: bool,
    /// 是否为 `mut func` 声明的接口成员函数（5.8.2：实现方 struct 必须同样
    /// 声明 mut，class 无需）。
    pub is_mut: bool,
}

/// 接口关联类型定义（如 type Element）
#[derive(Debug, Clone)]
pub struct AssocTypeDef {
    pub name: String,
}

/// 接口定义
#[derive(Debug, Clone)]
pub struct InterfaceDef {
    pub visibility: Visibility,
    /// 是否为 `sealed` 接口（6.2.1.2(6)：只能在声明所在包内被继承/实现/扩展）。
    /// w86b：解析器此前丢弃了接口上的 `sealed` 修饰符，跨包可见性校验需要它。
    pub is_sealed: bool,
    pub name: String,
    /// 接口泛型类型参数（如 `interface I<T>` 的 ["T"]）。
    pub type_params: Vec<String>,
    /// 接口级泛型约束（来自 `<T: Bound>` 与 `where T: Bound`）。
    pub constraints: Vec<TypeConstraint>,
    /// 父接口列表（接口继承）
    pub parents: Vec<String>,
    /// 父接口的完整类型（保留泛型实参），与 `parents` 一一对应。
    /// 用于 6.2.3(4)/(5)：同一泛型实参的父接口不得被直接继承多次。
    /// 旧构造路径未填充时为空（相关检查保守跳过）。
    pub parent_types: Vec<Type>,
    pub methods: Vec<InterfaceMethod>,
    /// 关联类型列表
    pub assoc_types: Vec<AssocTypeDef>,
}

/// 扩展定义（为已有类型追加方法/实现接口）
/// extend TypeName: InterfaceName { ... }
#[derive(Debug, Clone)]
pub struct ExtendDef {
    /// 被扩展的类型名
    pub target_type: String,
    /// `extend<T, ...>` 自身声明的类型形参名（无泛型形参时为空）。
    /// w88c（D7）：单态化/隐式方法级泛型推断需要按此把目标类型实参代入。
    pub type_params: Vec<String>,
    /// `where` 约束子句（如 `extend<T> Array<T> where T <: I`）。
    /// w91c(NF6)：约束不满足时扩展成员不参与重载决议（sema 判定使用）。
    pub constraints: Vec<TypeConstraint>,
    /// 被扩展类型的泛型实参（如 `extend Foo<T>` 的 `<T>`；无实参时为空）。
    /// 8.1(2)/8.3(1)(3)：扩展泛型类型必须提供与声明一致的泛型参数。
    pub type_args: Vec<Type>,
    /// 实现的接口（可选）。
    /// 仅保留首个接口以兼容既有代码生成；多接口 `extend T <: A & B & C`
    /// 的全部接口名见 `interfaces`。
    pub interface: Option<String>,
    /// w99c（8.6.2）：扩展实现的**全部**接口名（按声明顺序，含 `interface`）。
    /// 跨包接口扩展的导出面/成员可见性与接口链最低可见性相关，解析器此前
    /// 丢弃 `& Bound` 后续接口，导致该判定缺失。
    pub interfaces: Vec<String>,
    /// 实现接口的泛型实参（如 `extend Foo<T> <: I<T>` 的 `[T]`；无实参为空）。
    /// 8.1.2(12)：用于判定对泛型接口的重复实现。
    pub interface_args: Vec<Type>,
    /// 关联类型绑定（如 type Element = Int64）
    pub assoc_type_bindings: Vec<(String, Type)>,
    /// 扩展的方法
    pub methods: Vec<Function>,
    /// `static func` 成员在 `methods` 中的下标。解析器为实例成员插入隐式
    /// `this` 接收者，静态成员同样保留该参数以兼容既有代码生成，且同名重载
    /// 共享同一个全名，故静态性需按声明顺序的下标单独记录（10.1.1(3)/(6)）。
    pub static_method_indices: Vec<usize>,
}

/// 类定义（支持继承、init、override、super、abstract、sealed）
#[derive(Debug, Clone)]
pub struct ClassDef {
    pub visibility: Visibility,
    pub name: String,
    /// 泛型类型参数
    pub type_params: Vec<String>,
    /// 类型约束
    pub constraints: Vec<TypeConstraint>,
    /// 是否为 abstract 类（不能直接实例化）
    pub is_abstract: bool,
    /// 是否为 sealed 类（不能被继承）
    pub is_sealed: bool,
    /// 是否为 open 类（允许被继承，仓颉中类默认不可继承）
    pub is_open: bool,
    /// 声明前是否带有属性注解（`@Test`/`@TestTemplate` 等宏）。宏展开能力受限时，
    /// 语义检查需对带属性的类保守豁免（如 6.1.1.2(1) 多类继承检查）。
    pub has_decl_attr: bool,
    /// 继承的父类
    pub extends: Option<String>,
    /// 实现的接口列表
    pub implements: Vec<String>,
    /// 父类型（extends + implements）的泛型实参，如 `class A <: I<Int32>` 的
    /// `[("I", [Int32])]`。用于重定义/覆写的显式泛型替换比较（6.3.4.1(3)）。
    pub supertype_args: Vec<(String, Vec<Type>)>,
    pub fields: Vec<FieldDef>,
    /// init 构造函数（无方法名，参数列表 + body）
    ///
    /// 仅保留“首选”构造函数以兼容既有代码生成；若类定义了多个构造函数，
    /// 全部构造函数（按声明顺序，含主构造函数展开）记录在 `inits` 中。
    pub init: Option<InitDef>,
    /// 全部构造函数定义（按声明顺序，含主构造函数展开）。
    /// 语义校验（6.1.2.1 构造器规则）应遍历 `inits` 而非单个 `init`。
    pub inits: Vec<InitDef>,
    /// deinit 析构函数
    pub deinit: Option<Vec<Stmt>>,
    /// P3.11: static init() 静态初始化块
    pub static_init: Option<Vec<Stmt>>,
    /// 方法（含 override 标记）
    pub methods: Vec<ClassMethod>,
    /// P6: 主构造函数参数（如 class Foo(var x: Int64, var y: Int64)），
    /// 若非空则自动生成对应 fields 和 init
    pub primary_ctor_params: Vec<Param>,
    /// 主构造函数参数是否为成员变量参数（`var`/`let` 前缀），与
    /// `primary_ctor_params` 一一对应；用于校验“普通参数须在成员变量参数之前”。
    pub primary_ctor_member_flags: Vec<bool>,
    /// w119c：本类型在该源文件顶层声明序列中的序号（0 起，由 parser 的
    /// `parse_program` 统一编号）。用于 6.1.2.2 静态字段初始化序的跨类别
    /// （类↔结构体）交错比较；非 parser 构造处填 0（不参与该判定）。
    pub decl_order: usize,
}

/// 构造函数定义
#[derive(Debug, Clone)]
pub struct InitDef {
    pub params: Vec<Param>,
    pub body: Vec<Stmt>,
    /// 参数是否为成员变量参数（`var`/`let` 前缀），与 `params` 一一对应。
    pub member_param_flags: Vec<bool>,
    /// 成员变量形参的可见性（与 `params` 一一对应；非成员形参为 internal）。
    /// 仅类名形式主构造函数会填充；长度与 `params` 不一致时相关检查保守跳过。
    /// 用于 6.1.2.1(14)：private 成员在类外/子类不可见。
    pub member_param_vis: Vec<Visibility>,
    /// 成员变量形参是否为可变（`var` 为 true、`let` 为 false，与 `params` 一一
    /// 对应）。仅类名形式主构造函数会填充；长度不一致时相关检查保守跳过。
    /// 用于 6.1.2.1(9)：`let` 生成的成员不可被重新赋值。
    pub member_param_mut: Vec<bool>,
    /// 是否为 const 初始化器（`const init`）：可作为常量表达式/常量构造（16.2(7)）。
    pub is_const: bool,
    /// 构造函数可见性（`private init` 等，2.1.10.2(3)）。
    pub visibility: Visibility,
}

/// 类方法（含 override 标记）
#[derive(Debug, Clone)]
pub struct ClassMethod {
    pub override_: bool,
    /// 是否显式写了 `override` 关键字（`redef` 为重定义，语义不同）。
    pub has_override_kw: bool,
    /// 是否为 static 成员（属性访问器也需区分 static/实例）。
    pub is_static: bool,
    /// 是否带 `open` 修饰符（可被覆写）。
    pub is_open: bool,
    /// 是否带 `abstract` 修饰符（仅抽象类中允许，且无实现体）。
    pub is_abstract: bool,
    /// 是否声明了函数体（`{}` 也算有体）。无体声明用于抽象方法。
    pub has_body: bool,
    /// 是否为 const 函数（const func / const static func）
    pub is_const: bool,
    /// 是否为 `mut prop` 脱糖出的访问器（用于属性 mut 修饰符一致性校验，
    /// 7.4(10)/(13)；普通成员函数为 false）。
    pub is_prop_mut: bool,
    pub func: Function,
}

/// 属性定义（getter/setter）
#[derive(Debug, Clone)]
pub struct PropDef {
    pub name: String,
    pub ty: Type,
    pub getter: Option<Vec<Stmt>>,
    pub setter: Option<(String, Vec<Stmt>)>, // (参数名, body)
    /// 是否声明为 `static prop`。
    pub is_static: bool,
    /// 是否声明为 `mut prop`（带 setter 语义）。
    pub is_mut: bool,
    /// 是否使用了 `override` 修饰符。
    pub is_override: bool,
    /// 是否使用了 `redef` 修饰符（重定义）。
    pub is_redef: bool,
    /// 声明可见性（无修饰符时为 internal）。
    pub visibility: Visibility,
}

/// 类型参数约束：<T: Comparable & Hashable>
#[derive(Debug, Clone)]
pub struct TypeConstraint {
    /// 类型参数名（如 "T"）
    pub param: String,
    /// 约束的接口名列表（如 ["Comparable", "Hashable"]）
    pub bounds: Vec<String>,
    /// 与 `bounds` 一一对应的显式泛型实参（结构体/枚举 `<: I<Int64>>` 场景）。
    /// 未写实参时对应项为空列表；用于语义阶段按接口泛型实参消解父方法签名。
    pub bound_args: Vec<Vec<Type>>,
}

/// 枚举定义（支持无关联值或单关联值变体，支持泛型）
#[derive(Debug, Clone)]
pub struct EnumDef {
    pub visibility: Visibility,
    pub name: String,
    /// 泛型类型参数，如 enum Result<T, E> 的 ["T", "E"]
    pub type_params: Vec<String>,
    /// 类型约束
    pub constraints: Vec<TypeConstraint>,
    pub variants: Vec<EnumVariant>,
    /// 枚举体中的属性声明（`prop p: T { get() {...} }`）。
    ///
    /// 解析器同时把这些属性脱糖为 `EnumName.__get_p` / `__set_p` 方法以便语义
    /// 检查与代码生成；此字段保留原始声明供接口属性规则（6.2.4.1(6)/(7)）使用。
    pub props: Vec<PropDef>,
    /// 是否由 `@Derive[..., Equatable, ...]` 派生相等语义（自动生成 `==`/`!=`）。
    /// 供语义检查（2.1.11.1(9) 枚举默认不支持 `==`/`!=`）判定时豁免。默认 false。
    pub derives_equatable: bool,
}

impl EnumDef {
    pub fn variant_index(&self, name: &str) -> Option<u32> {
        self.variants.iter().position(|v| v.name == name).map(|i| i as u32)
    }

    pub fn variant_payload(&self, name: &str) -> Option<&Type> {
        self.variants.iter().find(|v| v.name == name).and_then(|v| v.payload.as_ref())
    }

    /// 是否有任意变体带关联值
    pub fn has_payload(&self) -> bool {
        self.variants.iter().any(|v| v.payload.is_some())
    }

    /// 所有变体 payload 类型的最大尺寸（字节），用于堆布局
    pub fn payload_size(&self) -> u32 {
        self.variants
            .iter()
            .filter_map(|v| v.payload.as_ref())
            .map(|t| t.size())
            .max()
            .unwrap_or(0)
    }
}

/// 可见性修饰符 (与 cjc release/1.0 对齐)
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Visibility {
    #[default]
    Internal,
    Public,
    Private,
    /// 子类可见
    Protected,
}

/// 导入项
#[derive(Debug, Clone)]
pub struct Import {
    /// 导入的模块路径，如 "std.io"
    pub module_path: Vec<String>,
    /// 导入的具体项，None 表示 import * from module
    pub items: Option<Vec<String>>,
    /// 是否为通配导入（`import a.b.*`）。用于区分通配形式与普通项导入在
    /// 「导入包路径」计算上的差异（11.1.3(15) 自身导入判定）。
    pub wildcard: bool,
    /// 别名，如 import foo as bar
    pub alias: Option<String>,
    /// 导入的可见性修饰符（w101b）：`public import` 会把导入项再导出
    /// （11.1.3.2(11)、11.1.3.6）；无修饰的普通 import 仅本文件可用。
    pub visibility: Visibility,
}

/// w123a：函数声明上的 `@OverflowSaturating` / `@OverflowWrapping` 属性
/// （声明级溢出策略粒度）。cjc 1.0.5 实测：同文件仅被标注的函数采用饱和/环绕，
/// 未标注函数保持默认（运行期抛 OverflowException）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverflowAttr {
    /// 未标注：溢出抛 OverflowException（既有行为）。
    #[default]
    Normal,
    /// `@OverflowSaturating`：溢出饱和到类型边界。
    Saturating,
    /// `@OverflowWrapping`：溢出按回绕求值。
    Wrapping,
}

/// 声明位置注解/宏的收集元数据（供语义校验阶段的名字解析使用）。
///
/// 解析阶段只登记、不报错；是否/如何报错由语义校验在（无 import、无 package
/// 的）单文件门限内决定，避免在多文件 / 标准库包编译时误伤。
#[derive(Debug, Clone, Default)]
pub struct AttrMeta {
    /// 本文件以 `@Annotation` 标记声明的注解类名。
    pub annotation_decls: std::collections::HashSet<String>,
    /// 本文件中的顶层宏定义名。
    pub macro_decls: std::collections::HashSet<String>,
    /// 声明位置出现的 `@Name` 使用：`(名字, 是否为修饰符关键字误作注解名)`。
    pub used_decl_attrs: Vec<(String, bool)>,
    /// w217a：本文件 package 声明的规范化修饰符 `(包名, 修饰符)`，包名用空串
    /// 表示根包；修饰符规范化为 `public` / `internal` / `protected` / `macro`
    /// （无修饰符按 `internal`）。多文件合并后据此校验同一包各文件修饰符一致
    /// （11.1.1）。仅单文件自身或合并时聚合，不参与代码生成。
    pub package_modifiers: Vec<(String, String)>,
    /// 本文件是否以 `macro package` 形式声明包（宏包）。14.2.1(1)：宏声明
    /// 只能位于宏包中；非宏包（含无 package）内的宏声明为非法。
    pub is_macro_package: bool,
    /// w123a：函数名 → 声明级溢出策略（`@OverflowSaturating`/`@OverflowWrapping`）。
    /// 未登记的函数按 `Normal` 处理（不再整文件降级）。
    pub overflow_funcs: std::collections::HashMap<String, OverflowAttr>,
    /// w127b：本文件以 `public` 声明的类型别名名（2.4.1(15)：别名默认为 internal）。
    /// `Program::type_aliases` 的 AST 形态不保留可见性，故在此持久化，供跨包
    /// 可见性判定使用（internal 别名跨包不可见）。
    pub public_type_aliases: std::collections::HashSet<String>,
    /// w202a：合并后顶层函数（`Program::functions` 逐项）的声明包名（`None` = 根包）。
    /// 扁平合并丢失了逐文件包身份；裸调用重载候选按「当前包 + 被导入包」过滤时
    /// 需要每个函数声明所在包。仅多文件合并时填充（单文件为空，等同不过滤）。
    pub fn_packages: Vec<Option<String>>,
    /// w202a：包名（根包用空串）→ 该包显式导入的已声明包名集合。用于裸调用
    /// 可见性过滤（10.1.2.1(12)：可见函数集 = 当前包 ∪ 被导入包）。
    pub pkg_imports: std::collections::HashMap<String, Vec<String>>,
    /// w202a：初始化名次（= `ConstDef::file_id`）→ 该文件声明包名。顶层绑定
    /// 初始化被降低为合成 `__init_global_*` 函数，需据此还原调用点所属包。
    pub file_packages: Vec<Option<String>>,
    /// w221a：`@Test` 标注的类 → 其中 `@TestCase` 标注的成员函数名（按声明顺序）。
    /// 供 `--test` / 无 main 的测试文件自动生成运行入口。
    pub test_classes: Vec<(String, Vec<String>)>,
    /// w221a：顶层 `@Test` 标注的函数名（按声明顺序）。每个函数视为一个用例，
    /// cjc 将其归入名为 `TestCase_<func>` 的测试类。
    pub test_functions: Vec<String>,
    /// w242a：本文件注入的数学前奏的顶层函数名。多文件合并时只对这些确实注入过
    /// 的函数去重（不同包里用户自定义的同名函数不受影响）。
    pub math_prelude_fns: std::collections::HashSet<String>,
    /// w242a：本文件注入的数学前奏的扩展成员「目标类型, 方法名」，用途同上。
    pub math_prelude_members: std::collections::HashSet<(String, String)>,
    /// 注入的数学前奏函数的完整签名（函数名加各形参类型）。去重必须按签名：
    /// gcd 这类函数有多组同名重载，只按名字去重会把同一文件里的其余重载误删。
    pub math_prelude_fn_sigs: std::collections::HashSet<String>,
}

impl AttrMeta {
    /// 合并另一个文件的收集元数据（多文件编译时聚合）。
    pub fn merge(&mut self, other: AttrMeta) {
        self.annotation_decls.extend(other.annotation_decls);
        self.macro_decls.extend(other.macro_decls);
        self.used_decl_attrs.extend(other.used_decl_attrs);
        self.package_modifiers.extend(other.package_modifiers);
        self.is_macro_package |= other.is_macro_package;
        self.overflow_funcs.extend(other.overflow_funcs);
        self.public_type_aliases.extend(other.public_type_aliases);
        self.test_classes.extend(other.test_classes);
        self.test_functions.extend(other.test_functions);
        self.math_prelude_fns.extend(other.math_prelude_fns);
        self.math_prelude_members.extend(other.math_prelude_members);
        self.math_prelude_fn_sigs.extend(other.math_prelude_fn_sigs);
    }
}

/// 程序 (包, 与 cjc release/1.0 对齐)
#[derive(Debug, Clone)]
pub struct Program {
    /// 包名称，None 表示主包 (cjc: package)
    pub package_name: Option<String>,
    /// 导入列表
    pub imports: Vec<Import>,
    pub structs: Vec<StructDef>,
    pub interfaces: Vec<InterfaceDef>,
    pub classes: Vec<ClassDef>,
    pub enums: Vec<EnumDef>,
    pub functions: Vec<Function>,
    /// 扩展定义
    pub extends: Vec<ExtendDef>,
    /// P2.2: 类型别名 (type Name = Type)
    pub type_aliases: Vec<(String, Type)>,
    /// 顶层常量 (let/var name: Type = expr)
    pub constants: Vec<ConstDef>,
    /// 声明位置注解/宏收集元数据（17.1 注解名解析用；不参与代码生成）。
    pub attr_meta: AttrMeta,
}
