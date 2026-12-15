//! CHIR 类型定义

use crate::ast::{BinOp, UnaryOp, Type, StructDef, ClassDef, EnumDef};
use wasm_encoder::ValType;

/// 源码位置（用于错误报告）
#[derive(Debug, Clone)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

/// CHIR 表达式
#[derive(Debug, Clone)]
pub struct CHIRExpr {
    pub kind: CHIRExprKind,
    pub ty: Type,           // 完整的 AST 类型（单态化后）
    pub wasm_ty: ValType,   // WASM 类型
    pub span: Option<Span>, // 源码位置
}

/// CHIR 表达式类型
#[derive(Debug, Clone)]
pub enum CHIRExprKind {
    // 字面量
    Integer(i64),
    Float(f64),
    Float32(f32),
    Bool(bool),
    String(String),
    Rune(char),

    // 变量和引用
    Local(u32),              // 局部变量索引
    Global(String),          // 全局变量名

    // 运算
    Binary {
        op: BinOp,
        left: Box<CHIRExpr>,
        right: Box<CHIRExpr>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<CHIRExpr>,
    },

    // 函数调用
    Call {
        func_idx: u32,       // 函数索引（已解析）
        args: Vec<CHIRExpr>,
    },
    MethodCall {
        vtable_offset: Option<u32>, // vtable 偏移（虚方法）
        func_idx: Option<u32>,       // 函数索引（静态方法）
        receiver: Box<CHIRExpr>,
        args: Vec<CHIRExpr>,
    },

    // 内存访问
    Load {
        ptr: Box<CHIRExpr>,
        offset: u32,
        align: u32,
    },
    Store {
        ptr: Box<CHIRExpr>,
        value: Box<CHIRExpr>,
        offset: u32,
        align: u32,
    },

    // 控制流
    If {
        cond: Box<CHIRExpr>,
        then_block: CHIRBlock,
        else_block: Option<CHIRBlock>,
    },
    Match {
        subject: Box<CHIRExpr>,
        arms: Vec<CHIRMatchArm>,
    },
    Block(CHIRBlock),

    // 类型转换（显式）
    Cast {
        expr: Box<CHIRExpr>,
        from_ty: ValType,
        to_ty: ValType,
    },

    // WasmGC typed ref 基础操作（G3）
    /// 可空 ref 的 null，参数为具体 heap type 索引（`ref.null $T`）。
    RefNull(u32),    /// `ref.is_null`（结果 i32）。
    RefIsNull(Box<CHIRExpr>),
    /// `ref.as_non_null`（可空 ref → 非空 ref）。
    RefAsNonNull(Box<CHIRExpr>),
    /// `ref.eq`（引用相等，结果 i32）。G5b：Array<类> 的 contains/indexOf 用。
    RefEq(Box<CHIRExpr>, Box<CHIRExpr>),
    /// G7：`ref.test (ref null $T)`（结果 i32）。参数为具体 heap type 索引。
    /// `is` 的 GC 路径：运行期子类型判定（wasm struct subtyping 天然表达继承链）。
    RefTest { expr: Box<CHIRExpr>, heap_idx: u32 },
    /// G7：`ref.cast (ref $T)`。`as` 的 GC 路径成功分支，向下转型到目标类。
    RefCast { expr: Box<CHIRExpr>, heap_idx: u32 },
    /// 阶段 13a（itable O(1) 派发）：读取 `$GObject` 的 itable 首字段
    /// （wasm field 0，i32 基址）。仅 `--gc` + 接口原型派发路径使用；结果 i32。
    /// 基址为 0 表示对象未经 itable 登记 → 调用方回落 ref.test 链兜底。
    ItableBase(Box<CHIRExpr>),
    /// 阶段 16a（struct/枚举实现者装箱）：把线性 struct/枚举值（i32 指针）装入
    /// `$IBox$<T>` GC struct（supertype `$GObject`，布局 `[itable][$vtable][payload]`）。
    /// 结果为非空 `(ref $IBox$<T>)`（`$GObject` 子类型，可直接入接口槽）。
    StructBoxNew {
        struct_name: String,
        value: Box<CHIRExpr>,
    },
    /// 阶段 16a：从接口值（`$GObject` ref）读取装箱载荷（i32 线性值指针）。
    /// 仅用于 `as <struct/enum 实现者>`：调用方先 ref.test 判型。
    StructBoxGet {
        box_ref: Box<CHIRExpr>,
        struct_name: String,
    },

    // §10：`Any` 装箱盒的 GC struct 操作（`--gc` 路径）。
    /// `struct.new_default $AnyBox` + `struct.set` 各字段，返回盒 ref。
    /// `value` 为 None 表示仅写 tag（Unit/占位）。
    AnyBoxNew {
        tag: i32,
        family: AnyBoxFamily,
        value: Option<Box<CHIRExpr>>,
        /// 盒 ref 暂存局部（lowering 分配，类型为 `(ref $AnyBox)`）。
        tmp_local: u32,
    },
    /// `struct.get $AnyBox 0` → 盒 tag（i32）。
    AnyBoxTag(Box<CHIRExpr>),
    /// `struct.get $AnyBox <family field>` → 载荷（按族的 wasm 类型）。
    AnyBoxGet {
        box_ref: Box<CHIRExpr>,
        family: AnyBoxFamily,
        /// Ref 族：读取 `v_ref`（anyref）后可选的 `ref.cast` 目标
        /// `(heap_idx, nullable)`；None 表示保留 anyref。
        cast: Option<(u32, bool)>,
    },

    // WasmGC array（G4）
    /// `array.new_default $A`（长度取自参数，元素为默认值/空 ref）。
    ArrayNewDefault(Box<CHIRExpr>),
    /// `array.len $A`。
    ArrayLen(Box<CHIRExpr>),

    // 数组/元组
    ArrayNew {
        len: Box<CHIRExpr>,
        init: Box<CHIRExpr>,
    },
    ArrayLiteral {
        elements: Vec<CHIRExpr>,
    },
    ArrayGet {
        array: Box<CHIRExpr>,
        index: Box<CHIRExpr>,
    },
    ArraySet {
        array: Box<CHIRExpr>,
        index: Box<CHIRExpr>,
        value: Box<CHIRExpr>,
    },
    TupleNew {
        elements: Vec<CHIRExpr>,
    },
    TupleGet {
        tuple: Box<CHIRExpr>,
        index: usize,
    },

    // 结构体/类
    StructNew {
        struct_name: String,
        fields: Vec<(String, CHIRExpr)>,
    },
    FieldGet {
        object: Box<CHIRExpr>,
        field_offset: u32,
        field_ty: Type,
    },
    FieldSet {
        object: Box<CHIRExpr>,
        field_offset: u32,
        value: Box<CHIRExpr>,
    },

    // I/O 输出
    /// println / print / eprintln / eprint 内置输出
    Print {
        /// 输出参数（None 表示空行）
        arg: Option<Box<CHIRExpr>>,
        /// true = 输出后加 '\n'
        newline: bool,
        /// 文件描述符（1=stdout, 2=stderr）
        fd: i32,
    },

    /// WASM 原生数学运算：sqrt, floor, ceil, trunc, nearest, abs
    MathUnary {
        op: String,
        arg: Box<CHIRExpr>,
    },
    /// WASM 原生数学运算（二元）：pow 等通过运行时函数调用
    MathBinary {
        op: String,
        left: Box<CHIRExpr>,
        right: Box<CHIRExpr>,
    },

    // 内置类型方法
    BuiltinAbs {
        val: Box<CHIRExpr>,
        tmp_local: u32,
    },
    BuiltinCompareTo {
        left: Box<CHIRExpr>,
        right: Box<CHIRExpr>,
    },
    BuiltinStringIsEmpty {
        val: Box<CHIRExpr>,
    },

    // 间接函数调用 (Lambda/函数类型变量)
    CallIndirect {
        type_idx: u32,          // WASM 类型索引
        args: Vec<CHIRExpr>,
        callee: Box<CHIRExpr>,  // table index expression
    },

    // 特殊
    Nop,                     // 无操作
    Unreachable,             // 不可达代码
    /// fix#7：GC 非空引用的默认占位值（异常传播路径的返回值）。
    /// 非空 GC 引用不能用 `ref.null`（可空）冒充，否则 `Return` 与函数结果类型
    /// `(ref $T)` 失配。codegen 经 `emit_zero_gc` 生成合法占位对象：
    /// GC struct/ArrayList/Hash 容器 → `struct.new_default`；GC array/String →
    /// `array.new_default 0`。仅当 `wasm_ty` 为非空 `(ref $T)` 时使用。
    GcDefault,
}

/// CHIR 语句
#[derive(Debug, Clone)]
pub enum CHIRStmt {
    Let {
        local_idx: u32,
        value: CHIRExpr,
    },
    Assign {
        target: CHIRLValue,
        value: CHIRExpr,
    },
    Expr(CHIRExpr),
    Return(Option<CHIRExpr>),
    Break,
    Continue,
    While {
        cond: CHIRExpr,
        body: CHIRBlock,
    },
    Loop {
        body: CHIRBlock,
    },
}

/// CHIR 左值
#[derive(Debug, Clone)]
pub enum CHIRLValue {
    Local(u32),
    Field {
        object: Box<CHIRExpr>,
        offset: u32,
    },
    Index {
        array: Box<CHIRExpr>,
        index: Box<CHIRExpr>,
    },
    /// 切片赋值 arr[start..end] = value
    Slice {
        array: Box<CHIRExpr>,
        start: Box<CHIRExpr>,
        end: Box<CHIRExpr>,
    },
    /// 静态字段（class static var/let）赋值：name 为 `__static_<Class>_<field>`。
    Global(String),
}

/// CHIR 基本块
#[derive(Debug, Clone)]
pub struct CHIRBlock {
    pub stmts: Vec<CHIRStmt>,
    pub result: Option<Box<CHIRExpr>>, // 块表达式的结果
}

/// CHIR Match 分支
#[derive(Debug, Clone)]
pub struct CHIRMatchArm {
    pub pattern: CHIRPattern,
    pub guard: Option<CHIRExpr>,
    pub body: CHIRBlock,
}

/// CHIR 模式（简化版，用于 codegen）
#[derive(Debug, Clone)]
pub enum CHIRPattern {
    Wildcard,
    Binding(u32),            // 局部变量索引
    Literal(CHIRLiteral),
    Variant {
        discriminant: i32,   // 枚举判别值
        /// 载荷绑定（按顺序）；空表示无可绑定的载荷变量
        payload_binds: Vec<PayloadBind>,
        enum_has_payload: bool,
        /// v65：载荷本身是嵌套枚举/嵌套 Option 时的内层 tag 判别链
        nested_checks: Vec<NestedTagCheck>,
        /// w133a：载荷位置的常量模式（`case Some('a')` / `case A('a')`）。
        /// 在 tag 判别通过后按常量整数比较（Rune 载荷按码点）。
        payload_lit_checks: Vec<PayloadLitCheck>,
    },
    /// v65：`case n: T` 类型模式（subject 为 Any 盒 `[tag: i32][payload @4]`）。
    TypeTest {
        /// 绑定的局部变量索引；None 表示匿名 `_` 类型模式，仅判别不绑定
        binding: Option<u32>,
        binding_wasm_ty: wasm_encoder::ValType,
        test: CHIRAnyTest,
    },
    /// 元组模式（subject 为元组堆指针）
    Tuple {
        elements: Vec<CHIRTuplePatElem>,
    },
    Range {
        start: i64,
        end: i64,
        inclusive: bool,
    },
    Struct {
        /// (field_offset, expected_value_or_binding)
        fields: Vec<StructPatternField>,
    },
}

/// 枚举载荷绑定：描述如何从载荷槽（ptr + 4）取出并绑定到局部变量。
#[derive(Debug, Clone)]
pub struct PayloadBind {
    pub local_idx: u32,
    pub wasm_ty: wasm_encoder::ValType,
    /// v65：从 subject 指针出发的指针加载偏移序列（每步读取 i32 得到下一指针）。
    /// 空表示直接以 subject 指针为基址。
    pub ptr_path: Vec<u32>,
    /// 最终值读取偏移（相对 ptr_path 末端指针）。直接载荷 = 4；元组第 i 槽 = i*8。
    pub value_off: u32,
}

/// v65：嵌套枚举载荷的内层 tag 判别。`ptr_path` 的含义同 [`PayloadBind::ptr_path`]；
/// 判别值为末端指针 offset 0 处的 i32 载荷 tag。
#[derive(Debug, Clone)]
pub struct NestedTagCheck {
    pub ptr_path: Vec<u32>,
    pub discriminant: i32,
    /// w130c：内层枚举是否为指针表示。含载荷的枚举以堆对象指针承载，tag 在
    /// 对象 offset 0，需沿 ptr_path 取值后再解引用读取 tag（deref=true）。
    /// 纯无载荷（nullary）枚举直接以 tag 内联存储，取到槽值即为 tag，不再解引用
    /// （deref=false）。此前一律解引用，把内联 tag 当指针读，导致
    /// `match (Option<E>) { case Some(A) ...; case Some(B) ... }` 中 B 误命中 A。
    pub deref: bool,
}

/// w133a：枚举载荷位置的常量模式检查（`case Some('a')` / `case A('a')`）。
/// `ptr_path` 语义同 [`PayloadBind::ptr_path`]；在末端指针 + `value_off` 处按
/// `wasm_ty` 读取并与 `value` 整数比较。
#[derive(Debug, Clone)]
/// w148a：`str_value` 为 `Some` 时表示字符串常量载荷（`case S("abc")`），
/// 在末端 + `value_off` 处读字符串指针并与 intern 地址按内容比较（忽略
/// `value`/`wasm_ty`）。
pub struct PayloadLitCheck {
    pub ptr_path: Vec<u32>,
    pub value_off: u32,
    pub value: i64,
    pub wasm_ty: wasm_encoder::ValType,
    pub str_value: Option<String>,
}

/// §10：`Any` 盒载荷族（对应 GC struct 的载荷字段与 wasm 槽类型）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnyBoxFamily {
    I32,
    I64,
    F32,
    F64,
    Ref,
}

impl AnyBoxFamily {
    /// 该族的 wasm 值类型（Ref 族读出的中间类型为 anyref）。
    pub fn wasm_ty(self) -> wasm_encoder::ValType {
        use wasm_encoder::{HeapType, RefType, ValType};
        match self {
            AnyBoxFamily::I32 => ValType::I32,
            AnyBoxFamily::I64 => ValType::I64,
            AnyBoxFamily::F32 => ValType::F32,
            AnyBoxFamily::F64 => ValType::F64,
            AnyBoxFamily::Ref => ValType::Ref(RefType {
                nullable: true,
                heap_type: HeapType::ANY,
            }),
        }
    }
}

/// v65：`case n: T` 类型模式对 Any 盒的判别方式。
#[derive(Debug, Clone)]
pub enum CHIRAnyTest {
    /// 内建类型：盒 tag 直接相等比较。
    Tag(i32),
    /// 类实例：对象 RTTI（obj+0）在 `accepted_ids` 中。
    ///
    /// `subject_is_box` 区分选择子形态：`true` = 选择子是 Any 盒
    /// `[tag@0][payload@4]`（先校验盒 tag == [`ANY_TAG_OBJECT`]，再从盒载荷取对象
    /// 指针）；`false` = 选择子本身就是类/接口对象指针（如 `match (a: Animal)`
    /// 中的 `case d: Dog`），直接读 obj+0 的 type-id 判别（w67b D4）。
    Class {
        accepted_ids: Vec<i32>,
        subject_is_box: bool,
    },
    /// §10（A2）：`--gc` Any GC 盒的按 tag 判别。选择子是 `(ref $AnyBox)`。
    /// 判别 `struct.get tag == tag`；绑定按 `family` 读对应载荷字段，
    /// `bind_cast` 为 Ref 族可选的 `ref.cast` 目标 `(heap_idx, nullable)`。
    Gc {
        tag: i32,
        family: AnyBoxFamily,
        bind_cast: Option<(u32, bool)>,
    },
    /// §10（A3）：`--gc` Any GC 盒的类实例判别——`ref.test (ref null $heap_idx)`
    /// 作用于盒 `v_ref` 载荷；绑定为 `ref.cast` 后的 typed ref。
    GcClass { heap_idx: u32 },
    /// 阶段 10a：`--gc` Any GC 盒承载**接口值**——接口静态表示为
    /// `(ref null $GObject)`（proto_iface），入盒载荷即 `$GObject` ref。
    /// 判别 = 对载荷依次 `ref.test` 各（传递）实现类，任一命中即 `true`
    /// （接口无独立运行期类型，wasm 无交叉类型测试；实现类集合在 lowering
    /// 期由 class_dispatch 静态确定）。绑定 = `ref.cast $GObject`（非空）。
    GcInterface {
        /// 接口的全部 GC 表示实现类 heap 索引（去重）。
        heap_indices: Vec<u32>,
        /// 接口静态表示的目标 heap 索引（`$GObject`），绑定 cast 目标。
        cast_idx: u32,
    },
    /// 阶段 10a：选择子本身是接口静态表示的 GC ref（`(ref null $GObject)`，
    /// 非 Any 盒）时的直接判别——对选择子依次 `ref.test` 各实现类。
    DirectInterface {
        heap_indices: Vec<u32>,
        cast_idx: u32,
    },
    /// §10（A3 安全网）：GC 盒 payload 是**线性**类指针（i32）——`v_i32` 取出指针后
    /// 读 obj+0 RTTI type-id，命中 `accepted_ids` 之一。
    GcLinearClass { accepted_ids: Vec<i32> },
    /// §10：选择子本身是 GC typed ref（非 Any 盒）时的直接 `ref.test`/`ref.cast`。
    DirectClass { heap_idx: u32 },
    /// w108b：枚举类型判别。
    ///
    /// 带载荷枚举（`has_payload`）的所有变体（含无载荷变体）在 cjwasm 中都是
    /// 指向 `[判别值@0][载荷@4]` 堆盒的指针；无载荷枚举值是内联判别值 i32。
    /// `subject_is_box` 语义同 [`CHIRAnyTest::Class`]：选择子为 Any 盒时先取
    /// 盒载荷 @4 作为枚举值，再按 `has_payload` 决定是否解引用读判别值。
    /// 判别条件：`value`（指针时先读 head）∈ `[0, span)`；指针形态额外要求
    /// `value >= ENUM_DISC_LIMIT`，避免把内联判别值当指针解引用。
    Enum {
        span: i64,
        has_payload: bool,
        subject_is_box: bool,
    },
    /// w158c：std 容器接口（Collection/Set/Iterable/List/Map/EquatableCollection）
    /// 的运行期判型。`mask` 为接口区分位（见 lower_expr::STD_IFACE_* 常量）。
    ///
    /// 运行期对象有两种可能：
    /// - 内建 RT 容器/数组（ArrayList/HashSet/HashMap/Array），无 RTTI 头，
    ///   经 `__iface_kind` 读取布局特征（构造器写入的 magic + 头部形状）得到
    ///   接口能力位；
    /// - 用户类/结构体（带 RTTI 头），按 `rtti_ids` 祖先链判别。
    ///
    /// 判别式：`kind != 0 ? (kind & mask) != 0 : rtti ∈ rtti_ids`。
    /// `subject_is_box` 语义同 [`CHIRAnyTest::Class`]（Any 盒先取载荷 @4）。
    IfaceKind {
        mask: i32,
        subject_is_box: bool,
        rtti_ids: Vec<i32>,
    },
}

/// Any 盒中类实例的 tag（其余内建 tag 见 lower_expr 的 `any_builtin_tag`）。
pub const ANY_TAG_OBJECT: i32 = 200;

/// w115a：Any 盒中 Range 值的 tag。
///
/// Range 是堆指针 `[start:i64][end:i64][step:i64][inclusive:i64]`，无内建标量
/// tag、也无类对象的 RTTI 头；若与类实例共用 [`ANY_TAG_OBJECT`]，`Any 盒中的
/// Range is Range<Int64>` 无法与「任意对象」区分。故装箱为独立 tag，使 `is`
/// 判型（及类型模式）能精确命中。
pub const ANY_TAG_RANGE: i32 = 201;

/// 元组模式的单个元素。
#[derive(Debug, Clone)]
pub enum CHIRTuplePatElem {
    Literal { index: usize, value: i64, wasm_ty: wasm_encoder::ValType },
    Binding { index: usize, local_idx: u32, wasm_ty: wasm_encoder::ValType },
    Wildcard,
    /// w81c(D14)：嵌套元组模式 `case (a, (b, s)) =>` 的内层元素绑定。
    /// `path` 为从 subject 元组指针出发的索引序列：前 len-1 个索引处读取 i32
    /// 得到下一层元组指针（每层槽宽 8 字节），末索引处按 `wasm_ty` 读取最终值。
    NestedBinding { path: Vec<usize>, local_idx: u32, wasm_ty: wasm_encoder::ValType },
    /// w81c(D14)：嵌套元组模式内层的常量检查。`path` 含义同 [`Self::NestedBinding`]。
    NestedLiteral { path: Vec<usize>, value: i64, wasm_ty: wasm_encoder::ValType },
    /// w89a(D5/D6)：元组元素为枚举变体判别。`path` 指到该元素槽（顶层时
    /// `path=[i]`）。`has_payload` 为真时槽内存对象指针（读 ptr+0 的 tag 比较），
    /// 否则槽内直接是判别值。此前该形态落入通配，令 `case (A(a), A(b))` 恒命中。
    VariantTag { path: Vec<usize>, discriminant: i32, has_payload: bool },
    /// w89a(D5/D6)：枚举变体载荷绑定。`path` 指到元素槽，读槽内对象指针
    /// ptr+4 的载荷存入 `local_idx`（wasm_ty 为载荷真实类型）。
    /// w91b(NF3)：多关联值变体（`B(x1, y1)`，载荷为元组指针）时 `payload_elem`
    /// 给出元组分量下标：对象指针 ptr+4 读出元组指针，再按 `payload_elem*8`
    /// 读该分量。`None` 表示单值载荷（直接读 ptr+4）。
    VariantPayload { path: Vec<usize>, local_idx: u32, wasm_ty: wasm_encoder::ValType, payload_elem: Option<usize> },
    /// w148a：元组元素为字符串常量模式（`case ("abc", _)`，含嵌套层）。
    /// 槽内存字符串指针，按内容比较（intern 字符串地址 + `__checked_str_eq`）。
    /// 此前该形态落入 `Wildcard`，令任何元组都命中，例如 `case ("", _)` 误匹配
    /// 非空名字。
    StringLiteral { path: Vec<usize>, value: String },
    /// w148a：元组元素为浮点常量模式（`case (_, 0.5)`，含嵌套层）。按 `wasm_ty`
    /// 为 F32/F64 读取槽值并比较（F32 常量由 f64 收窄）。此前该形态落入
    /// `Wildcard`，令浮点常量臂恒命中。
    FloatLiteral { path: Vec<usize>, value: f64, wasm_ty: wasm_encoder::ValType },
}


/// 结构体模式匹配的字段
#[derive(Debug, Clone)]
pub enum StructPatternField {
    /// 字段值必须等于常量
    Literal { offset: u32, value: i64, wasm_ty: wasm_encoder::ValType },
    /// 字段值绑定到局部变量
    Binding { offset: u32, local_idx: u32, wasm_ty: wasm_encoder::ValType },
    /// 嵌套结构体字段常量检查：先解引用 outer_offset 处的指针，再比较 inner_offset 处的值
    NestedLiteral { outer_offset: u32, inner_offset: u32, value: i64, wasm_ty: wasm_encoder::ValType },
    /// 嵌套结构体字段绑定
    NestedBinding { outer_offset: u32, inner_offset: u32, local_idx: u32, wasm_ty: wasm_encoder::ValType },
}

/// CHIR 字面量
#[derive(Debug, Clone)]
pub enum CHIRLiteral {
    Integer(i64),
    Float(f64),
    Bool(bool),
    String(String),
}

/// CHIR 函数
#[derive(Debug, Clone)]
pub struct CHIRFunction {
    pub name: String,
    pub params: Vec<CHIRParam>,
    pub return_ty: Type,
    pub return_wasm_ty: ValType,
    pub locals: Vec<CHIRLocal>,
    pub body: CHIRBlock,
    /// lowering 阶段记录的局部变量 WASM 类型（idx → wasm_ty）
    pub local_wasm_types: std::collections::HashMap<u32, ValType>,
    /// w124a：该函数声明上的运行期整数溢出策略（`@OverflowSaturating` /
    /// `@OverflowWrapping`）。codegen 据此在 checked 模式下选择饱和助手 /
    /// 原生回绕指令，而非抛 OverflowException。
    pub overflow_mode: crate::chir::lower_expr::OverflowMode,
}

/// CHIR 参数
#[derive(Debug, Clone)]
pub struct CHIRParam {
    pub name: String,
    pub ty: Type,
    pub wasm_ty: ValType,
    pub local_idx: u32,
}

/// CHIR 局部变量
#[derive(Debug, Clone)]
pub struct CHIRLocal {
    pub name: String,
    pub ty: Type,
    pub wasm_ty: ValType,
    pub local_idx: u32,
}

/// CHIR 程序
#[derive(Debug, Clone)]
pub struct CHIRProgram {
    pub functions: Vec<CHIRFunction>,
    pub structs: Vec<StructDef>,
    pub classes: Vec<ClassDef>,
    pub enums: Vec<EnumDef>,
    pub globals: Vec<CHIRGlobal>,
    /// WasmGC 模式（`--gc` / `CJWASM_GC=1`）：为 true 时 codegen 发射 GC 类型段，
    /// 并以 `wasm_ty == ValType::Ref(_)` 判别 GC 路径。默认 false，行为不变。
    pub gc: bool,
    /// lowering 构建的 GC 类型映射（含已登记的叶子类及其类型索引）。
    /// codegen 直接复用，保证类型索引与 lowering 完全一致。
    pub gc_types: crate::chir::gc::GcTypeMap,
    /// w154m：lowering 端 class_dispatch.type_ids 的权威类 id 表。codegen 的
    /// RTTI 写必须以此为准（此前 codegen 独立枚举 chir.classes，与 ladder
    /// 候选 id 出现错位 → 虚派发全部落兜底臂）。缺名时 codegen 回退枚举。
    pub class_ids: std::collections::HashMap<String, u32>,
}

/// CHIR 全局变量
#[derive(Debug, Clone)]
pub struct CHIRGlobal {
    pub name: String,
    pub ty: Type,
    pub wasm_ty: ValType,
    pub init: CHIRExpr,
}

impl CHIRExpr {
    /// 创建一个简单的表达式
    pub fn new(kind: CHIRExprKind, ty: Type, wasm_ty: ValType) -> Self {
        CHIRExpr {
            kind,
            ty,
            wasm_ty,
            span: None,
        }
    }

    /// 创建整数常量
    pub fn int_const(value: i64, ty: Type) -> Self {
        let wasm_ty = ty.to_wasm();
        CHIRExpr::new(CHIRExprKind::Integer(value), ty, wasm_ty)
    }

    /// 创建布尔常量
    pub fn bool_const(value: bool) -> Self {
        CHIRExpr::new(
            CHIRExprKind::Bool(value),
            Type::Bool,
            ValType::I32,
        )
    }
}

impl CHIRBlock {
    /// 创建空块
    pub fn empty() -> Self {
        CHIRBlock {
            stmts: Vec::new(),
            result: None,
        }
    }

    /// 创建只有一个表达式的块
    pub fn from_expr(expr: CHIRExpr) -> Self {
        CHIRBlock {
            stmts: Vec::new(),
            result: Some(Box::new(expr)),
        }
    }
}

/// w152b：把内建标量类型规范化到 `Type` 的专用变体。
///
/// 解析器通常直接产生 `Type::Int64` / `Type::String` 等，但类型实参、限定名或
/// 单态化后的形态可能是 `Struct("Int64", [])` / `Qualified(["std","core","Int64"])`。
/// 识别这些别名形态并返回规范内建类型，供 `as` 静态判型比对（`as` 的语义是
/// 类型判定：同型 `Some`、异型 `None`）。非内建标量返回 `None`。
pub(crate) fn normalize_builtin_scalar_ty(t: &Type) -> Option<Type> {
    let name: Option<&str> = match t {
        Type::Struct(n, a) if a.is_empty() => Some(n.as_str()),
        Type::Qualified(parts) => parts.last().map(|s| s.as_str()),
        _ => None,
    };
    if let Some(name) = name {
        let canon = match name {
            "Int8" => Type::Int8,
            "Int16" => Type::Int16,
            "Int32" => Type::Int32,
            "Int64" => Type::Int64,
            "IntNative" => Type::IntNative,
            "UInt8" => Type::UInt8,
            "UInt16" => Type::UInt16,
            "UInt32" => Type::UInt32,
            "UInt64" => Type::UInt64,
            "UIntNative" => Type::UIntNative,
            "Float16" => Type::Float16,
            "Float32" => Type::Float32,
            "Float64" => Type::Float64,
            "Rune" => Type::Rune,
            "Bool" => Type::Bool,
            "String" => Type::String,
            _ => return None,
        };
        return Some(canon);
    }
    match t {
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
        | Type::Float16
        | Type::Float32
        | Type::Float64
        | Type::Rune
        | Type::Bool
        | Type::String => Some(t.clone()),
        _ => None,
    }
}

/// w152b：`as` 的源类型是否为「值语义、运行期无子类型关系」的类型。
///
/// 对内建标量及其复合值语义类型（数组/元组/Option/Result/Slice/Map/Range 等），
/// cjc 1.0.5 的 `e as T`（T 为内建标量）是纯静态判定：静态类型与 T 相同才
/// `Some`，否则恒 `None`，无需运行期判型。类/接口/Any/未定类型不在此列，仍走
/// 运行期判型（`lower_as_cast`）或兜底路径。
pub(crate) fn is_static_value_ty(t: &Type) -> bool {
    if normalize_builtin_scalar_ty(t).is_some() {
        return true;
    }
    matches!(
        t,
        Type::Array(_)
            | Type::VArray(..)
            | Type::Tuple(_)
            | Type::Range
            | Type::Option(_)
            | Type::Result(..)
            | Type::Slice(_)
            | Type::Map(..)
            | Type::Function { .. }
    ) || matches!(
        t,
        Type::Struct(n, _)
            if matches!(
                n.as_str(),
                "Option" | "Result" | "Array" | "HashMap" | "ArrayList" | "HashSet"
            )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chir_expr_new() {
        let expr = CHIRExpr::new(CHIRExprKind::Integer(42), Type::Int64, ValType::I64);
        assert!(matches!(expr.kind, CHIRExprKind::Integer(42)));
        assert_eq!(expr.ty, Type::Int64);
        assert_eq!(expr.wasm_ty, ValType::I64);
        assert!(expr.span.is_none());
    }

    #[test]
    fn test_chir_expr_int_const() {
        let expr = CHIRExpr::int_const(100, Type::Int64);
        assert!(matches!(expr.kind, CHIRExprKind::Integer(100)));
        assert_eq!(expr.wasm_ty, ValType::I64);

        let expr32 = CHIRExpr::int_const(42, Type::Int32);
        assert_eq!(expr32.wasm_ty, ValType::I32);
    }

    #[test]
    fn test_chir_expr_bool_const() {
        let t = CHIRExpr::bool_const(true);
        assert!(matches!(t.kind, CHIRExprKind::Bool(true)));
        assert_eq!(t.ty, Type::Bool);
        assert_eq!(t.wasm_ty, ValType::I32);

        let f = CHIRExpr::bool_const(false);
        assert!(matches!(f.kind, CHIRExprKind::Bool(false)));
    }

    #[test]
    fn test_chir_block_empty() {
        let block = CHIRBlock::empty();
        assert!(block.stmts.is_empty());
        assert!(block.result.is_none());
    }

    #[test]
    fn test_chir_block_from_expr() {
        let expr = CHIRExpr::int_const(42, Type::Int64);
        let block = CHIRBlock::from_expr(expr);
        assert!(block.stmts.is_empty());
        assert!(block.result.is_some());
        let result = block.result.unwrap();
        assert!(matches!(result.kind, CHIRExprKind::Integer(42)));
    }

    #[test]
    fn test_chir_stmt_variants() {
        let let_stmt = CHIRStmt::Let {
            local_idx: 0,
            value: CHIRExpr::int_const(1, Type::Int64),
        };
        assert!(matches!(let_stmt, CHIRStmt::Let { local_idx: 0, .. }));

        let ret_stmt = CHIRStmt::Return(Some(CHIRExpr::bool_const(true)));
        assert!(matches!(ret_stmt, CHIRStmt::Return(Some(_))));

        let break_stmt = CHIRStmt::Break;
        assert!(matches!(break_stmt, CHIRStmt::Break));

        let cont_stmt = CHIRStmt::Continue;
        assert!(matches!(cont_stmt, CHIRStmt::Continue));
    }

    #[test]
    fn test_chir_lvalue_variants() {
        let local = CHIRLValue::Local(3);
        assert!(matches!(local, CHIRLValue::Local(3)));

        let field = CHIRLValue::Field {
            object: Box::new(CHIRExpr::int_const(0, Type::Int32)),
            offset: 8,
        };
        assert!(matches!(field, CHIRLValue::Field { offset: 8, .. }));
    }

    #[test]
    fn test_chir_function_fields() {
        let func = CHIRFunction {
            name: "test".into(),
            params: vec![CHIRParam {
                name: "x".into(),
                ty: Type::Int64,
                wasm_ty: ValType::I64,
                local_idx: 0,
            }],
            return_ty: Type::Bool,
            return_wasm_ty: ValType::I32,
            locals: vec![],
            body: CHIRBlock::empty(),
            local_wasm_types: std::collections::HashMap::new(),
            overflow_mode: Default::default(),
        };
        assert_eq!(func.name, "test");
        assert_eq!(func.params.len(), 1);
        assert_eq!(func.return_wasm_ty, ValType::I32);
    }

    #[test]
    fn test_chir_program() {
        let prog = CHIRProgram {
            functions: vec![],
            structs: vec![],
            classes: vec![],
            class_ids: std::collections::HashMap::new(),
            enums: vec![],
            globals: vec![],
            gc: false,
            gc_types: crate::chir::gc::GcTypeMap::default(),
        };
        assert!(prog.functions.is_empty());
    }

    #[test]
    fn test_chir_pattern_variants() {
        let wildcard = CHIRPattern::Wildcard;
        assert!(matches!(wildcard, CHIRPattern::Wildcard));

        let binding = CHIRPattern::Binding(5);
        assert!(matches!(binding, CHIRPattern::Binding(5)));

        let literal = CHIRPattern::Literal(CHIRLiteral::Integer(42));
        assert!(matches!(literal, CHIRPattern::Literal(CHIRLiteral::Integer(42))));

        let range = CHIRPattern::Range { start: 1, end: 10, inclusive: true };
        assert!(matches!(range, CHIRPattern::Range { start: 1, end: 10, inclusive: true }));
    }
}
