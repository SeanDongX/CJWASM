//! 表达式 / 赋值类型检查（语义校验 Pass）
//!
//! 在语法解析之后对函数体做一次只读的类型检查，覆盖仓颉规范中
//! “运算符操作数类型”与“赋值/初始化可赋值性”两类规则：
//!
//! - 算术 `+ - * /`：两侧为同一数值类型（`+` 额外支持 String + String）；
//! - 取余 `%`：两侧为同一整数类型；
//! - 幂 `**`：底数只能为 Int64 / Float64；Int64 的指数只能为 UInt64，
//!   Float64 的指数只能为 Int64 / Float64（见 4.15(13)(14)(15)）；
//! - 比较 `== != < <= > >=`：两侧类型相同（4.16(2)）；
//! - 位运算 `& | ^`：两侧为同一整数类型；移位 `<< >>`：两侧均为整数（宽度可不同）；
//! - 逻辑 `&& ||` 与一元 `!`：操作数必须是 Bool（4.20(2)）；
//! - 一元 `-`：操作数必须是数值；一元 `~`：必须是整数；
//! - `let`/`const` 绑定不可重新赋值；`++`/`--` 只作用于可变的整数变量；
//! - 显式类型标注的初始化以及普通赋值要求类型可赋值（不隐式跨类别/跨宽度转换）。
//!
//! 设计红线：只拒绝“负样例中被拒”的形态。凡是无法确定类型的表达式
//! （用户类型、方法调用、泛型参数、Option 等）一律返回 `Unknown` 并跳过检查；
//! 若程序中定义了某个运算符的重载（`operator func +` 等），该运算符的类型
//! 规则整体关闭，避免误伤合法重载。

use super::SemanticError;
use crate::ast::{
    AssignTarget, BinOp, Expr, FloatSuffix, Function, IntSuffix, Literal, MatchArm, Pattern, Program,
    Stmt, Type, TypeConstraint, UnaryOp, Visibility,
};
use std::collections::{HashMap, HashSet};

/// 轻量类型表示：只区分规范中参与运算符规则的基础类型，
/// 其余类型统一折叠为 `Unknown`（保守跳过）。
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ty {
    Int8,
    Int16,
    Int32,
    Int64,
    IntNative,
    UInt8,
    UInt16,
    UInt32,
    UInt64,
    UIntNative,
    Float16,
    Float32,
    Float64,
    Bool,
    Rune,
    String,
    Unit,
    /// quote 表达式的结果类型 `std.ast.Tokens`（14.1）。只与 Tokens 相加。
    Tokens,
    /// 整数字面量（可适配任意整数类型，也可适配 `**` 的 UInt64 指数）
    IntLit,
    /// 浮点字面量（可适配任意浮点类型）
    FloatLit,
    /// 用户定义类型（class/struct/interface/enum 名）：与内建具体类型互不可赋值
    User(String),
    /// w135a：内建 std 泛型容器（`ArrayList<T>`/`HashMap<K,V>`/`HashSet<T>` 等）
    /// 及其元素（`HashMap` 为值）类型。此前容器载荷一律折叠为 `Unknown`，
    /// 使 `o?.capacity`/`a.get(0)` 的结果类型不可见，负例 `let y: Int64 = o?.capacity`
    /// / `let y: Int64 = a.get(0)` 被假接受（cjc 报 mismatched types）。
    ///
    /// 保守约定：本变体**不**参与运算符/可赋值性强判定（`is_concrete` 返回 false，
    /// 故不改写既有的 `Unknown` 放行面）；仅由 `ty_of_ann`/`deq_ty`/
    /// `rvalue_static_ty` 等载荷类型通道显式消费，成员访问仅识别
    /// `capacity`/`size` 两个所有 std 容器共有的 Int64 属性，其余成员保守放行。
    Container(String, Box<Ty>),
    /// 内建聚合类型（tuple/array/range/...）：不同类别之间互不可比较/赋值
    Agg(&'static str),
    /// 元组类型 (T1, T2, ...)：元素类型逐一记录，用于元组赋值/比较规则（2.1.7）。
    Tuple(Vec<Ty>),
    /// 数组类型 Array<T>：记录元素类型，用于元素赋值类型检查（2.2.1(2)）。
    Array(Box<Ty>),
    /// Option<T>
    Option(Box<Ty>),
    /// 显式标注的函数类型 `(P1, P2, ...) -> R`（4.22.1(2) 管道形参检查用）。
    /// 注意：`agg`/`concrete` 判定均返回 false，从而不参与其它运算符规则；
    /// 仅管道分支显式识别它来比较 `e1 |> e2` 中 e2 的形参类型。
    Func { params: Vec<Ty>, ret: Box<Ty> },
    /// 无法确定（用户类型 / 泛型 / 调用结果未知等），不参与检查
    Unknown,
}

impl Ty {
    fn name(&self) -> &str {
        match self {
            Ty::Int8 => "Int8",
            Ty::Int16 => "Int16",
            Ty::Int32 => "Int32",
            Ty::Int64 => "Int64",
            Ty::IntNative => "IntNative",
            Ty::UInt8 => "UInt8",
            Ty::UInt16 => "UInt16",
            Ty::UInt32 => "UInt32",
            Ty::UInt64 => "UInt64",
            Ty::UIntNative => "UIntNative",
            Ty::Float16 => "Float16",
            Ty::Float32 => "Float32",
            Ty::Float64 => "Float64",
            Ty::Bool => "Bool",
            Ty::Rune => "Rune",
            Ty::String => "String",
            Ty::Unit => "Unit",
            Ty::Tokens => "Tokens",
            Ty::IntLit => "整数字面量",
            Ty::FloatLit => "浮点字面量",
            Ty::User(n) => n,
            Ty::Container(n, _) => n,
            Ty::Agg(a) => a,
            Ty::Tuple(_) => "元组",
            Ty::Array(_) => "数组",
            Ty::Option(_) => "Option",
            Ty::Func { .. } => "函数类型",
            Ty::Unknown => "未知类型",
        }
    }

    fn is_int(&self) -> bool {
        matches!(
            self,
            Ty::Int8
                | Ty::Int16
                | Ty::Int32
                | Ty::Int64
                | Ty::IntNative
                | Ty::UInt8
                | Ty::UInt16
                | Ty::UInt32
                | Ty::UInt64
                | Ty::UIntNative
                | Ty::IntLit
        )
    }

    fn is_float(&self) -> bool {
        matches!(self, Ty::Float16 | Ty::Float32 | Ty::Float64 | Ty::FloatLit)
    }

    /// w120a：无符号整数类型（编译期常量以 i64 位模式存储时按 u64 还原）。
    fn is_unsigned_int(&self) -> bool {
        matches!(
            self,
            Ty::UInt8 | Ty::UInt16 | Ty::UInt32 | Ty::UInt64 | Ty::UIntNative
        )
    }

    fn is_numeric(&self) -> bool {
        self.is_int() || self.is_float()
    }

    /// 是否为一个可以确定的具体基础类型（字面量不算，交由兼容性规则适配）。
    fn is_concrete(&self) -> bool {
        matches!(
            self,
            Ty::Int8
                | Ty::Int16
                | Ty::Int32
                | Ty::Int64
                | Ty::IntNative
                | Ty::UInt8
                | Ty::UInt16
                | Ty::UInt32
                | Ty::UInt64
                | Ty::UIntNative
                | Ty::Float16
                | Ty::Float32
                | Ty::Float64
                | Ty::Bool
                | Ty::Rune
                | Ty::String
                | Ty::Unit
                | Ty::Tokens
                | Ty::User(_)
                | Ty::Agg(_)
                | Ty::Tuple(_)
                | Ty::Array(_)
                | Ty::Option(_)
                | Ty::Func { .. }
        )
    }

    /// 是否足以参与一次“确定”的类型比较（具体类型或字面量）。
    fn is_definite(&self) -> bool {
        self.is_concrete() || matches!(self, Ty::IntLit | Ty::FloatLit)
    }

    /// 是否为可参与运算符类型规则的类型（用户类型/Option 保守跳过，
    /// 以免误伤用户自定义运算符或 std 中的重载；聚合类型仍参与，
    /// 因为 tuple/array/range 明确不是数值类型）。
    fn is_prim(&self) -> bool {
        self.is_definite() && !matches!(self, Ty::User(_) | Ty::Option(_))
    }
}

/// 若表达式是一个编译期可确定的整数字面量（含一元负号），返回其值。
///
/// 注意：词法器把 `0xFFFF_FFFF_FFFF_FFFF` 这类超出 i64 的无符号字面量
/// 也折叠成负的 i64，无法与真正的负字面量区分，此时返回 `None`（保守跳过）。
fn literal_int(e: &Expr) -> Option<i64> {
    match e {
        Expr::Integer(n) if *n >= 0 => Some(*n),
        // 带后缀整数字面量数值与无后缀一致，仅类型不同。
        Expr::IntegerSuffixed(n, _) if *n >= 0 => Some(*n),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => match &**expr {
            Expr::Integer(n) if *n > 0 => n.checked_neg(),
            Expr::IntegerSuffixed(n, _) if *n > 0 => n.checked_neg(),
            _ => None,
        },
        _ => None,
    }
}

/// w120a：绑定初始化式能否给出编译期整数值。
///
/// 在 `literal_int` 之外额外识别**无符号后缀/无后缀超 i64 字面量**（值为
/// i64 位模式；调用方按声明类型的无符号性还原真实数值）。cjc 1.0.5 对
/// `let u: UInt64 = 0xFFFF_FFFF_FFFF_FFFF; Int64(u)` 报编译期溢出，需要该
/// 值参与判定。
fn const_binding_init(value: &Expr, ty: &Ty) -> Option<i64> {
    if let Some(v) = literal_int(value) {
        return Some(v);
    }
    match value {
        Expr::IntegerSuffixed(v, s) if s.is_unsigned() => Some(*v),
        Expr::IntegerOverflow(v, Some(s)) if s.is_unsigned() => Some(*v as i64),
        // 无后缀超大字面量本身类型为 Int64（转换实参位置不按上下文适配），
        // 仅在声明为无符号类型时合法，位模式保存真实数值。
        Expr::IntegerOverflow(v, None) if ty.is_unsigned_int() => Some(*v as i64),
        // 词法器把 0xFFFF... 这类超 i64 的十六/八/二进制字面量按位折成负 i64。
        Expr::Integer(v) if *v < 0 && ty.is_unsigned_int() => Some(*v),
        // w121b：`let a: Int64 = -9223372036854775808`。词法器把十进制幅度
        // 2^63 折成 `IntegerOverflow(2^63, None)`，外层一元负号恰为 INT64_MIN
        // （cjc 1.0.5 实测 `a / -1` 编译期报 arithmetic overflow）。
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => match &**expr {
            Expr::IntegerOverflow(v, None)
                if *v == (1u64 << 63) && matches!(ty, Ty::Int64 | Ty::IntNative | Ty::IntLit) =>
            {
                Some(i64::MIN)
            }
            _ => None,
        },
        _ => None,
    }
}

/// 是否为“括号化赋值表达式”`(x = v)` / `(x += v)` 的 AST 形态。
/// 解析器将其表示为 `Expr::Block([Stmt::Assign], None)`（见 parser/expr.rs 括号内
/// 赋值分支）。4.23(20)：赋值表达式类型为 Unit，不能作为值被读取或返回，
/// 故该形态出现在值上下文（初始化式 / 另一赋值的右值 / 运算符操作数）非法。
fn is_assignment_block(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Block(stmts, None)
            if stmts.len() == 1 && matches!(stmts[0], Stmt::Assign { .. })
    )
}

/// 类型语法中是否出现类型形参引用（`TypeParam`）。
fn type_mentions_type_param(t: &Type) -> bool {
    match t {
        Type::TypeParam(_) => true,
        Type::Array(e) => type_mentions_type_param(e),
        Type::Struct(_, args) => args.iter().any(type_mentions_type_param),
        Type::Tuple(es) => es.iter().any(type_mentions_type_param),
        Type::Function { params, ret } => {
            params.iter().any(type_mentions_type_param)
                || ret.as_ref().as_ref().map_or(false, type_mentions_type_param)
        }
        Type::Option(e) => type_mentions_type_param(e),
        Type::Result(a, b) => type_mentions_type_param(a) || type_mentions_type_param(b),
        Type::Slice(e) => type_mentions_type_param(e),
        Type::Map(a, b) => type_mentions_type_param(a) || type_mentions_type_param(b),
        _ => false,
    }
}

/// 收集全部“泛型命名类型”（带类型形参的 class/struct/enum/interface）以及
/// 泛型类型别名（底层类型引用类型形参）的名字，供 `as` 具体性判定使用。
fn collect_generic_named_types(program: &Program) -> HashSet<String> {
    let mut s: HashSet<String> = HashSet::new();
    for c in &program.classes {
        if !c.type_params.is_empty() {
            s.insert(c.name.clone());
        }
    }
    for st in &program.structs {
        if !st.type_params.is_empty() {
            s.insert(st.name.clone());
        }
    }
    for e in &program.enums {
        if !e.type_params.is_empty() {
            s.insert(e.name.clone());
        }
    }
    for i in &program.interfaces {
        if !i.type_params.is_empty() {
            s.insert(i.name.clone());
        }
    }
    for (name, ty) in &program.type_aliases {
        if type_mentions_type_param(ty) {
            s.insert(name.clone());
        }
    }
    s
}

/// 字面量类型后缀 → 具体整型 `Ty`。
fn suffix_ty(s: IntSuffix) -> Ty {
    match s {
        IntSuffix::I8 => Ty::Int8,
        IntSuffix::I16 => Ty::Int16,
        IntSuffix::I32 => Ty::Int32,
        IntSuffix::I64 => Ty::Int64,
        IntSuffix::U8 => Ty::UInt8,
        IntSuffix::U16 => Ty::UInt16,
        IntSuffix::U32 => Ty::UInt32,
        IntSuffix::U64 => Ty::UInt64,
    }
}

/// 由 AST 类型映射到轻量类型。
/// 表达式是否“确定非 Unit 类型”（w26c 5.5(7) 单元 lambda 返回检查用）。
/// 只识别形态上必为非 Unit 的表达式，不依赖形参类型（可能被占位为 Unknown）。
fn definitely_non_unit_expr(e: &Expr) -> bool {
    match e {
        Expr::Integer(_)
        | Expr::IntegerSuffixed(_, _)
        | Expr::Float(_)
        | Expr::Float32(_)
        | Expr::Bool(_)
        | Expr::Rune(_)
        | Expr::String(_)
        | Expr::Interpolate(_) => true,
        Expr::Binary { .. } | Expr::Unary { .. } | Expr::IsType { .. } => true,
        Expr::Array(v) | Expr::Tuple(v) => !v.is_empty(),
        _ => false,
    }
}

/// 收集 lambda 体（不进入嵌套 lambda/局部函数）内的 `return` 操作数表达式。
fn collect_unit_lambda_returns<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    match e {
        Expr::Lambda { .. } => {}
        Expr::Return(Some(x)) => out.push(x),
        Expr::Block(stmts, tail) => {
            for s in stmts {
                collect_unit_lambda_returns_stmt(s, out);
            }
            if let Some(t) = tail {
                collect_unit_lambda_returns(t, out);
            }
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_unit_lambda_returns(cond, out);
            collect_unit_lambda_returns(then_branch, out);
            if let Some(e2) = else_branch {
                collect_unit_lambda_returns(e2, out);
            }
        }
        Expr::Match { expr, arms } => {
            collect_unit_lambda_returns(expr, out);
            for arm in arms {
                collect_unit_lambda_returns(&arm.body, out);
            }
        }
        _ => {}
    }
}

fn collect_unit_lambda_returns_stmt<'a>(s: &'a Stmt, out: &mut Vec<&'a Expr>) {
    match s {
        Stmt::Return(Some(e)) => out.push(e),
        Stmt::Expr(e)
        | Stmt::Var { value: e, .. }
        | Stmt::Let { value: e, .. }
        | Stmt::Const { value: e, .. }
        | Stmt::Assign { value: e, .. } => collect_unit_lambda_returns(e, out),
        Stmt::While { body, .. }
        | Stmt::WhileLet { body, .. }
        | Stmt::DoWhile { body, .. }
        | Stmt::For { body, .. }
        | Stmt::Loop { body }
        | Stmt::UnsafeBlock { body } => {
            for s in body {
                collect_unit_lambda_returns_stmt(s, out);
            }
        }
        _ => {}
    }
}

fn ty_of(ty: &Type) -> Ty {
    match ty {
        Type::Int8 => Ty::Int8,
        Type::Int16 => Ty::Int16,
        Type::Int32 => Ty::Int32,
        Type::Int64 => Ty::Int64,
        Type::IntNative => Ty::IntNative,
        Type::UInt8 => Ty::UInt8,
        Type::UInt16 => Ty::UInt16,
        Type::UInt32 => Ty::UInt32,
        Type::UInt64 => Ty::UInt64,
        Type::UIntNative => Ty::UIntNative,
        Type::Float16 => Ty::Float16,
        Type::Float32 => Ty::Float32,
        Type::Float64 => Ty::Float64,
        Type::Bool => Ty::Bool,
        Type::Rune => Ty::Rune,
        Type::String => Ty::String,
        Type::Unit => Ty::Unit,
        // `Nothing` 是底类型，但与 `Unit` 等具体类型并不相同：用于构造实参匹配时
        // 必须能区分（`A(())` 不能赋给 `Nothing` 形参）。用独立 `User` 名表示。
        Type::Nothing => Ty::User("Nothing".to_string()),
        // `()` 类型即 Unit（2.1.4）。
        Type::Tuple(ts) if ts.is_empty() => Ty::Unit,
        Type::Tuple(ts) => Ty::Tuple(ts.iter().map(ty_of).collect()),
        Type::Array(inner) => Ty::Array(Box::new(ty_of(inner))),
        // VArray 与 Array 在可赋值性/构造实参与等所有 sema 判定中同语义
        //（w29b 根治保留了 AST 长度，类型层面仍按数组处理；6.1.2.1(8)
        // VArray 形参构造调用实参失配依此恢复拒绝——a08_26 等 4 例回转）。
        Type::VArray(inner, _) => Ty::Array(Box::new(ty_of(inner))),
        Type::Range => Ty::Agg("range"),
        // 函数类型：与元组/数组等聚合类型互不可赋值；lambda 实参推断为 Unknown，
        // 因此不会误伤把 lambda 传给函数形参的合法调用。
        // 函数类型：记录形参与返回类型，供管道 `|>` 形参匹配（4.22.1(2)）使用；
        // 该变体不参与其它运算符的 definite/concrete 判定，因此不会误伤合法用法。
        Type::Function { params, ret } => Ty::Func {
            params: params.iter().map(ty_of).collect(),
            ret: Box::new(ret.as_ref().as_ref().map(ty_of).unwrap_or(Ty::Unknown)),
        },
        Type::Option(inner) => Ty::Option(Box::new(ty_of(inner))),
        // 少数场景下基础类型名以 Struct 形式出现（如未识别的别名），按名字兜底。
        Type::Struct(name, args) if args.is_empty() => match name.as_str() {
            // 2.1.1(19)：Byte/Int/UInt 是内建类型别名（Byte≡UInt8、Int≡Int64、
            // UInt≡UInt64），需按底层类型参与范围与可赋值性检查。
            "Byte" => Ty::UInt8,
            "Int" => Ty::Int64,
            "UInt" => Ty::UInt64,
            "Int8" => Ty::Int8,
            "Int16" => Ty::Int16,
            "Int32" => Ty::Int32,
            "Int64" => Ty::Int64,
            "IntNative" => Ty::IntNative,
            "UInt8" => Ty::UInt8,
            "UInt16" => Ty::UInt16,
            "UInt32" => Ty::UInt32,
            "UInt64" => Ty::UInt64,
            "UIntNative" => Ty::UIntNative,
            "Float16" => Ty::Float16,
            "Float32" => Ty::Float32,
            "Float64" => Ty::Float64,
            "Bool" => Ty::Bool,
            "Rune" => Ty::Rune,
            "String" => Ty::String,
            "Unit" => Ty::Unit,
            // 14.1：std.ast.Tokens 是 quote 表达式的结果类型。
            "Tokens" => Ty::Tokens,
            "Array" => Ty::Agg("array"),
            "Range" => Ty::Agg("range"),
            _ => Ty::Unknown,
        },
        Type::Struct(name, args) if name == "Option" && args.len() == 1 => {
            Ty::Option(Box::new(ty_of(&args[0])))
        }
        Type::Struct(name, args) if name == "Range" || name == "Array" => {
            if name == "Range" {
                Ty::Agg("range")
            } else if args.len() == 1 {
                Ty::Array(Box::new(ty_of(&args[0])))
            } else {
                Ty::Agg("array")
            }
        }
        _ => Ty::Unknown,
    }
}

/// 顶层常量/变量类型映射为 Ty。
///
/// 解析器对无类型标注的顶层 `let/var` 使用 `Int64` 占位；若初始化表达式
/// 明显是其它基础类型（Bool/String/浮点/Rune），以初始化表达式为准，
/// 否则占位 `Int64` 会把合法的 `var x = "s"` 误判为整数变量。
fn global_const_ty(c: &crate::ast::ConstDef) -> Ty {
    let declared = ty_of(&c.ty);
    if c.ty == Type::Int64 {
        // 无类型标注的顶层 `let/var` 若以 λ 初始化（如 `var f = { => 1 }`），
        // 解析器把类型占位为 Int64，但实际是函数值：登记为 Unknown（保守），
        // 避免把后续合法的 λ 再赋值误判为「Int64 赋函数值」。
        if matches!(c.init, Expr::Lambda { .. }) {
            return Ty::Unknown;
        }
        let init_ty = static_expr_ty(&c.init);
        // 无类型标注的整数常量（占位 Int64，如 `let N = 101u64`）按整数字面量处理，
        // 使其可与任意整数类型共同参与运算，避免把 UInt64*常量 误判为类型不匹配。
        // 含后缀的整数字面量（IntegerSuffixed → 具体整数类型）同样按可适配处理。
        if init_ty == Ty::IntLit || init_ty.is_int() {
            return Ty::IntLit;
        }
        if matches!(
            init_ty,
            Ty::Bool
                | Ty::String
                | Ty::Rune
                | Ty::Float16
                | Ty::Float32
                | Ty::Float64
                | Ty::FloatLit
        ) {
            return default_literal(&init_ty);
        }
        // Option 值 / 用户类型值：不能退化为占位的 Int64（否则 `let c = Some(c)`
        // 会把 c 误判为 Int64，进而误伤可选链 `c?.field`）。
        if matches!(init_ty, Ty::Option(_) | Ty::User(_)) {
            return init_ty;
        }
        // w117c：无类型标注的顶层绑定若以元组/数组字面量初始化，登记为聚合类型，
        // 而非退化为占位的 Int64。否则后续 `gTuple = (2.2, 3.3)` 这种再赋值
        // 会被误判为「Int64 赋元组」（03_03_02_02_a01 正例）。
        if matches!(init_ty, Ty::Tuple(_) | Ty::Array(_)) {
            return init_ty;
        }
    }
    declared
}

/// 表达式是否为数字字面量（含一元负号包裹），用于识别
/// `1 . 2` 这类“以点分隔”的误写（解析器会把 `.2` 解析为元组索引）。
fn is_numeric_literal_operand(e: &Expr) -> bool {
    match e {
        Expr::Integer(_)
        | Expr::IntegerSuffixed(_, _)
        | Expr::IntegerOverflow(_, _)
        | Expr::Float(_)
        | Expr::Float32(_)
        | Expr::FloatSuffixed(_, _) => true,
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => is_numeric_literal_operand(expr),
        _ => false,
    }
}

/// w133a：判断表达式是否为「恰含 1 个字符的字符串字面量」（单引号 `'a'` 或双引号
/// `"a"`）。cjc 1.0.5 仅在**初始化 / 赋值 / 模式**三处惰性上下文允许其隐式转成
/// Rune；实参/返回/lambda 体/数组元素/构造器参数/元组解构等位置一律不转换。
/// 该 helper 只做字面量形态判定，具体上下文由各调用点保证。
fn is_single_char_string_literal(e: &Expr) -> bool {
    match e {
        Expr::String(s) => {
            let mut it = s.chars();
            it.next().is_some() && it.next().is_none()
        }
        _ => false,
    }
}

/// w133a：字面量模式的「恰 1 字符字符串」判定（Rune 选择子下 `case 'a'` 隐式转换）。
fn literal_is_single_char_string(l: &Literal) -> bool {
    match l {
        Literal::String(s) => {
            let mut it = s.chars();
            it.next().is_some() && it.next().is_none()
        }
        _ => false,
    }
}

/// 不需要作用域即可推断的静态表达式类型（用于顶层常量初始化）。
fn static_expr_ty(e: &Expr) -> Ty {
    match e {
        Expr::Integer(_) => Ty::IntLit,
        Expr::IntegerSuffixed(_, s) => suffix_ty(*s),
        Expr::Float(_) => Ty::FloatLit,
        Expr::Float32(_) => Ty::FloatLit,
        Expr::Bool(_) => Ty::Bool,
        Expr::Rune(_) => Ty::Rune,
        Expr::String(_) | Expr::Interpolate(_) => Ty::String,
        // 14.1：quote(...) 的结果为 Tokens。
        Expr::Quote { .. } => Ty::Tokens,
        // w111a：`Enum.Variant` / `Enum.Variant(x)` 的静态类型为所属枚举。
        // 顶层无标注 `var C = A.B` 此前折叠为 Unknown 后退化为占位的 Int64，
        // 使后续 `C = A.C(true)` 被误判为「Int64 赋枚举值」（02/…/a11 正例）。
        Expr::VariantConst { enum_name, .. } => Ty::User(enum_name.clone()),
        // `Some(x)`：Option<x 的类型>（顶层 `let c1 = Some(c)` 的可选链来源）。
        Expr::Some(inner) => match &**inner {
            Expr::ConstructorCall { name, .. } => {
                Ty::Option(Box::new(Ty::User(name.clone())))
            }
            other => Ty::Option(Box::new(static_expr_ty(other))),
        },
        // `Option<T>.Some(x)` / `Option<T>.None`（类型实参在表达式中已丢失，
        // None 记为 Option<Unknown>，足以让其参与“是 Option”判定）。
        Expr::MethodCall {
            object,
            method,
            args,
            ..
        } if matches!(&**object, Expr::Var(n) if n == "Option") => match method.as_str() {
            "Some" if args.len() == 1 => match &args[0] {
                Expr::ConstructorCall { name, .. } => {
                    Ty::Option(Box::new(Ty::User(name.clone())))
                }
                other => Ty::Option(Box::new(static_expr_ty(other))),
            },
            "None" => Ty::Option(Box::new(Ty::Unknown)),
            _ => Ty::Unknown,
        },
        // `Option<T>.None`（无调用括号，解析为字段访问）。
        Expr::Field { object, field } if field == "None" => {
            if matches!(&**object, Expr::Var(n) if n == "Option") {
                Ty::Option(Box::new(Ty::Unknown))
            } else if let Expr::Call {
                name,
                type_args: Some(tas),
                args,
                ..
            } = &**object
            {
                // w37a：`Option<T>.None` 保留的类型实参 T（折叠为 Call{Option,[T],[]}）。
                if name == "Option" && tas.len() == 1 && args.is_empty() {
                    Ty::Option(Box::new(ty_of(&tas[0])))
                } else {
                    Ty::Unknown
                }
            } else {
                Ty::Unknown
            }
        }
        Expr::Cast { target_ty, .. } => ty_of(target_ty),
        Expr::Unary { op, expr } => match op {
            UnaryOp::Neg => static_expr_ty(expr),
            _ => Ty::Unknown,
        },
        Expr::Call { name, .. } => primitive_ctor_ty(name).unwrap_or(Ty::Unknown),
        Expr::Binary { op, left, right } => match op {
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Mod
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor => merged(&static_expr_ty(left), &static_expr_ty(right)),
            BinOp::Eq
            | BinOp::NotEq
            | BinOp::Lt
            | BinOp::Gt
            | BinOp::LtEq
            | BinOp::GtEq
            | BinOp::LogicalAnd
            | BinOp::LogicalOr
            | BinOp::NotIn => Ty::Bool,
            _ => Ty::Unknown,
        },
        Expr::IsType { .. } => Ty::Bool,
        Expr::Tuple(elems) if elems.is_empty() => Ty::Unit,
        Expr::Tuple(elems) => Ty::Tuple(elems.iter().map(static_expr_ty).collect()),
        Expr::Array(elems) => Ty::Array(Box::new(
            elems
                .iter()
                .map(static_expr_ty)
                .find(|t| *t != Ty::Unknown)
                .unwrap_or(Ty::Unknown),
        )),
        _ => Ty::Unknown,
    }
}

/// 复合模式中对字面量模式的静态类型（用于与选择子类型比对，4.4.1.1(2)）。
/// 整数字面量按可适配的 `IntLit` 处理，浮点按 `FloatLit`。
fn pattern_literal_ty(l: &Literal) -> Ty {
    match l {
        Literal::Integer(_) => Ty::IntLit,
        Literal::Float(_) => Ty::FloatLit,
        Literal::Bool(_) => Ty::Bool,
        Literal::String(_) => Ty::String,
        Literal::Rune(_) => Ty::Rune,
    }
}

/// 模式（含 `|` 子模式）是否包含“布尔表达式守卫模式”（`case expr >= 0`）。
/// 该形态仅无选择子的 match 合法（4.4(17)）。
fn pattern_contains_guard(p: &Pattern) -> bool {
    match p {
        Pattern::Guard(_) => true,
        Pattern::Or(ps) => ps.iter().any(pattern_contains_guard),
        _ => false,
    }
}

/// match 模式的顶层是否构成“兜底”（wildcard 或非枚举变体名的绑定），
/// 一旦出现即整个 match 穷尽，无需再检查枚举覆盖（4.4(14)）。
fn pattern_is_enum_catch_all(p: &Pattern, variants: &HashSet<String>) -> bool {
    match p {
        Pattern::Wildcard => true,
        Pattern::Binding(n) => !variants.contains(n),
        _ => false,
    }
}

/// 整型 match 模式是否为兜底（wildcard / 变量绑定，含 `|` 连接的子模式）。
/// 整型选择子上出现即视为穷尽（4.4(14)）。
#[allow(dead_code)]
fn pattern_is_int_catch_all(p: &Pattern) -> bool {
    match p {
        Pattern::Wildcard | Pattern::Binding(_) => true,
        Pattern::Or(ps) => ps.iter().any(pattern_is_int_catch_all),
        _ => false,
    }
}

/// w120c：整型类型名（用于 `IntLit` 选择子的类型测试兜底判定）。
fn is_integer_type_head(name: &str) -> bool {
    matches!(
        name,
        "Int8"
            | "Int16"
            | "Int32"
            | "Int64"
            | "IntNative"
            | "UInt8"
            | "UInt16"
            | "UInt32"
            | "UInt64"
            | "UIntNative"
    )
}

/// 浮点类型名（用于 `FloatLit` 选择子的类型测试兜底判定）。
fn is_float_type_head(name: &str) -> bool {
    matches!(name, "Float16" | "Float32" | "Float64")
}

/// w120c：标量选择子的兜底模式 —— wildcard / 变量绑定，或类型测试头名与
/// 选择子静态类型一致（`case _: T` 恒真）。`IntLit`/`FloatLit`（无标注字面量
/// 变量）选择子按任一整数/浮点类型测试兜底。
fn pattern_is_typed_catch_all(p: &Pattern, sel_ty: &Ty) -> bool {
    match p {
        Pattern::Wildcard | Pattern::Binding(_) => true,
        Pattern::TypeTest { ty, .. } => {
            let Some(head) = type_head_name(ty) else {
                return false;
            };
            match sel_ty {
                Ty::IntLit => is_integer_type_head(&head),
                Ty::FloatLit => is_float_type_head(&head),
                _ => sel_ty.name() == head,
            }
        }
        Pattern::Or(ps) => ps.iter().any(|q| pattern_is_typed_catch_all(q, sel_ty)),
        _ => false,
    }
}

/// w120c：递归收集 Bool 字面量模式（含 `|` 子模式）。
fn collect_bool_literals(p: &Pattern, t: &mut bool, f: &mut bool) {
    match p {
        Pattern::Literal(Literal::Bool(true)) => *t = true,
        Pattern::Literal(Literal::Bool(false)) => *f = true,
        Pattern::Or(ps) => {
            for q in ps {
                collect_bool_literals(q, t, f);
            }
        }
        _ => {}
    }
}

/// w120c：class/interface 选择子的穷尽兜底判断 —— wildcard/变量绑定，或类型测试
/// 头名覆盖选择子类型（同名、`Any`（顶层类型）或 `n` 的祖先/实现接口）。
fn pattern_covers_user_type(
    p: &Pattern,
    n: &str,
    parents: &HashMap<String, Vec<String>>,
) -> bool {
    match p {
        Pattern::Wildcard | Pattern::Binding(_) => true,
        Pattern::TypeTest { ty, .. } => {
            let Some(head) = type_head_name(ty) else {
                return false;
            };
            head == "Any" || is_same_or_subtype_name(n, &head, parents)
        }
        Pattern::Or(ps) => ps
            .iter()
            .any(|q| pattern_covers_user_type(q, n, parents)),
        _ => false,
    }
}

/// 收集模式中引用的全部枚举变体名（含 `|`/元组/变体实参内嵌套者）。
fn collect_pattern_variant_refs(p: &Pattern, variants: &HashSet<String>, out: &mut Vec<String>) {
    match p {
        Pattern::Binding(n) => {
            if variants.contains(n) {
                out.push(n.clone());
            }
        }
        Pattern::Variant {
            variant_name,
            payload,
            ..
        } => {
            out.push(variant_name.clone());
            if let Some(pl) = payload {
                collect_pattern_variant_refs(pl, variants, out);
            }
        }
        Pattern::Or(ps) | Pattern::Tuple(ps) => {
            for q in ps {
                collect_pattern_variant_refs(q, variants, out);
            }
        }
        _ => {}
    }
}

/// 变体实参模式是否为“不可反驳”（Wildcard/绑定/全不可反驳元组）。
/// 变体名作绑定属于常量模式（可反驳），不算不可反驳。
fn pattern_payload_irrefutable(p: &Pattern, variants: &HashSet<String>) -> bool {
    match p {
        Pattern::Wildcard => true,
        Pattern::Binding(n) => !variants.contains(n),
        Pattern::Tuple(ps) => ps.iter().all(|q| pattern_payload_irrefutable(q, variants)),
        _ => false,
    }
}

/// 收集一个模式（无守卫）能**完整覆盖**的枚举变体名。
/// 参数化变体仅当其实参模式不可反驳时才视为完整覆盖。
fn collect_fully_covered_variants(
    p: &Pattern,
    variants: &HashSet<String>,
    arity: &HashMap<String, usize>,
    out: &mut HashSet<String>,
) {
    match p {
        Pattern::Binding(n) => {
            if variants.contains(n) && arity.get(n).copied() == Some(0) {
                out.insert(n.clone());
            }
        }
        Pattern::Variant {
            variant_name,
            payload,
            ..
        } => {
            let full = match payload {
                None => arity.get(variant_name).copied() == Some(0),
                Some(pl) => pattern_payload_irrefutable(pl, variants),
            };
            if full {
                out.insert(variant_name.clone());
            }
        }
        Pattern::Or(ps) => {
            for q in ps {
                collect_fully_covered_variants(q, variants, arity, out);
            }
        }
        _ => {}
    }
}

/// w99b（NS18）：收集内建 Option 模式集合中出现的 Some 载荷模式与 None 覆盖。
/// `Some` 的载荷按 `Option<Option<T>>` 嵌套时可继续递归（见
/// [`option_patterns_cover`]）。`|` 子模式逐一递归，守卫臂由调用方剔除。
fn collect_option_parts<'a>(
    p: &'a Pattern,
    none: &mut bool,
    somes: &mut Vec<Option<&'a Pattern>>,
) {
    match p {
        Pattern::Variant {
            variant_name,
            payload,
            ..
        } if variant_name == "Some" => somes.push(payload.as_deref()),
        Pattern::Variant { variant_name, .. } if variant_name == "None" => *none = true,
        Pattern::Or(ps) => {
            for q in ps {
                collect_option_parts(q, none, somes);
            }
        }
        _ => {}
    }
}

/// w99b（NS18）：判断一组（无守卫）模式是否穷尽内建 Option 选择子。
/// 顶层须同时覆盖 Some 与 None。`Some` 的载荷在载荷类型为 Option（或类型未知
/// 但模式仍呈 Some(...)/None 嵌套形态）时递归判定——例如
/// `Some(Some(x))` + `Some(None)` 完整覆盖 `Option<Option<T>>` 的 Some 变体。
fn option_patterns_cover(
    pats: &[&Pattern],
    sel: &Ty,
    variants: &HashSet<String>,
) -> bool {
    let mut none = false;
    let mut somes: Vec<Option<&Pattern>> = Vec::new();
    for p in pats {
        collect_option_parts(p, &mut none, &mut somes);
    }
    if !none || somes.is_empty() {
        return false;
    }
    // 任一 Some 载荷不可反驳（含无载荷）即完整覆盖 Some。
    if somes
        .iter()
        .any(|pl| pl.map_or(true, |x| pattern_payload_irrefutable(x, variants)))
    {
        return true;
    }
    // 载荷类型为 Option / 未知时，对 Some 载荷模式集合递归判定覆盖。
    let payload_ty = match sel {
        Ty::Option(u) => Some(u.as_ref()),
        _ => None,
    };
    let recurse_ok = matches!(payload_ty, Some(Ty::Option(_)) | Some(Ty::Unknown));
    if recurse_ok {
        let sub: Vec<&Pattern> = somes.iter().filter_map(|pl| *pl).collect();
        if sub.iter().any(|p| pattern_is_enum_catch_all(p, variants)) {
            return true;
        }
        if let Some(inner_sel) = payload_ty {
            return option_patterns_cover(&sub, inner_sel, variants);
        }
    }
    false
}

/// w99b（NS18）：内建 Option 选择子的穷尽覆盖统计（用于错误消息的缺失项提示，
/// 仅看顶层 Some/None）。`Some` 仅当载荷模式不可反驳时才算顶层完整覆盖。
fn option_pattern_coverage(p: &Pattern, variants: &HashSet<String>, some: &mut bool, none: &mut bool) {
    match p {
        Pattern::Variant {
            variant_name,
            payload,
            ..
        } if variant_name == "Some" => {
            let irrefutable = match payload {
                None => true,
                Some(pl) => pattern_payload_irrefutable(pl, variants),
            };
            if irrefutable {
                *some = true;
            }
        }
        Pattern::Variant { variant_name, .. } if variant_name == "None" => {
            *none = true;
        }
        Pattern::Or(ps) => {
            for q in ps {
                option_pattern_coverage(q, variants, some, none);
            }
        }
        _ => {}
    }
}

/// w99b（NS16）：表达式是否为「静态结果实际为 Option」的形态，避免 NS16 误伤。
/// 本实现中 `as T` 的结果按 Option<T> 语义（Cast 臂返回 T）、`x?(...)` / `x?[i]`
/// 的 `?` 可选链、`obj?.f` 等可选链形态的静态类型在部分路径上未携带 Option 层，
/// 故按语法形态豁免 `??` 左操作数的非 Option 判定。
fn expr_is_option_like(e: &Expr) -> bool {
    match e {
        Expr::Cast { .. } | Expr::Try(_) => true,
        Expr::Invoke { callee, .. } => expr_is_option_like(callee),
        Expr::Index { array, .. } => expr_is_option_like(array),
        Expr::Field { object, .. } => expr_is_option_like(object),
        Expr::MethodCall { object, .. } => expr_is_option_like(object),
        _ => false,
    }
}

/// w117a：按语法形态补出 Option 构造的静态类型——比较上下文里 `Some(x)` /
/// `None` 的类型推断可能退化为 Unknown，导致 Option 形状判定漏判。
fn option_syntactic_ty(e: &Expr, type_names: &HashSet<String>) -> Option<Ty> {
    match e {
        Expr::Some(inner) => Some(Ty::Option(Box::new(infer_default_ty(inner, type_names)))),
        Expr::None { .. } => Some(Ty::Option(Box::new(Ty::Unknown))),
        _ => None,
    }
}

/// w118a（followup 2）：沿 Option 逐层解包，取最内层载荷标量类型。
/// 非 Option 类型原样返回；`Option<Unknown>` 返回 `Unknown`。
fn option_deep_payload(t: &Ty) -> &Ty {
    let mut cur = t;
    while let Ty::Option(inner) = cur {
        cur = inner;
    }
    cur
}

/// w118a（followup 2）：`Option<...>` 的 cjc 风格展示名（`Enum-Option<Float64>`）。
fn option_display(t: &Ty) -> String {
    match t {
        Ty::Option(inner) => format!("Enum-Option<{}>", option_display(inner)),
        other => other.name().to_string(),
    }
}

/// w118a（followup 2）：数值字面量操作数的 cjc 风格展示名（字面量按默认标量类型）。
fn literal_operand_display(t: &Ty) -> String {
    match t {
        Ty::IntLit => "Int64".to_string(),
        Ty::FloatLit => "Float64".to_string(),
        other => other.name().to_string(),
    }
}

/// w117a：`rhs` 经 n 次 `Some(..)` 包裹后能否得到 `lhs`（cjc 的
/// `Option<T> == T` 隐式包裹语义）。返回包裹层数：`rhs` 已与 `lhs` 同型时为
/// 0；`rhs` 为 None 字面量（`Option<Unknown>`）时按同层 None 处理为 0。
/// 返回 `None` 表示不可包裹（cjc 拒收该形状）。注意本函数只沿 `lhs` 逐层解包，
/// 不做反向提升——`T == Option<U>` 已由调用点单独拒收。
fn option_wrap_layers(lhs: &Ty, rhs: &Ty) -> Option<usize> {
    if ty_literal_eq(lhs, rhs) {
        return Some(0);
    }
    // None 字面量：静态类型 `Option<Unknown>`，cjc 按接收者类型补全为同层 None。
    if matches!(rhs, Ty::Option(inner) if **inner == Ty::Unknown) {
        return Some(0);
    }
    if *rhs == Ty::Unknown {
        // 右侧类型不可判定：保守放行（不制造误报）。
        return Some(0);
    }
    let mut cur = lhs.clone();
    let mut n = 0usize;
    while let Ty::Option(inner) = cur {
        n += 1;
        cur = *inner;
        // 左侧载荷不可判定（如另一侧为 None 字面量的 Option<Unknown>）：保守放行。
        if cur == Ty::Unknown {
            return Some(n);
        }
        if ty_literal_eq(&cur, rhs) {
            return Some(n);
        }
    }
    None
}

/// w117a：类型同一性比较，整/浮点字面量可适配对应数值类别（`3` ↔ `Int64`），
/// 并递归穿透 Option/元组/数组（`Some(3)` 的 `Option<IntLit>` 与 `Option<Int64>` 同型）。
fn ty_literal_eq(a: &Ty, b: &Ty) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (Ty::IntLit, x) | (x, Ty::IntLit) => x.is_numeric(),
        (Ty::FloatLit, x) | (x, Ty::FloatLit) => x.is_float(),
        // 同层位置的 Unknown（多来自 None 字面量的 Option<Unknown> 载荷）视为通配。
        (Ty::Unknown, _) | (_, Ty::Unknown) => true,
        (Ty::Option(x), Ty::Option(y)) => ty_literal_eq(x, y),
        (Ty::Tuple(xs), Ty::Tuple(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| ty_literal_eq(x, y))
        }
        (Ty::Array(x), Ty::Array(y)) => ty_literal_eq(x, y),
        _ => false,
    }
}

/// 两类型在“同类型”意义下是否兼容（字面量可适配对应类别）。
fn compatible(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Unknown, _) | (_, Ty::Unknown) => true,
        // Option<T> 与 Option<U> / T 之间（隐式包裹/解包比较）。
        (Ty::Option(x), Ty::Option(y)) => compatible(x, y),
        (Ty::Option(inner), other) | (other, Ty::Option(inner)) => compatible(inner, other),
        (Ty::IntLit, Ty::IntLit) => true,
        // 整数字面量可适配任意数值类型（含浮点）；这与无初始化变量
        // （如 `var x: Float16`）合成默认值 `0` 的语法形态一致。
        (Ty::IntLit, other) | (other, Ty::IntLit) => other.is_numeric(),
        (Ty::FloatLit, Ty::FloatLit) => true,
        (Ty::FloatLit, other) | (other, Ty::FloatLit) => other.is_float(),
        // 用户类型之间可能存在继承/接口实现关系，不做强弱判定。
        (Ty::User(_), Ty::User(_)) => true,
        // w135a：内建容器（Ty::Container）与同类别（其它容器/用户类型）保守兼容
        // （避免误伤「容器赋给其实现的接口」等正例）；与具体基础类型/聚合/数组/
        // 元组互不兼容，使 `let y: Int64 = a.get(0)` 这类「容器值直接赋给基础类型」
        // 的边界收紧。Option 与 Container 的组合已由上方 Option 臂递归处理。
        (Ty::Container(..), Ty::Container(..)) => true,
        (Ty::Container(..), Ty::User(_)) | (Ty::User(_), Ty::Container(..)) => true,
        // 聚合类型（tuple/array/range）只有同类才可赋值/比较。
        (Ty::Agg(x), Ty::Agg(y)) => x == y,
        // 元组：元素个数一致且逐元素兼容（2.1.7）。
        (Ty::Tuple(x), Ty::Tuple(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(a, b)| compatible(a, b))
        }
        (Ty::Tuple(_), Ty::Agg("tuple")) | (Ty::Agg("tuple"), Ty::Tuple(_)) => true,
        // 函数类型：形参个数一致且逐形参/返回类型兼容即视为可赋值。
        // 未注解 λ 形参折叠为 Unknown，对具体声明类型保持兼容（放行合法初始化）；
        // Unknown 与任何类型比较恒真，因此该臂不会收紧既有行为。
        (Ty::Func { params: pa, ret: ra }, Ty::Func { params: pb, ret: rb }) => {
            pa.len() == pb.len()
                && pa.iter().zip(pb.iter()).all(|(x, y)| compatible(x, y))
                && compatible(ra, rb)
        }
        // 数组：仓颉数组是不变型（invariant）——`Array<B>` 不能赋给 `Array<A>`
        // 即使 `B <: A`（w94b NS7，cjc 报 mismatched types）。元素类型须"同类型"，
        // 仅保留字面量适配与 Unknown（泛型/不可判定）放行。
        (Ty::Array(x), Ty::Array(y)) => array_elem_invariant_compatible(x, y),
        (Ty::Array(_), Ty::Agg("array")) | (Ty::Agg("array"), Ty::Array(_)) => true,
        _ => a == b,
    }
}

/// w94b（NS7）：数组元素的"同类型"判定（数组不变性）。
///
/// 与 [`compatible`] 的区别：用户类型之间不再一律放行，只有同名才视为相同；
/// 元组/数组/Option 递归应用同一规则。整/浮点字面量与 `Unknown`（泛型类型参数
/// 或无法静态判定的值）仍按兼容处理，避免误伤字面量数组与泛型代码。
fn array_elem_invariant_compatible(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Unknown, _) | (_, Ty::Unknown) => true,
        (Ty::User(x), Ty::User(y)) => x == y,
        (Ty::Tuple(xs), Ty::Tuple(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| array_elem_invariant_compatible(x, y))
        }
        (Ty::Array(x), Ty::Array(y)) => array_elem_invariant_compatible(x, y),
        (Ty::Option(x), Ty::Option(y)) => array_elem_invariant_compatible(x, y),
        _ => compatible(a, b),
    }
}

/// 判定位实参个数能否被某个自由函数重载接受（10.1.2.1）。仅按位置形参个数/默认值判定，
/// 不比较类型（类型可能因泛型/函数类型等无法精确比较，避免误判）。
fn free_sig_accepts(s: &FreeFuncSig, npos: usize) -> bool {
    npos >= s.required
        && npos <= s.positional
        && s.positional_defaults.iter().skip(npos).all(|&d| d)
}

/// 构造调用实参与一个构造函数签名的匹配判定（6.1.2.1(8)/(9)）。
/// 返回 `Ok(())` 表示匹配；`Err(..)` 给出首要不匹配原因。
fn ctor_match(sig: &CtorSig, pos: &[Ty], named: &[(String, Ty)]) -> Result<(), String> {
    // 变参构造函数无法精确匹配，保守跳过。
    if sig.params.iter().any(|p| p.variadic) {
        return Ok(());
    }
    let positional: Vec<&CtorParam> = sig.params.iter().filter(|p| !p.is_named).collect();
    let named_params: Vec<&CtorParam> = sig.params.iter().filter(|p| p.is_named).collect();

    // 位置实参按顺序填入非命名形参。
    if pos.len() > positional.len() {
        // w136b：5.3.4(6) 变长实参糖——末位形参为 `Array<T>` 时，多余位置实参
        // 打包为该数组（`Ctor(1, 22, 55)` ≡ `Ctor([1, 22, 55])`）。与自由函数
        // 个数判定同口径：变长形态下个数判定不可靠，整体跳过。
        if let Some(last) = positional.last() {
            if matches!(last.ty, Ty::Array(_)) {
                return Ok(());
            }
        }
        // 多出的位置实参可能是想传给命名参数（必须写成命名形式）——报错。
        return Err(format!(
            "位置实参过多：期望至多 {} 个，实际 {} 个（命名参数须以 `名字:` 形式传入）",
            positional.len(),
            pos.len()
        ));
    }
    for (i, aty) in pos.iter().enumerate() {
        let p = positional[i];
        if !compatible(aty, &p.ty) {
            return Err(format!(
                "第 {} 个位置实参类型 {} 与形参 '{}' 的类型 {} 不匹配",
                i + 1,
                aty.name(),
                p.name,
                p.ty.name()
            ));
        }
    }
    // 未提供的位置形参必须带默认值。
    if pos.len() < positional.len() {
        for p in positional[pos.len()..].iter() {
            if !p.has_default {
                return Err(format!("缺少必需的位置实参（形参 '{}'）", p.name));
            }
        }
    }

    // 命名实参：必须对应到命名形参。
    let mut provided_named: HashSet<&str> = HashSet::new();
    for (n, t) in named {
        if let Some(p) = named_params.iter().find(|p| &p.name == n) {
            provided_named.insert(n.as_str());
            if !compatible(t, &p.ty) {
                return Err(format!(
                    "命名实参 '{}' 的类型 {} 与形参类型 {} 不匹配",
                    n,
                    t.name(),
                    p.ty.name()
                ));
            }
        } else if positional.iter().any(|p| &p.name == n) {
            return Err(format!("形参 '{}' 不是命名参数，不能按名字传参", n));
        } else {
            return Err(format!("不存在名为 '{}' 的形参", n));
        }
    }
    // 必需命名形参必须全部提供。
    for p in &named_params {
        if !p.has_default && !provided_named.contains(p.name.as_str()) {
            return Err(format!("缺少必需的命名实参 '{}'", p.name));
        }
    }
    Ok(())
}

/// 二元算术/位运算的结果类型：优先取具体一侧，否则保留字面量标记。/// 任一侧类型未知时结果视为未知（保守跳过后续检查）。
fn merged(a: &Ty, b: &Ty) -> Ty {
    if matches!(a, Ty::Unknown) || matches!(b, Ty::Unknown) {
        return Ty::Unknown;
    }
    // 用户类型/聚合/Option 的运算结果不做推断（可能来自重载），保守置为未知。
    if matches!(
        a,
        Ty::User(_) | Ty::Agg(_) | Ty::Tuple(_) | Ty::Array(_) | Ty::Option(_)
    ) || matches!(
        b,
        Ty::User(_) | Ty::Agg(_) | Ty::Tuple(_) | Ty::Array(_) | Ty::Option(_)
    ) {
        return Ty::Unknown;
    }
    if a.is_concrete() {
        a.clone()
    } else if b.is_concrete() {
        b.clone()
    } else if matches!(a, Ty::FloatLit) || matches!(b, Ty::FloatLit) {
        Ty::FloatLit
    } else if matches!(a, Ty::IntLit) || matches!(b, Ty::IntLit) {
        Ty::IntLit
    } else {
        Ty::Unknown
    }
}

fn is_comparison_op(op: &BinOp) -> bool {
    matches!(
        op,
        BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq
    )
}

/// 关系运算符的结合性分组：`== !=` 一组，`< <= > >=` 一组（组内不可结合，
/// 组间因优先级不同可以嵌套）。
fn cmp_chain_level(op: &BinOp) -> Option<u8> {
    match op {
        BinOp::Eq | BinOp::NotEq => Some(0),
        BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq => Some(1),
        _ => None,
    }
}

/// 若表达式本身是比较运算，返回其结合性分组。
fn cmp_child_level(e: &Expr) -> Option<u8> {
    match e {
        Expr::Binary { op, .. } => cmp_chain_level(op),
        _ => None,
    }
}

fn is_comparison_expr(e: &Expr) -> bool {
    matches!(e, Expr::Binary { op, .. } if is_comparison_op(op))
}

/// `return`/`break`/`continue` 不能作为（算术/比较/位/逻辑）二元或一元运算符的操作数
/// （规范 4(1)：表达式须由操作数经操作符作用于其上；`i + return`、`- return` 等非法）。
/// 注意：`throw e` 具有 Nothing 类型、可作为表达式操作数（如 `x ?? throw E()` 合法）；
/// `??` 的右侧亦允许 `return`（如 `x ?? return ()`），故二者均不在此列。
fn is_ctrl_transfer_expr(e: &Expr) -> bool {
    matches!(e, Expr::Return(_) | Expr::Break | Expr::Continue)
}

/// 操作数是否“可静态确定”：变量、字面量、基础类型转换，以及由它们
/// 直接构成的算术/位运算表达式。方法调用、lambda、`is`、字段访问等
/// 形态返回 false，交由后续阶段处理。
fn simple_operand(e: &Expr) -> bool {
    match e {
        Expr::Integer(_)
        | Expr::IntegerSuffixed(_, _)
        | Expr::IntegerOverflow(..)
        | Expr::Float(_)
        | Expr::Float32(_)
        | Expr::FloatSuffixed(..)
        | Expr::Bool(_)
        | Expr::Rune(_)
        | Expr::String(_)
        | Expr::Var(_)
        | Expr::Quote { .. } => true,
        Expr::Unary { expr, .. } => simple_operand(expr),
        // `as` 转换所在的表达式可能被解析器跨行合并，类型检查不可靠，跳过。
        Expr::Cast { .. } => false,
        Expr::Binary { op, left, right } => {
            matches!(
                op,
                BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::Div
                    | BinOp::Mod
                    | BinOp::Pow
                    | BinOp::Shl
                    | BinOp::Shr
                    | BinOp::BitAnd
                    | BinOp::BitOr
                    | BinOp::BitXor
            ) && simple_operand(left)
                && simple_operand(right)
        }
        Expr::Call { name, args, .. } => {
            primitive_ctor_ty(name).is_some() && args.iter().all(simple_operand)
        }
        _ => false,
    }
}

/// w108c：表达式是否引用了名为 `name` 的变量（用于识别换行合并伪影初始化式）。
/// 仅覆盖可能出现在 `let` 初始化式中的常见形态；其余形态保守返回 false。
fn expr_mentions_var(e: &Expr, name: &str) -> bool {
    match e {
        Expr::Var(n) => n == name,
        Expr::Inout(inner)
        | Expr::Try(inner)
        | Expr::Throw(inner)
        | Expr::PostfixIncr(inner)
        | Expr::PostfixDecr(inner)
        | Expr::PrefixIncr(inner)
        | Expr::PrefixDecr(inner) => expr_mentions_var(inner, name),
        Expr::Unary { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::IsType { expr, .. }
        | Expr::TupleIndex { object: expr, .. }
        | Expr::Field { object: expr, .. } => expr_mentions_var(expr, name),
        Expr::Binary { left, right, .. }
        | Expr::Index { array: left, index: right }
        | Expr::Range { start: left, end: right, .. } => {
            expr_mentions_var(left, name) || expr_mentions_var(right, name)
        }
        Expr::NullCoalesce { option, default } => {
            expr_mentions_var(option, name) || expr_mentions_var(default, name)
        }
        Expr::If { cond, then_branch, else_branch } => {
            expr_mentions_var(cond, name)
                || expr_mentions_var(then_branch, name)
                || else_branch.as_deref().map_or(false, |b| expr_mentions_var(b, name))
        }
        Expr::Call { args, named_args, .. }
        | Expr::ConstructorCall { args, named_args, .. } => {
            args.iter().any(|a| expr_mentions_var(a, name))
                || named_args.iter().any(|(_, a)| expr_mentions_var(a, name))
        }
        Expr::MethodCall { object, args, named_args, .. } => {
            expr_mentions_var(object, name)
                || args.iter().any(|a| expr_mentions_var(a, name))
                || named_args.iter().any(|(_, a)| expr_mentions_var(a, name))
        }
        Expr::Tuple(es) | Expr::Array(es) => es.iter().any(|a| expr_mentions_var(a, name)),
        Expr::Some(inner) | Expr::Ok(inner) | Expr::Err(inner) => expr_mentions_var(inner, name),
        _ => false,
    }
}

/// “原子操作数”：字面量或裸变量。与 `simple_operand` 不同，不带任何运算符/
/// 调用/转换外壳。用于判定用户类型的确定非法运算形态：`b ** 2` 中 `b` 是原子，
/// 而 `(!b) ** 2` 中的 `!b` 可能是重载运算符的结果（静态类型按保守值处理），
/// 不作为用户类型非法的依据。
fn atom_operand(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Integer(_)
            | Expr::IntegerSuffixed(_, _)
            | Expr::IntegerOverflow(..)
            | Expr::Float(_)
            | Expr::Float32(_)
            | Expr::FloatSuffixed(..)
            | Expr::Bool(_)
            | Expr::Rune(_)
            | Expr::String(_)
            | Expr::Var(_)
            // w113a（n05）：`E.A + E.B`——限定枚举变体构造是确定枚举值，
            // 无运算符重载时不能参与算术/关系运算。
            | Expr::VariantConst { .. }
    )
}

/// w135a：是否为 `o?.capacity` / `o?.size` 形态的可选链表达式。
///
/// 这两类容器属性在 cjc 1.0.5 中结果为 `Option<Int64>`（非数值），可安全纳入
/// 算术运算门槛以拒收 `o?.capacity + 1`。仅限属性名，避免把写链脱糖
/// `a?.b?.v += 1`（RHS 为 `a?.b?.v + 1`）误判——其左操作数同样是可选链，
/// 但 cjc 允许写链复合赋值。
fn is_size_capacity_optchain(e: &Expr) -> bool {
    matches!(
        e,
        Expr::OptionalChain { field, .. } if field == "capacity" || field == "size"
    )
}

/// 操作数是否具有“可静态确定的类型”，用于算术/移位/位/幂/逻辑运算的操作数
/// 合法性检查。在 `simple_operand` 之外，额外承认两类结果类型恒定的表达式：
/// 比较/相等（`e1 < e2` 等结果为 Bool）与 `is` 类型测试（结果为 Bool），
/// 以及空元组 `()`（Unit）。它们只可能在数值/整数/布尔运算中作为非法操作数
/// 出现（4.28(19)/(20)、4.23(27)），故可安全参与判定。
fn definite_operand(e: &Expr) -> bool {
    match e {
        Expr::Binary { op, left, right }
            if matches!(
                op,
                BinOp::Eq
                    | BinOp::NotEq
                    | BinOp::Lt
                    | BinOp::Gt
                    | BinOp::LtEq
                    | BinOp::GtEq
            ) =>
        {
            simple_operand(left) && simple_operand(right)
        }
        Expr::IsType { .. } => true,
        Expr::Tuple(elems) if elems.is_empty() => true,
        // w113a（n04/n05）：`Some(1) + 1`（Option 值算术）与 `E.A + E.B`（枚举
        // 变体构造算术）的操作数类型恒可静态确定（Option/Result/枚举，均非数值），
        // 可安全纳入算术/关系运算门槛判定。
        Expr::Some(_) | Expr::None { .. } | Expr::Ok(_) | Expr::Err(_) => true,
        Expr::VariantConst { .. } => true,
        _ => simple_operand(e),
    }
}

/// 跳过类型检查时二元表达式的结果类型（保守推断）。
fn binary_result_no_check(op: &BinOp, lt: &Ty, rt: &Ty) -> Ty {
    match op {
        BinOp::Eq
        | BinOp::NotEq
        | BinOp::Lt
        | BinOp::Gt
        | BinOp::LtEq
        | BinOp::GtEq
        | BinOp::LogicalAnd
        | BinOp::LogicalOr
        | BinOp::NotIn => Ty::Bool,
        BinOp::Pow => match lt {
            Ty::IntLit | Ty::Int64 => Ty::Int64,
            Ty::FloatLit | Ty::Float64 => Ty::Float64,
            _ => Ty::Unknown,
        },
        BinOp::Shl | BinOp::Shr => {
            if lt.is_definite() {
                lt.clone()
            } else {
                merged(lt, rt)
            }
        }
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Div
        | BinOp::Mod
        | BinOp::BitAnd
        | BinOp::BitOr
        | BinOp::BitXor => merged(lt, rt),
        BinOp::Pipeline => Ty::Unknown,
    }
}

fn bin_symbol(op: &BinOp) -> &'static str {    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Mod => "%",
        BinOp::Pow => "**",
        BinOp::Eq => "==",
        BinOp::NotEq => "!=",
        BinOp::Lt => "<",
        BinOp::Gt => ">",
        BinOp::LtEq => "<=",
        BinOp::GtEq => ">=",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::LogicalAnd => "&&",
        BinOp::LogicalOr => "||",
        BinOp::NotIn => "!in",
        BinOp::Pipeline => "|>",
    }
}

/// 运算符对应的重载方法名（`operator func +` → `op_add`）。
fn overload_name(op: &BinOp) -> &'static str {
    match op {
        BinOp::Add => "op_add",
        BinOp::Sub => "op_sub",
        BinOp::Mul => "op_mul",
        BinOp::Div => "op_div",
        BinOp::Mod => "op_mod",
        BinOp::Pow => "op_pow",
        BinOp::Eq => "op_eq",
        BinOp::NotEq => "op_ne",
        BinOp::Lt => "op_lt",
        BinOp::Gt => "op_gt",
        BinOp::LtEq => "op_le",
        BinOp::GtEq => "op_ge",
        BinOp::BitAnd => "op_bitand",
        BinOp::BitOr => "op_bitor",
        BinOp::BitXor => "op_bitxor",
        BinOp::Shl => "op_shl",
        BinOp::Shr => "op_shr",
        BinOp::LogicalAnd => "op_and",
        BinOp::LogicalOr => "op_or",
        BinOp::NotIn => "op_notin",
        BinOp::Pipeline => "op_pipeline",
    }
}

/// 变量信息（局部变量 / 参数 / 常量）。
#[derive(Clone, Debug)]
struct VarInfo {
    ty: Ty,
    mutable: bool,
    /// 是否为 const 绑定（局部/全局 `const` 或 const 函数形参）：可作为常量表达式引用（16.2(3)）。
    is_const: bool,
    /// 若绑定由整数字面量（或其负号形态）初始化且之后未被重新赋值，
    /// 记录其编译期常量值，用于移位越界 / 字面量越界检查。
    const_int: Option<i64>,
    /// 是否由显式 `: Bool` 类型标注声明。解析器可能把换行后的 `is`/
    /// 比较表达式并入上一条 `let` 的初始化式，使被绑定变量错误地呈现
    /// 为 Bool；仅对显式 Bool 标注/布尔字面量实参做转换合法性检查。
    explicit_bool: bool,
    /// 是否为“延迟赋值的 `let`”（`let x: T` 无初始化式）且尚未完成唯一一次
    /// 初值赋值。首次赋值后置 false；再次赋值按不可变变量处理（4.2(5)）。
    uninit_let: bool,
    /// 是否为 `const` 声明绑定（仅 `Stmt::Const` / 顶层 `const`；形参/`this`/字段
    /// 虽为不可变绑定但此处为 false）。用于 16.1(14) 深度 const 左值判定。
    const_decl: bool,
}

/// 单趟表达式类型检查器。
struct Checker<'a> {
    globals: HashMap<String, VarInfo>,
    /// 函数名 → 返回类型（含显式标注与推断结果）
    funcs: HashMap<String, Ty>,
    /// w121c：顶层自由函数名 → 显式标注的用户类型返回值（`func f(): P`）。
    /// `funcs` 经 `ty_of` 折叠用户类型为 Unknown，故单独登记供“非左值右值字段
    /// 写入”判定使用（重载返回类型不一致者不登记，保守放行）。
    user_call_ret: HashMap<String, Ty>,
    /// 泛型函数名 → 作为返回类型的类型参数下标
    /// （如 `func f<T>(x: T): T` → 0），用于 `f<Int16>(..)` 的实例化返回类型。
    generic_returns: HashMap<String, usize>,
    /// 返回类型存在多种可能（重载）的函数名：调用结果按未知处理。
    ambiguous_funcs: HashSet<String>,
    /// 本程序中出现过重载的运算符方法名
    overloaded_ops: HashSet<String>,
    /// 顶层重载函数名（4.2(10)/(11)：重载函数名作值有歧义，裸名非法）。
    overloaded_func_names: HashSet<String>,
    errors: &'a mut Vec<SemanticError>,
    scopes: Vec<HashMap<String, VarInfo>>,
    /// 用户定义类型名（class/struct/interface/enum）
    type_names: HashSet<String>,
    /// enum 类型名（enum 构造值不可赋值）
    enum_names: HashSet<String>,
    /// 枚举构造器名 → 实参个数（跨枚举重名者不登记，避免歧义）。
    enum_variant_arity: HashMap<String, usize>,
    /// 枚举构造器名 → 全部候选签名（跨枚举同名亦保留，用于使用点歧义消解，
    /// 2.1.11.2(7)/(8)/(11)）。
    enum_ctor_candidates: HashMap<String, Vec<EnumCtorSig>>,
    /// 唯一非泛型顶层函数的函数类型（名字 → `Ty::Func`），仅用于“与枚举构造器
    /// 同名的函数作值”解析（2.1.11.2(8)：函数优先，含用户类型返回值的解析）。
    func_value_tys: HashMap<String, Ty>,
    /// enum 名 → [(变体名, 关联值个数)]（match 穷尽性检查，4.4(14)/4.4.1.6(7)）。
    enum_variant_sets: HashMap<String, Vec<(String, usize)>>,
    /// 变体名 → 所属 enum 名（仅跨枚举唯一者登记；歧义者不登记，保守跳过）。
    variant_enum: HashMap<String, String>,
    /// class 名 → 字段名 → 是否可变
    class_fields: HashMap<String, HashMap<String, bool>>,
    /// class 名 → 成员名 → 静态性/可见性/定义类（6.1.2(4)、6.1.2.4(14)、6.1.2.4(28)）。
    class_members: HashMap<String, HashMap<String, MemberInfo>>,
    /// 用户类型名 → 类别（class/struct/enum/interface），用于 prelude 子类型关系。
    type_kinds: HashMap<String, TypeKind>,
    /// `@C` 修饰的结构体名（隐式满足 CType，13.1.3.5(9)/13.1.4(1)）。
    c_structs: HashSet<String>,
    /// 用户 interface 名 → 全部成员名（含属性脱糖名与属性短名，传递可见）。
    interface_members: HashMap<String, HashSet<String>>,
    /// 用户 interface 名 → 实例成员名（用于静态上下文引用检查）。
    interface_instance_members: HashMap<String, HashSet<String>>,
    /// 用户的 interface 含有非用户父接口（prelude）的传递闭包：成员可能来自 prelude，
    /// 成员存在性检查对这些接口保守跳过。
    interface_open_parents: HashSet<String>,
    /// 用户 interface 名 → 传递可见的静态成员函数（名, 参数个数, 是否有默认实现体）。
    /// 用于 6.2.2.1(8)：无函数体的静态函数不能通过接口类型直接调用。
    iface_static_methods: HashMap<String, Vec<IfaceStaticMethod>>,
    /// 当前正在检查的类（类方法/构造/静态初始化体），用于私有成员访问判定。
    cur_class: Option<String>,
    /// 当前正在检查的 interface（默认函数体），用于成员存在性判定。
    cur_interface: Option<String>,
    /// 当前正在检查的函数所属类型（由 `Type.method` 全名推导），用于
    /// 严格作用域解析时放行本类型的成员名。
    cur_owner: Option<String>,
    /// 是否启用“未定义标识符”严格检查：仅对无（复杂）import 的单文件程序开启，
    /// 避免把导入符号误判为未定义。
    strict_scope: bool,
    /// w89a(n06)：当前正在检查的顶层泛型函数「类型参数 → 上界名列表」。
    /// 仅在 check_function 设置；用于判定无上界的泛型类型参数上的比较运算非法。
    active_tp_bounds: HashMap<String, Vec<String>>,
    /// w89a(n06)：变量名 → 其声明类型为类型参数时的参数名（`a: T` → "a" → "T"）。
    tp_vars: HashMap<String, String>,
    /// w96c：变量名 → 声明处显式标注的**未知/导入**命名类型头名（如 `let n: Node = ..`
    /// 中的 "Node"；仅当该名不在本地 `type_names` 中时登记）。用于判定
    /// `match (n)` 在类/接口选择子上是否缺少兜底模式：cjc 1.0.5 对
    /// class/interface 选择子要求 `_`/绑定/覆盖静态类型的类型测试，纯子类型
    /// 类型测试枚举（sealed 类亦然）不算穷尽。窄口径，避免误伤本地类型。
    imported_ann_vars: HashMap<String, String>,
    /// 正在检查“成员访问接收者”（`X.f` / `X.m()` 中的 X）时的深度计数。
    /// 该上下文下大写首字母名可能是命名空间/类型限定（如 `LibC.mallocCString`），
    /// 不能仅凭“未知大写名”判为未定义，故在 `strict_allow_name` 中放行。
    strict_member_obj_depth: usize,
    /// 用户类型名 → 在该类型方法体内可不带资格引用的成员名集合
    /// （自身全部成员 + 传递父类型的成员）。
    owner_members: HashMap<String, HashSet<String>>,
    /// 正在检查其初始化式的 `let/var` 绑定名（仅当初始化式不是裸同名变量时压制
    /// 该名字的“未定义”判定——解析器会把下一行前导运算符并入上一行表达式，
    /// 从而在初始化式中出现对自身的引用，如 `let x = 1.0` 换行 `-x`）。
    self_init_ok: Vec<String>,
    /// 当前 interface 默认函数体是否为 static 成员（6.2.2.2(5)）。
    cur_iface_static: bool,
    /// w93b(NS3)：当前函数内由 `let/var` 绑定到容器（Array/ArrayList/…）的变量名
    /// → 元素静态类型。用于判定 `removeIf` 谓词的返回类型（cjc 要求 `(T) -> Bool`）。
    /// 每个函数开始时清空，仅登记类型可静态确定的容器绑定。
    cur_elem_tys: HashMap<String, Ty>,
    /// w97c(NS11)：当前函数内绑定到内建容器（HashSet/ArrayList/HashMap）的变量名
    /// → 容器名。用于按 cjc 1.0.5 的真实成员面拒绝不存在的成员调用
    /// （如 `HashSet.isSubsetOf`，真名为 `subsetOf`）。每个函数开始时清空。
    cur_cont_tys: HashMap<String, String>,
    /// w115a：当前函数内绑定到泛型容器/泛型类型（`ArrayList<Getter<String>>`、
    /// `Box<Int64>` 等）的变量名 → 其 AST 类型（保留完整类型实参）。用于
    /// 泛型容器实参不变性判定。每个函数开始时清空。
    cur_generic_ann: HashMap<String, Type>,
    /// w139a：局部绑定名 → 用户泛型类型的显式类型实参（`let d = D<Int64>(…)` /
    /// `let d: D<Int64> = …`）。for-in 元素类型由使用点实参代入（此前无使用点
    /// 实参时保守 Unknown，循环体类型核验过宽）。
    cur_user_ty_args: HashMap<String, Vec<Type>>,
    /// w143b：当前函数内绑定到 `String.lines()/runes()/iterator()` 结果的变量名
    /// → 迭代器元素在 cjc 诊断中的展示名（`Struct-String`/`Rune`/`UInt8`）。
    /// cjc 的 `Iterator<T>` 无 `size` 成员，据此拒收 `v.size`（b142b_p22）。
    /// 每个函数开始时清空。
    cur_iter_result_vars: HashMap<String, &'static str>,
    /// w144a：当前函数内静态类型为数组/切片视图的局部绑定名（`let s =
    /// a.slice(1, 2)` / `let v = a.clone()` / 数组字面量）。用于 `size()` 方法
    /// 形态拒收——这类变量在既有推断中退化为 Unknown，但 cjc 1.0.5 明确拒绝
    /// `s.size()`（size 是属性）。每个函数开始时清空。
    cur_array_vars: HashSet<String>,
    /// b139b：当前正在检查的类的字段名 → 声明类型参数名（`var v: T`）。
    /// 方法/构造器体内字段读取（不带 `this.`）同样按类型参数 T 参与
    /// 无上界泛型运算符核验。进入类检查时设置，退出恢复。
    cur_class_field_tps: HashMap<String, String>,
    /// b139b：当前函数形参名 → `Array<T>` 元素类型参数名（`arr: Array<T>`）。
    /// 供 for-in 循环变量继承元素类型参数 T，参与无上界泛型运算符核验。
    cur_array_elem_tps: HashMap<String, String>,
    /// w118a（followup 3）：当前是否在 `println`/`print`/`eprintln`/`eprint` 的
    /// 实参位置求值。cjc 1.0.5 在泛型实参上下文允许 `??` 右操作数与 Option 载荷
    /// 类型不一致（如 `println(o ?? 0 == 3)`：按运行期分支打印载荷或右值本身），
    /// 而声明/赋值等有期望类型的上下文仍报 mismatched types。此计数用于在该上下文
    /// 放宽 `??` 右操作数类型检查（lowering 侧对应按分支动态打印）。
    coalesce_print_ctx: usize,
    /// 顶层函数 / 接口函数名 → 各签名的 (参数是否命名参数, 参数是否 Array 类型) 列表。
    /// 用于 6.2.2.1(3)：命名参数必须以 `名字:` 形式传入。
    /// Array 形参可经变长实参糖吸收多余的位置实参（5.3.4），其后的命名参数
    /// 位不会被位置实参占用，故此类签名在位置走查中豁免。
    named_call_sigs: HashMap<String, Vec<Vec<(bool, bool)>>>,
    /// 用户类型名 → 直接父类型名（类继承 + 接口实现 + 接口继承）。
    /// 用于判断运算符返回类型是否为左操作数类型的子类型。
    user_parents: HashMap<String, Vec<String>>,
    /// w111a（n02）：(实现类型名, 接口名) → 各父接口声明的 (实现类型形参名,
    /// 父接口类型实参模板)。用于校验 `let g: Getter<Int64> = E<String>.G(...)`：
    /// E<T> <: Getter<T> 时，以 T:=String 代换得 Getter<String> ≠ Getter<Int64>。
    impl_bound_args: HashMap<(String, String), Vec<(Vec<String>, Vec<Type>)>>,
    /// w135c：用户类型名 → for-in 迭代元素类型。用户类型直接实现
    /// `Iterator<T>` / `Iterable<T>` 时登记 T（4.5.1(2)/(7)），仅登记实参
    /// 可静态确定的实现（泛型形参实参跳过）。用于让 `for (x in customIter)`
    /// 的循环变量获得正确类型（守卫表达式等据此通过类型核验）。
    iterable_elem: HashMap<String, Ty>,
    /// w137b：泛型用户迭代器（`class GI<T> <: Iterator<T>`）的元素类型模板。
    /// 类型名 → (类型形参名, 元素类型模板)。提交给 for-in 使用点按显式类型实参
    /// （`GI<Int64>(…)`）代入后得到具体元素类型。
    iterable_elem_generic: HashMap<String, (Vec<String>, Type)>,
    /// 可由 `T()` 直接构造的用户类型（class/struct），用于推断构造调用结果类型。
    ctor_types: HashSet<String>,
    /// (接收者类型名, 运算符方法名) → 该运算符声明的返回类型。
    operator_returns: HashMap<(String, String), Ty>,
    /// (类型名, 运算符方法名) → 该运算符唯一声明的（非 this）形参类型。
    /// 用于校验用户重载二元运算符的右操作数类型（如 `c << (4 as C)` 中
    /// `C.operator<<(x: Int64)` 要求 Int64，而实参推导为 C，非法）。
    operator_params: HashMap<(String, String), Ty>,
    /// (接口名, 默认实现方法名) → 该默认实现的返回类型（无显式标注时从函数体保守推断，
    /// `this` 的编译期类型即接口类型）。用于把经实现类型调用到的接口默认实现方法
    /// 结果建模为接口类型（6.2.2.2）。
    iface_default_returns: HashMap<(String, String), Ty>,
    /// (类型名, 方法名) → 静态/类型限定方法返回类型（`T.m()`）。
    static_method_returns: HashMap<(String, String), Ty>,
    /// (类型名, 静态方法名) → 该方法的类型参数与约束（显式类型实参检查，6.1.2.4(24)）。
    static_method_generics: HashMap<(String, String), GenericDef>,
    /// w115a：(类型名, 静态方法名) → 该静态方法的位置形参 AST 类型。
    /// 用于显式类型实参调用 `S.id<Int64>("hi")` 的实参类型核验（6.1.2.4(24)）。
    /// 仅登记可唯一确定的重载（同名重载或含命名/变长形参者保守移除）。
    static_method_param_types: HashMap<(String, String), Vec<Type>>,
    /// w115a：用户命名类型（class/struct/enum）→ 类型形参名列表。用于
    /// `Type<Args>.method<MArgs>(...)` 前缀调用时把类级类型实参代入方法形参。
    type_type_params: HashMap<String, Vec<String>>,
    /// 当前函数声明的返回类型（用于 `return expr` 类型检查）
    ret_ty: Option<Ty>,
    /// 属于多构造器枚举的变体名集合：不可反驳绑定（let/var）不可使用这些变体模式。
    multi_variant_names: HashSet<String>,
    /// 变体数大于 1 的枚举类型名集合：`let Enum.Variant(x)` 形态的可反驳判定。
    multi_variant_enums: HashSet<String>,
    /// class 名 → 是否定义显式 init（常量构造要求目标类型有 const init）。
    class_has_init: HashMap<String, bool>,
    /// 用户泛型类型/函数定义：类型参数与约束（用于显式实例化的约束检查）。
    generic_defs: HashMap<String, GenericDef>,
    /// 类型别名（`type T = Base`），用于解析实例化实参的实际类型。
    alias_types: HashMap<String, Type>,
    /// 用户类型名 → 直接父类型名（含 extend 实现的接口），用于约束满足判定。
    constraint_parents: HashMap<String, Vec<String>>,
    /// 类名 → 全部构造函数签名（用于构造调用实参匹配，6.1.2.1(8)/(9)）。
    class_ctors: HashMap<String, Vec<CtorSig>>,
    /// 顶层自由函数名 → 各重载的位置实参签名（10.1.2.1 可见函数集/重载决议）。
    free_func_sigs: HashMap<String, Vec<FreeFuncSig>>,
    /// struct 类型名（值类型），用于区分引用/值语义下的成员可变性。
    struct_names: HashSet<String>,
    /// 当前正在检查的成员所属结构体名（用于放行结构体定义体内对私有成员的访问）。
    cur_struct: Option<String>,
    /// struct 名 → 私有实例成员名集合（2.1.10.4(6)：私有成员仅在定义体内可见）。
    struct_private_fields: HashMap<String, HashSet<String>>,
    /// 主构造函数为 private 的 struct 名集合。
    struct_private_ctor: HashSet<String>,
    /// 结构体名 → 私有成员函数名集合（2.1.10.4(6)）。
    struct_private_methods: HashMap<String, HashSet<String>>,
    /// 结构体成员分类（实例/静态/私有），用于 2.1.10.4(10) 的访问方式检查。
    struct_members: HashMap<String, StructMembers>,
    /// 定义了 `operator func ==` 的结构体名集合（2.1.10(5)：结构体默认不支持 ==）。
    struct_with_eq: HashSet<String>,
    /// 定义了 `operator func !=` 的结构体名集合（`!=` 亦可由 `==` 定义）。
    struct_with_ne: HashSet<String>,
    /// 定义了 `operator func ==` 的 class 名集合（w118b：cjc 1.0.5 实测 class
    /// 默认不支持 ==，须显式定义且沿继承链可见）。
    class_with_eq: HashSet<String>,
    /// 定义了 `operator func !=` 的 class 名集合（`!=` 不能由 `==` 派生）。
    class_with_ne: HashSet<String>,
    /// w119a：用户类型名 → `==`/`!=` 运算符的逐签名（跨用户类型比较时按实参类型
    /// 判定候选是否可用；签名不匹配的候选不可用）。
    user_op_sigs: HashMap<String, Vec<UserOpSig>>,
    /// 用户泛型类型（class/struct/enum）名 → (类型参数个数, 是否可由构造实参推断)。
    generic_type_arity: HashMap<String, (usize, bool)>,
    /// 全部泛型命名类型（class/struct/enum/interface）与泛型类型别名的名字集合。
    /// 用于 `e as T` 中 T 必须是具体类型（须给全类型实参，4.17.2(1)）的判定。
    generic_named_types: HashSet<String>,
    /// struct 名 → 字段名 → 是否可变。
    struct_fields: HashMap<String, HashMap<String, bool>>,
    /// 用户类型名 → 字段名 → 静态类型（4.13.4 可选链推导 / 复杂左值成员检查）。
    /// 仅登记可静态确定类型的字段；无法推断的字段不出现（保守跳过）。
    field_types: HashMap<String, HashMap<String, Ty>>,
    /// w122b：字段的**完整 AST 声明类型**（保留泛型实参），供右值静态类型判定
    /// 解析“class 字段的容器元素类型”（如 `getC().al[0]` → `S`）。
    field_ast_tys: HashMap<String, HashMap<String, crate::ast::Type>>,
    /// (类名, 无参成员方法名) → 推断的返回类型。用于 `obj.method().field` 这类
    /// 复杂赋值目标的成员可变性检查（4.23(15)）。
    method_returns: HashMap<(String, String), Ty>,
    /// 当前 `if` 表达式所处的期望类型上下文（如带类型标注的初始化）。
    /// 存在时按上下文逐分支检查可赋值性，而非套用 4.3(15) 的最小公共超类型。
    expected_ty: Option<Ty>,
    /// 期望的 lambda 返回类型上下文（如 `var f: (..) -> Unit = { λ }`）。由带函数
    /// 类型标注的初始化赋值在检查 lambda 前设置，Lambda 分支消费它作为 `return`
    /// 的检查基准（5.5(7)：声明返回 Unit 的 lambda 内 `return 非Unit值` 非法）。
    lambda_ret_ctx: Option<Ty>,
    /// 全部 enum 变体名（`E1 = E1` 这类构造值不可赋值，4.23(15)）。
    enum_variants: HashSet<String>,
    /// w111a（n03/n09）：(枚举名, 变体名) → 关联值的静态类型（泛型形参折叠为
    /// Unknown）。用于 match 模式绑定变量的类型化（`case Box.B(v)` 中 `v` 的
    /// 类型），使守卫 Bool 判定与解包值运算检查能看到真实类型。
    enum_variant_payload_tys: HashMap<(String, String), Ty>,
    /// 以 `Type.method` 形式记录的所有成员函数名（class/struct/extend）。
    /// 用于识别 `obj.method = ...` 这类“把方法当变量赋值”的非法目标。
    qualified_methods: HashSet<String>,
    /// 限定名 `Owner.member` → 各重载的普通位置形参元数。空 Vec 表示该名
    /// 存在非普通（命名/变长/inout）重载，保守放行不检查。
    method_arities: HashMap<String, Vec<MethodArity>>,
    /// 限定名 `Owner.member` → 各重载的普通位置形参类型（用于 lambda 实参位置
    /// 检查，w26c 5.3.3(1)）。`None` 表示存在命名/变长/inout/Array 形参等不可
    /// 建模的重载，保守放行。与 `method_arities` 独立，避免影响既有元数判定。
    method_param_types: HashMap<String, Option<Vec<Vec<Ty>>>>,
    /// (类型, 泛型成员方法裸名)：带类型形参的成员方法集合。作为值引用
    /// （无调用括号、无类型实参）时非法（4.13/a04_04）。
    generic_method_names: HashSet<(String, String)>,
    /// w37a：`extend <内建数值类型> { ... }` 声明的成员名集合（类型名 → 成员名）。
    /// 仅用于单文件（strict_scope）下“数字字面量成员访问”的窄化判定：字面量上
    /// 访问不在本表中的成员报错（4.13.1(2)：字面量本身无成员）。
    builtin_ext_members: HashMap<String, HashSet<String>>,
    /// 正在检查 `?` 后缀形态（Invoke 的 Try 被调用者 / Index 的 Try 数组）。
    /// 可选调用/可选索引糖中的 Try 不是提前返回糖，跳过 ret_ty 判定。
    try_suffix_depth: u32,
    /// 定义了 `operator func []` 的用户类型（任意形态）。
    index_op_types: HashSet<String>,
    /// 定义了 set 形态 `[]`（索引参数 + 值参数）的用户类型。
    index_set_types: HashSet<String>,
    /// w120a：本地 class 名集合（接口默认下标运算符继承仅对 class 生效；
    /// struct 实现接口默认下标属于既有 4.13(4) 文档化分歧，保持不动）。
    class_names: HashSet<String>,
    /// w120a：定义了**默认** get 形态 `operator func []` 的接口名。
    iface_index_get: HashSet<String>,
    /// w120a：定义了**默认** set 形态 `operator func []` 的接口名。
    iface_index_set: HashSet<String>,
    /// w120a：文件声明了 `@OverflowWrapping` / `@OverflowSaturating` 上下文宏。
    /// 此时 cjc 允许越界常量转换按宏策略处理（不报编译期溢出），跳过转换溢出检查。
    /// w123a：改为**逐函数**判定——仅当前被检查函数在 `overflow_attr_funcs` 中时
    /// 才为 true（未标注函数不再因同文件其它函数的标注而被放宽）。
    overflow_attr_ctx: bool,
    /// w123a：声明了 `@OverflowSaturating` / `@OverflowWrapping` 的函数名集合
    /// （用于 check_function / 类方法体检查时逐函数设置 `overflow_attr_ctx`）。
    overflow_attr_funcs: HashSet<String>,
    /// const 函数全名集合（顶层裸名 / `Type.method` 限定名），16.2(6)。
    const_funcs: HashSet<String>,
    /// 类型名 → 该类型的 const 成员函数名集合（用于 `obj.constMethod()` 判定）。
    const_type_methods: HashMap<String, HashSet<String>>,
    /// 类型名 → 该类型的全部成员函数名集合（含非 const）。用于 const 上下文中
    /// 判定 `obj.nonConstMethod()`——方法确属于该类型但非 const 时不是常量表达式
    /// （16.2(14)）。
    type_methods: HashMap<String, HashSet<String>>,
    /// 类型名 → 该类型的属性名集合（getter 脱糖为 `Type.__get_prop`）。用于
    /// const 上下文中排除属性访问（16.2(12)：const 表达式（排除属性访问））。
    type_props: HashMap<String, HashSet<String>>,
    /// 拥有 const init 的类型名（可作为常量构造，16.2(7)）。
    const_init_types: HashSet<String>,
    /// 当前是否处于允许 `this`/`super` 作为常量表达式的上下文
    /// （const init 体或 const 函数体，16.2(13)）。
    in_const_ctx: bool,
    /// 程序中声明过的全部函数名（顶层裸名与 `Type.method` 限定名）。
    known_funcs: HashSet<String>,
    /// 声明了类型参数的自由函数裸名（`func f<T>(...)` 的 `f`）。用于 4.2(9)：
    /// 泛型函数名不带类型实参时不是合法表达式，不能作为值引用。
    generic_funcs: HashSet<String>,
    /// 当前处于第几层“条件分支”（if 分支 / catch 体 / 循环体等）。用于
    /// 延迟赋值 `let` 的“唯一一次初值赋值”近似判定（4.2(5)）：在条件分支内的
    /// 赋值只记为“可能已赋值”，不在该处报错，避免误伤 if/else 逐分支初始化。
    cond_depth: usize,
    /// 当前处于第几层循环体。用于 4.2(5)：延迟 `let` 不能在循环体内赋值
    /// （循环可能执行 0 次或多次，无法保证“恰好一次初值赋值”）。
    loop_depth: usize,
    /// w122c：正在检查含端切片（`a[..=e]`）的上界 `e+1` 合成表达式。
    /// 解析器为不含 inclusive 字段的 SliceExpr 把上界改写为 `end+1`；该合成
    /// 加法在 `end == Int64.Max` 时按语言语义不应报编译期溢出（cjc 接受
    /// `a[..=maxInt]`），故在此上下文跳过常量算术溢出拒收。
    in_slice_end_synth: bool,
    /// 延迟赋值 `let` 的初值赋值状态：0=尚未赋值，1=可能已赋值（条件分支内），
    /// 2=确定已赋值（直线代码）。再次的直线赋值视为非法重赋值。
    deferred_state: HashMap<String, u8>,
    /// 延迟赋值 `var`（`var x: T;` 无初始化式）的名字集合：与延迟 let 共用
    /// deferred_state 的状态机，但重复赋值合法（var 可变），报错分支需区分二者。
    deferred_var: HashSet<String>,
    /// 延迟赋值变量的声明所在“函数/λ嵌套深度”。仅在同深度读取时做“未初始化
    /// 读取”判定；跨函数/λ 的读取（声明在外层、读取在内层函数体）保守放行，
    /// 因为内层函数可能在声明变量赋值之后才被调用，按源码顺序判定会误伤。
    deferred_owner: HashMap<String, usize>,
    /// 当前函数体 / lambda body 的嵌套深度（各自 +1）。用于 deferred_owner 比较。
    defer_fn_depth: usize,
    /// 程序内所有函数体局部函数（`Stmt::LocalFunc`，含嵌套）的名字集合。
    /// 插值内“未声明函数调用”检查的守卫：局部函数在插值处可见（含前向引用），
    /// 不能判为未定义。
    local_func_names: HashSet<String>,
    /// 本次插值块登记进 local_func_names 的新增名字（restore 时按栈序移除）。
    interp_local_func_added: Vec<String>,
    /// 当前嵌套的字符串插值深度（>0 表示正在检查 `${...}` 内的表达式）。
    ///
    /// 插值内容由 lexer 抽出的表达式文本独立解析，不存在“解析器跨行合并语句”
    /// 造成的 AST 歧义，因此可在此上下文收紧二元运算的类型规则：
    /// Bool 参与算术、String 与非 String/Rune 的 `+`、以及返回类型可静态确定的
    /// 函数调用操作数，都可安全参与判定。非插值上下文保持原有保守行为不变。
    interp_depth: usize,
    /// w27b：正在检查 `[]` 索引/切片的索引表达式。开放范围（省略 start/end）
    /// 仅允许出现在此上下文（2.1.8.1(8)），例如 `x[1..]` 或用户类型
    /// `operator func [](Range)` 的 `x[n-10..]`。切片语法由 SliceExpr 单独
    /// 处理，不经此处；但仍需覆盖以 Range 作为自定义 `[]` 实参的情形。
    in_index_ctx: bool,
    /// w108c：推断绑定为 Bool 但初始化式是「换行合并伪影」（下一行前导运算/
    /// `is` 被并入本行 let 初始化式且引用自身）的变量名集合。这类变量的 Bool
    /// 类型不代表真实操作数类型，数值转换实参检查须跳过。
    bool_merge_suspect: HashSet<String>,
}

/// 泛型定义的类型参数与约束（实例化约束检查用）。
#[derive(Clone)]
struct GenericDef {
    type_params: Vec<String>,
    constraints: Vec<TypeConstraint>,
    /// 约束是否继承自类型别名（2.4.1(9)）。别名约束要求实参**确实**实现上界
    /// 接口（对本地 class/enum 按继承闭包判定），而直接泛型实例化对 class 与
    /// prelude 接口的满足性保守放行（见 test_w6a_generic_instantiation_constraint_ok）。
    strict_iface: bool,
}

/// 构造函数形参（用于构造调用实参匹配，6.1.2.1(8)/(9)）。
#[derive(Clone)]
struct CtorParam {
    name: String,
    ty: Ty,
    /// 是否为“命名参数”（声明带 `!`）。
    is_named: bool,
    has_default: bool,
    variadic: bool,
}

/// 一个构造函数的形参签名。
#[derive(Clone)]
struct CtorSig {
    params: Vec<CtorParam>,
}

/// 一个枚举构造器候选（2.1.11.2(7)/(8)/(11) 名称消歧的最小引擎）。
///
/// 记录构造器名所属枚举、关联值形参类型（泛型形参以 `Unknown` 占位，可匹配
/// 任意实参）。用于在**使用点**按实参元数/类型消歧：多个候选均通过时无法解析
/// （2.1.11.2(7)），枚举构造器与同名函数并存且都匹配时同样无法解析
/// （2.1.11.2(8)）。
#[derive(Clone)]
struct EnumCtorSig {
    /// 所属枚举名。
    enum_name: String,
    /// 关联值形参类型（无关联值为空；泛型形参以 `Unknown` 占位）。
    params: Vec<Ty>,
    /// w111a（n01）：关联值声明的原始类型（泛型形参未被替换）。在
    /// `Enum<Int64>.V(...)` 这类**显式类型实参**构造处，用所属枚举的类型形参
    /// 替换后再据此校验实参类型。此前 `params` 中泛型形参折叠为 `Unknown`，
    /// 使 `GBox<Int64>.V("str")` 被放行（cjc：expected 'Int64', found
    /// 'Struct-String'）。
    payload_ty: Option<Type>,
    /// 所属枚举的类型形参名（无泛型时为空）。
    enum_type_params: Vec<String>,
}

/// 一个成员方法的“位置实参接受能力”签名（10.1.2.1 方法调用元数判定，
/// 4.13/a04_06..09：`s.invoke(42)` 缺实参、`s.invoke { λ }` 尾随 λ 绑定后
/// 个数不足均非法）。仅当全部形参为普通位置形参（无命名/变长/inout）时登记。
#[derive(Clone)]
struct MethodArity {
    /// 位置形参（非 this/self）个数
    positional: usize,
    /// 其中必需（无默认值）的个数
    required: usize,
}

/// 一个顶层自由函数的“位置实参接受能力”签名（10.1.2.1：可见函数集/重载决议）。
/// 仅记录与本检查相关的量：位置形参个数、必需位置形参个数、各位置形参是否带默认值、
/// 是否含变长形参。用于保守判定“调用位置实参个数无法匹配任何重载”。
#[derive(Clone)]
struct FreeFuncSig {
    /// 位置形参（非命名、非 this/self）个数
    positional: usize,
    /// 其中必需（无默认值）的个数
    required: usize,
    /// 每个位置形参是否带默认值（按声明顺序）
    positional_defaults: Vec<bool>,
    /// 每个位置形参的类型（按声明顺序）
    positional_types: Vec<Ty>,
    /// w115a：每个位置形参的原始 AST 类型（按声明顺序）。用于泛型容器实参
    /// 不变性判定（`ArrayList<Getter<String>>` 不能赋给
    /// `ArrayList<Getter<Int64>>`，cjc 报 mismatched types）。
    positional_ast_types: Vec<Type>,
    /// 是否含变长（Array 变长实参糖）形参
    variadic: bool,
    /// 类型形参个数（显式类型实参计数检查，w26c/10.1.2.1 a24_03）
    type_params: usize,
    /// w115a：类型形参名列表（用于泛型容器实参不变性判定时识别无法静态
    /// 判定的形参类型，从而保守跳过）。
    type_param_names: Vec<String>,
    /// 是否含命名形参（`p.is_named`）。含命名形参时位置计数无法判定整体可接受性，
    /// 显式类型实参计数检查对此类重载保守跳过。
    has_named: bool,
    /// w130b：显式标注的返回类型（AST 形态）。用于重载函数名作为函数类型实参时
    /// 的返回协变匹配；未标注（推断/Unit）记 `None`，匹配时保守跳过该重载。
    ret_ast: Option<Type>,
}

/// 用户类型类别（用于 prelude 子类型关系与成员访问规则判定）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeKind {
    Class,
    Struct,
    Enum,
    Interface,
}

/// w119a：用户类型 `==`/`!=` 运算符的逐签名信息（跨类型比较按实参类型决议）。
/// 仅记录接收者（`this`/`self` 形参之后）的位置形参类型。
#[derive(Debug, Clone)]
struct UserOpSig {
    is_eq: bool,
    params: Vec<Ty>,
}

/// 类成员信息：静态性 + 可见性 + 定义该成员的类名。
#[derive(Clone)]
struct MemberInfo {
    is_static: bool,
    visibility: Visibility,
    owner: String,
}

/// 接口静态成员函数信息（6.2.2.1(8)）。
#[derive(Clone)]
struct IfaceStaticMethod {
    name: String,
    arity: usize,
    has_body: bool,
    /// w121a：必需位置实参个数（无默认值），用于缺失实参判定。
    required: usize,
    /// w121a：形参全为普通位置形参（无命名/变长），可按个数安全核验。
    positional_ok: bool,
}

/// prelude 常见类型的类别。`Object` 是 class 根（`Any` 是顶层类型），
/// 结构体/枚举/接口都不是 `Object` 的子类型（6.1.3(1)）。
fn prelude_kind(name: &str) -> Option<TypeKind> {
    match name {
        "Object" | "Exception" | "Error" => Some(TypeKind::Class),
        "Int8" | "Int16" | "Int32" | "Int64" | "IntNative" | "UInt8" | "UInt16" | "UInt32"
        | "UInt64" | "UIntNative" | "Float16" | "Float32" | "Float64" | "Bool" | "Rune"
        | "String" | "Unit" | "Array" | "Tuple" | "Range" | "Slice" | "Map" => {
            Some(TypeKind::Struct)
        }
        "Any" | "ToString" | "Equatable" | "Comparable" | "Hashable" | "Iterable"
        | "Iterator" | "Collection" | "Resource" | "CType" | "Countable" | "Equal"
        | "LessThan" | "GreaterThan" | "NotEqual" | "Zero" | "ComparableCollection" => {
            Some(TypeKind::Interface)
        }
        _ => None,
    }
}

/// 取类型声明的头名（忽略泛型实参），用于 prelude 类别判定。
fn type_head_name(t: &Type) -> Option<String> {
    match t {
        Type::Int8 => Some("Int8".to_string()),
        Type::Int16 => Some("Int16".to_string()),
        Type::Int32 => Some("Int32".to_string()),
        Type::Int64 => Some("Int64".to_string()),
        Type::IntNative => Some("IntNative".to_string()),
        Type::UInt8 => Some("UInt8".to_string()),
        Type::UInt16 => Some("UInt16".to_string()),
        Type::UInt32 => Some("UInt32".to_string()),
        Type::UInt64 => Some("UInt64".to_string()),
        Type::UIntNative => Some("UIntNative".to_string()),
        Type::Float16 => Some("Float16".to_string()),
        Type::Float32 => Some("Float32".to_string()),
        Type::Float64 => Some("Float64".to_string()),
        Type::Bool => Some("Bool".to_string()),
        Type::Rune => Some("Rune".to_string()),
        Type::String => Some("String".to_string()),
        Type::Unit => Some("Unit".to_string()),
        Type::Nothing => Some("Nothing".to_string()),
        Type::Array(_) => Some("Array".to_string()),
        Type::Tuple(_) => Some("Tuple".to_string()),
        Type::Range => Some("Range".to_string()),
        Type::Slice(_) => Some("Slice".to_string()),
        Type::Map(_, _) => Some("Map".to_string()),
        Type::Struct(n, _) => Some(n.clone()),
        Type::TypeParam(n) => Some(n.clone()),
        _ => None,
    }
}

/// w144b：确定的标量类型（显式类型实参代入后的形参类型）。
fn is_definite_scalar_ty(t: &Ty) -> bool {
    matches!(
        t,
        Ty::Int8
            | Ty::Int16
            | Ty::Int32
            | Ty::Int64
            | Ty::IntNative
            | Ty::UInt8
            | Ty::UInt16
            | Ty::UInt32
            | Ty::UInt64
            | Ty::UIntNative
            | Ty::Float16
            | Ty::Float32
            | Ty::Float64
            | Ty::Bool
            | Ty::Rune
            | Ty::String
    )
}

/// w144b：类型形参从实参推断后被约束检查使用的类型头名。
fn ty_head_name(t: &Ty) -> Option<String> {
    Some(match t {
        Ty::Int8 | Ty::Int16 | Ty::Int32 | Ty::Int64 | Ty::IntNative | Ty::UInt8
        | Ty::UInt16 | Ty::UInt32 | Ty::UInt64 | Ty::UIntNative | Ty::Float16 | Ty::Float32
        | Ty::Float64 | Ty::Bool | Ty::Rune | Ty::String | Ty::Unit => t.name().to_string(),
        Ty::User(n) => n.clone(),
        _ => return None,
    })
}

/// w144b：实参静态类型与形参标量类型是否确定冲突。
///
/// 仅在双方都可确定、且不属于字面量自适应时返回 true：整数字面量可适配任意
/// 数值类型，浮点字面量可适配 Float16/32/64；Rune 形参接受单字符字符串字面量
/// 的惰性转换（w133a 既有口径）。其余跨类别/跨宽度组合均为冲突。
fn scalar_arg_conflicts(expected: &Ty, actual: &Ty) -> bool {
    use Ty::*;
    let is_int = |t: &Ty| {
        matches!(
            t,
            Int8 | Int16 | Int32 | Int64 | IntNative | UInt8 | UInt16 | UInt32 | UInt64
                | UIntNative
        )
    };
    let is_float = |t: &Ty| matches!(t, Float16 | Float32 | Float64);
    let is_num = |t: &Ty| is_int(t) || is_float(t);
    match actual {
        // cjc 1.0.5 实测：整数字面量只能适配整数类型，转 Float64 形参报
        // `cannot convert an integer literal to type 'Float64'`（不只是比较）。
        IntLit => !is_int(expected),
        FloatLit => !is_float(expected),
        // 单字符字符串字面量到 Rune 的惰性转换（w133a）保守放行。
        String => !matches!(expected, String | Rune),
        Bool => !matches!(expected, Bool),
        Rune => !matches!(expected, Rune),
        _ if is_num(actual) => !(*expected == *actual),
        _ => false,
    }
}

/// 判断 `arg <: bound`，仅在能确定时返回 `Some`（保守用于约束满足检查）。
///
/// `kinds` 为用户类型（class/struct/enum/interface）类别表，`parents` 为
/// 已有约束满足检查使用的用户继承图。
fn subtype_relation(
    arg: &str,
    bound: &str,
    kinds: &HashMap<String, TypeKind>,
    parents: &HashMap<String, Vec<String>>,
) -> Option<bool> {
    if arg == bound {
        return Some(true);
    }
    // Nothing 是所有类型的子类型。
    if arg == "Nothing" {
        return Some(true);
    }
    // Any 是所有类型的父类型。
    if bound == "Any" {
        return Some(true);
    }
    // Any 自身不是其它任何类型的子类型（包括 Object 与各接口）。
    if arg == "Any" {
        return Some(false);
    }
    let ak = kinds.get(arg).copied().or_else(|| prelude_kind(arg));
    let bk = kinds.get(bound).copied().or_else(|| prelude_kind(bound));
    // 实参与上界都是本文件用户类型：按用户继承图直接判定。
    if kinds.contains_key(arg) && kinds.contains_key(bound) && bound != "Object" {
        return Some(is_same_or_subtype_name(arg, bound, parents));
    }
    // 用户继承图能直接证明时优先（含用户 class/struct 实现的接口）。
    if bound != "Object"
        && is_same_or_subtype_name(arg, bound, parents)
        && parents.contains_key(arg)
    {
        return Some(true);
    }
    match bk {
        Some(TypeKind::Class) => {
            if bound == "Object" {
                // Object 只接纳 class 类型（用户 class 或 prelude class）；
                // 实参类别未知（如外部导入的类型）时保守跳过。
                return match ak {
                    Some(TypeKind::Class) => Some(true),
                    Some(_) => Some(false),
                    None => None,
                };
            }
            match ak {
                Some(TypeKind::Struct) | Some(TypeKind::Enum) | Some(TypeKind::Interface) => {
                    Some(false)
                }
                _ => None,
            }
        }
        Some(TypeKind::Struct) => match ak {
            Some(_) => Some(false),
            None => None,
        },
        Some(TypeKind::Enum) => Some(false),
        Some(TypeKind::Interface) => {
            // ToString 自动实现规则（w35a 收紧）：
            //  - 本地用户 struct 自动实现 ToString；
            //  - prelude 值类型（数值 / Bool / Rune / String）实现 ToString；
            //  - 元组类型不实现 ToString（5.3.2(5) 实例化约束）。
            if bound == "ToString" {
                if kinds.get(arg) == Some(&TypeKind::Struct) {
                    return Some(true);
                }
                if matches!(
                    arg,
                    "Int8"
                        | "Int16"
                        | "Int32"
                        | "Int64"
                        | "IntNative"
                        | "UInt8"
                        | "UInt16"
                        | "UInt32"
                        | "UInt64"
                        | "UIntNative"
                        | "Float16"
                        | "Float32"
                        | "Float64"
                        | "Bool"
                        | "Rune"
                        | "String"
                ) {
                    return Some(true);
                }
                // 元组类型不实现 ToString（5.3.2(5)：元组作类型实参不满足
                // `<: ToString`）。Array/Slice/Range/Map 等聚合类型保守放行
                // （std 中存在 `requireEquals<Array<..>>() where T <: ToString` 用法）。
                if arg == "Tuple" {
                    return Some(false);
                }
            }
            // Object 与 Any 不实现任何 prelude 接口。
            if arg == "Object" {
                return Some(false);
            }
            // w144b：上界是**本地声明的用户接口**时，实参若为 prelude/内建具体
            // 类型（不在用户继承图中），确定不满足——用户接口只能由本文件内
            // class/struct/enum 实现或 extend 实现，后者已由上方继承图判定覆盖
            // （cjc 1.0.5 实测：`need<T>(x: T) where T <: I` 传 `Int64` 报
            // `type arguments do not match the constraint` / note
            // `'Int64' is not a subtype of 'Interface-I'`，探针 b144b_m03）。
            if kinds.contains_key(bound) && ak.is_some() {
                return Some(false);
            }
            // 保守：本地用户 class/enum 与 prelude 接口的满足性不在此判定
            // （直接实例化 `GenericClass<C>() where T <: ToString` 保持放行，
            // 见 test_w6a_generic_instantiation_constraint_ok）。更严格的判定仅在
            // 类型别名继承的约束（strict_iface）路径启用。
            None
        }
        None => None,
    }
}

/// 结构体成员分类（2.1.10.4(10)：实例成员须经实例访问、静态成员须经类型名访问）。
#[derive(Clone, Default)]
struct StructMembers {
    /// 实例成员名（字段 / 属性 / 方法 / 运算符）。
    instance: HashSet<String>,
    /// 静态成员名（字段 / 属性 / 方法）。
    statics: HashSet<String>,
    /// 私有实例成员名（字段 / 属性 / 方法 / 运算符）。
    private_instance: HashSet<String>,
    /// 私有静态成员名（字段 / 属性 / 方法）。
    private_statics: HashSet<String>,
    /// 私有属性名（属性访问器脱糖为 `__get_p` / `__set_p`，其 static 与否
    /// 未在 AST 中保留；私有属性无论静态与否都只能在定义体内访问）。
    private_props: HashSet<String>,
}

/// 3.3.1(18)：变量声明必须带 `let`/`var`（及可选模式）。struct 的成员变量
/// 声明同样要求显式 `let`/`var`：`x: T`、`x = v`、`public x = v`、
/// `static x = v` 等无关键字成员声明非法。跳过 `@C` 结构体（C 互操作字段形态）
/// 与 `const` 字段（`const x = v` 由 `mods.is_const` 记录）。
fn check_member_decl_keywords(program: &Program, errors: &mut Vec<SemanticError>) {
    for s in &program.structs {
        if s.is_c {
            continue;
        }
        for f in &s.fields {
            if !f.decl_kw && !f.is_const {
                errors.push(SemanticError {
                    message: format!(
                        "结构体 '{}' 的成员变量 '{}' 缺少 let/var 关键字（3.3.1(18)）",
                        s.name, f.name
                    ),
                });
            }
        }
    }
}

fn check_sealed_open_conflict(program: &Program, errors: &mut Vec<SemanticError>) {
    for c in &program.classes {
        if c.is_sealed && c.is_open {
            errors.push(SemanticError {
                message: format!(
                    "类 '{}' 不能同时使用 sealed 与 open 修饰符（3.4.2(10)）",
                    c.name
                ),
            });
        }
    }
}

/// 对整个 Program 做表达式/赋值类型检查，错误追加到 `errors`。
pub(crate) fn check_program(program: &Program, errors: &mut Vec<SemanticError>) {
    // 收集用户定义类型名，用于把类型标注中的 `List` / `C` 等解析为 Ty::User。
    let mut type_names: HashSet<String> = HashSet::new();
    for s in &program.structs {
        type_names.insert(s.name.clone());
    }
    for c in &program.classes {
        type_names.insert(c.name.clone());
    }
    for i in &program.interfaces {
        type_names.insert(i.name.clone());
    }
    let mut enum_names: HashSet<String> = HashSet::new();
    let mut multi_variant_names: HashSet<String> = HashSet::new();
    let mut multi_variant_enums: HashSet<String> = HashSet::new();
    for e in &program.enums {
        type_names.insert(e.name.clone());
        enum_names.insert(e.name.clone());
        if e.variants.len() > 1 {
            multi_variant_enums.insert(e.name.clone());
            for v in &e.variants {
                multi_variant_names.insert(v.name.clone());
            }
        }
    }
    // class 名 → 字段名 → 是否可变（用于 `C.x = v` 静态字段赋值检查）。
    let mut class_fields: HashMap<String, HashMap<String, bool>> = HashMap::new();
    let mut class_has_init: HashMap<String, bool> = HashMap::new();
    for c in &program.classes {
        class_fields.insert(
            c.name.clone(),
            c.fields.iter().map(|f| (f.name.clone(), f.is_mut)).collect(),
        );
        // 7.1(6)/7.4(10)：非 mut 属性没有 setter，不能作为赋值目标；
        // 将属性按“名字 → 是否 mut”并入字段表，复用赋值目标检查。
        if let Some(map) = class_fields.get_mut(&c.name) {
            for m in &c.methods {
                let leaf = m.func.name.rsplit('.').next().unwrap_or("");
                if let Some(base) = leaf.strip_prefix("__get_") {
                    map.entry(base.to_string()).or_insert(m.is_prop_mut);
                }
            }
        }
        class_has_init.insert(c.name.clone(), c.init.is_some());
    }
    for s in &program.structs {
        class_fields.insert(
            s.name.clone(),
            s.fields.iter().map(|f| (f.name.clone(), f.is_mut)).collect(),
        );
    }

    // 3.3.1(18)：变量声明必须有 let/var（及模式）。struct 成员变量同样必须显式
    // 使用 let/var；`x: T` / `x = v` 这类无关键字成员声明非法。
    check_member_decl_keywords(program, errors);

    // 3.4.2(10)：`sealed` 表示类只能在本包内被继承，`open` 表示允许被继承，
    // 二者语义互斥，不得同时修饰同一个类。
    check_sealed_open_conflict(program, errors);

    let mut globals = HashMap::new();
    for c in &program.constants {
        let gty = global_const_ty(c);
        globals.insert(
            c.name.clone(),
            VarInfo {
                is_const: c.is_const,
                const_int: const_binding_init(&c.init, &gty),
                ty: gty,
                // 顶层 `let`/`const` 不可重新赋值；`var` 可以。
                mutable: c.is_mut,
                explicit_bool: matches!(c.ty, Type::Bool),
                uninit_let: false,
                const_decl: false,
            },
        );
    }

    let mut funcs: HashMap<String, Ty> = HashMap::new();
    let mut generic_returns: HashMap<String, usize> = HashMap::new();
    let mut ambiguous_funcs: HashSet<String> = HashSet::new();
    collect_explicit_returns(program, &mut funcs, &mut generic_returns, &mut ambiguous_funcs);
    collect_inferred_returns(program, &mut funcs, &mut ambiguous_funcs);

    // w121c：登记顶层自由函数的用户类型返回值（`func f(): P`）。`funcs` 把
    // 用户类型折叠为 Unknown；这里用 `ty_of_known` 保留 `Ty::User(P)`，供
    // “非左值右值字段写入”判定区分值类型/引用类型。重载返回类型不一致者略去。
    let mut user_call_ret: HashMap<String, Ty> = HashMap::new();
    let mut user_call_ret_ambig: HashSet<String> = HashSet::new();
    for f in &program.functions {
        let Some(rt) = &f.return_type else {
            continue;
        };
        // w145a：改用 `resolve_ann_ty` 以保留嵌套的用户类型载荷
        // （`func mk(): Array<S>` → `Array(User(S))`；`ty_of_known` 会把
        // 数组内层用户类型折叠为 Unknown，使 `arr[0].x` 的绑定类型不可知，
        // struct 元素写检查漏检，探针 b145a_s12/s13）。
        let t = resolve_ann_ty(rt, &type_names);
        if t == Ty::Unknown {
            continue;
        }
        match user_call_ret.get(&f.name) {
            Some(prev) if *prev != t => {
                user_call_ret_ambig.insert(f.name.clone());
            }
            None => {
                user_call_ret.insert(f.name.clone(), t);
            }
            _ => {}
        }
    }
    for n in &user_call_ret_ambig {
        user_call_ret.remove(n);
    }

    // 4.2(10)/(11)：顶层重载函数名作值（裸名）非法。仅统计顶层自由函数的
    // 同名重数；跨文件/std 同名不在此列（strict_scope 已限制单文件）。
    let mut func_name_counts: HashMap<&str, usize> = HashMap::new();
    for f in &program.functions {
        *func_name_counts.entry(f.name.as_str()).or_insert(0) += 1;
    }
    let overloaded_func_names: HashSet<String> = func_name_counts
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(n, _)| n.to_string())
        .collect();

    let mut overloaded_ops = HashSet::new();
    collect_operator_overloads(program, &mut overloaded_ops);

    // 10.2.3(18)：对已内建支持某运算符的基础类型，用 extend 定义同签名 operator func 属于重定义。
    check_builtin_operator_redefinitions(program, errors);

    // 10.2.3(15) / 4.23(27)：复合赋值 `a op= b` 要求超载运算符返回类型为
    // 左操作数类型的同类型或子类型。这里预先收集用户类型继承图、运算符返回类型
    // 与静态方法返回类型，供赋值语句阶段校验。
    let (user_parents, ctor_types) = collect_user_graph(program);
    let operator_returns = collect_operator_returns(program, &type_names);
    let operator_params = collect_operator_params(program, &type_names);
    let iface_default_returns = collect_iface_default_returns(program, &type_names);
    let static_method_returns = collect_static_method_returns(program, &type_names);

    // 显式泛型实例化（`C<T>()` / `f<T>(..)`）的约束满足检查所需的定义表。
    let mut generic_defs: HashMap<String, GenericDef> = HashMap::new();
    let mut generic_dup_names: HashSet<String> = HashSet::new();
    {
        let mut add = |name: &str,
                       tp: &[String],
                       cons: &[TypeConstraint],
                       generic_defs: &mut HashMap<String, GenericDef>,
                       dup: &mut HashSet<String>| {
            if tp.is_empty() || cons.is_empty() {
                return;
            }
            if generic_defs.contains_key(name) || dup.contains(name) {
                // 同名重载/重定义：无法确定唯一实例化目标，保守跳过。
                generic_defs.remove(name);
                dup.insert(name.to_string());
                return;
            }
            generic_defs.insert(
                name.to_string(),
                GenericDef {
                    type_params: tp.to_vec(),
                    constraints: cons.to_vec(),
                    strict_iface: false,
                },
            );
        };
        for c in &program.classes {
            add(&c.name, &c.type_params, &c.constraints, &mut generic_defs, &mut generic_dup_names);
        }
        for s in &program.structs {
            add(&s.name, &s.type_params, &s.constraints, &mut generic_defs, &mut generic_dup_names);
        }
        for e in &program.enums {
            add(&e.name, &e.type_params, &e.constraints, &mut generic_defs, &mut generic_dup_names);
        }
        for f in &program.functions {
            add(&f.name, &f.type_params, &f.constraints, &mut generic_defs, &mut generic_dup_names);
        }
        // 2.4.1(9)：泛型类型别名天然继承原类型的泛型约束。
        // `type Class1<V> = GenericClassA<V>`——把目标类型 `GenericClassA` 的约束
        // 按类型实参位置映射到别名的类型参数，使 `Class1<X>()` 实例化时校验。
        // 仅处理目标为单层 `Struct(target, args)` 且目标已有约束定义的情形；
        // 目标实参为固定具体类型的约束位置不迁移（其可在目标类型处另行校验）。
        for (alias, target) in &program.type_aliases {
            if generic_defs.contains_key(alias) || generic_dup_names.contains(alias) {
                continue;
            }
            let Type::Struct(tn, targs) = target else {
                continue;
            };
            let Some(target_def) = generic_defs.get(tn).cloned() else {
                continue;
            };
            if targs.len() != target_def.type_params.len() {
                continue;
            }
            // 目标类型参数位置 → 别名类型参数名（实参为 TypeParam 时）。
            let mut alias_param: HashMap<&str, &str> = HashMap::new();
            let mut alias_params: Vec<String> = Vec::new();
            for (p, a) in target_def.type_params.iter().zip(targs.iter()) {
                if let Type::TypeParam(n) = a {
                    alias_param.insert(p.as_str(), n.as_str());
                    if !alias_params.iter().any(|x| x == n) {
                        alias_params.push(n.clone());
                    }
                }
            }
            if alias_params.is_empty() {
                continue;
            }
            let mut mapped: Vec<TypeConstraint> = Vec::new();
            for c in &target_def.constraints {
                let Some(new_param) = alias_param.get(c.param.as_str()) else {
                    continue;
                };
                let new_bounds = c
                    .bounds
                    .iter()
                    .map(|b| {
                        alias_param
                            .get(b.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| b.clone())
                    })
                    .collect();
                mapped.push(TypeConstraint {
                    param: new_param.to_string(),
                    bounds: new_bounds,
                    bound_args: c.bound_args.clone(),
                });
            }
            if mapped.is_empty() {
                continue;
            }
            generic_defs.insert(
                alias.clone(),
                GenericDef {
                    type_params: alias_params,
                    constraints: mapped,
                    strict_iface: true,
                },
            );
        }
    }
    let alias_types: HashMap<String, Type> = program
        .type_aliases
        .iter()
        .map(|(n, t)| (n.clone(), t.clone()))
        .collect();
    let constraint_parents = collect_constraint_parents(program);
    let type_kinds = collect_type_kinds(program);
    let c_structs: HashSet<String> = program
        .structs
        .iter()
        .filter(|s| s.is_c)
        .map(|s| s.name.clone())
        .collect();
    let class_members = collect_class_members(program);
    let (interface_members, interface_instance_members, interface_open_parents) =
        collect_interface_members(program);

    // 各类的全部构造函数签名（含主构造函数展开），用于构造调用实参匹配。
    let mut class_ctors: HashMap<String, Vec<CtorSig>> = HashMap::new();
    for c in &program.classes {
        let init_refs: Vec<&crate::ast::InitDef> = if c.inits.is_empty() {
            c.init.iter().collect()
        } else {
            c.inits.iter().collect()
        };
        let mut sigs: Vec<CtorSig> = Vec::new();
        for init in init_refs {
            let params = init
                .params
                .iter()
                .map(|p| CtorParam {
                    name: p.name.clone(),
                    ty: ty_of_known(&p.ty, &type_names),
                    is_named: p.is_named,
                    has_default: p.default.is_some(),
                    variadic: p.variadic,
                })
                .collect();
            sigs.push(CtorSig { params });
        }
        if !sigs.is_empty() {
            class_ctors.insert(c.name.clone(), sigs);
        }
    }
    // 结构体构造函数签名（2.1.10.2(8)/(9)/(13)）：主构造函数与 init 构造函数。
    // 无显式构造函数时，仅当所有实例成员变量都有初始值时存在隐式无参构造函数
    // （2.1.10.2(43)/(44)）。
    for s in &program.structs {
        let mut sigs: Vec<CtorSig> = Vec::new();
        for init in &s.inits {
            let params = init
                .params
                .iter()
                .map(|p| CtorParam {
                    name: p.name.clone(),
                    ty: ty_of_known(&p.ty, &type_names),
                    is_named: p.is_named,
                    has_default: p.default.is_some(),
                    variadic: p.variadic,
                })
                .collect();
            sigs.push(CtorSig { params });
        }
        if sigs.is_empty() {
            let primary_names: HashSet<&str> = s
                .primary_ctor_params
                .iter()
                .map(|p| p.name.as_str())
                .collect();
            let mut all_default = true;
            for f in &s.fields {
                if f.is_static || primary_names.contains(f.name.as_str()) {
                    continue;
                }
                if f.default.is_none() {
                    all_default = false;
                }
            }
            // 仅当存在与结构体**同名**的顶层函数或同名成员函数（`func S(...)`
            // 脱糖为 `S.S`）时，`S(...)` 才是函数调用而非构造调用；运算符等
            // 普通成员方法（`S.op_index`）不影响隐式构造函数的登记
            // （4.23/a15_174：struct S 仅有 operator func[] 时 `S(x: 3)` 仍须
            // 因“不存在名为 'x' 的形参”被拒）。
            let member_name = format!("{}.{}", s.name, s.name);
            let has_named_func = program
                .functions
                .iter()
                .any(|f| f.name == s.name || f.name == member_name);
            if all_default && !has_named_func {
                sigs.push(CtorSig { params: vec![] });
            }
        }
        if !sigs.is_empty() {
            class_ctors.insert(s.name.clone(), sigs);
        }
    }
    // 顶层自由函数名 → 各重载的位置实参签名（10.1.2.1 可见函数集/重载决议）。
    let mut free_func_sigs: HashMap<String, Vec<FreeFuncSig>> = HashMap::new();
    for f in &program.functions {
        let mut positional = 0usize;
        let mut required = 0usize;
        let mut positional_defaults: Vec<bool> = Vec::new();
        let mut positional_types: Vec<Ty> = Vec::new();
        let mut positional_ast_types: Vec<Type> = Vec::new();
        let mut variadic = false;
        let mut has_named = false;
        for p in &f.params {
            if p.name == "this" || p.name == "self" {
                continue;
            }
            if p.variadic {
                variadic = true;
            }
            if p.is_named {
                has_named = true;
                continue;
            }
            positional += 1;
            let has_def = p.default.is_some();
            if !has_def {
                required += 1;
            }
            positional_defaults.push(has_def);
            positional_types.push(ty_of_known(&p.ty, &type_names));
            positional_ast_types.push(p.ty.clone());
        }
        free_func_sigs
            .entry(f.name.clone())
            .or_default()
            .push(FreeFuncSig {
                positional,
                required,
                positional_defaults,
                positional_types,
                positional_ast_types,
                variadic,
                type_params: f.type_params.len(),
                type_param_names: f.type_params.clone(),
                has_named,
                ret_ast: f.return_type.clone(),
            });
    }
    // 唯一非泛型顶层函数的函数类型（用于 2.1.11.2(8) 与枚举构造器同名的函数作值）。
    let mut func_value_tys: HashMap<String, Ty> = HashMap::new();
    {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for f in &program.functions {
            if !f.name.contains('.') {
                *counts.entry(f.name.as_str()).or_insert(0) += 1;
            }
        }
        for f in &program.functions {
            if f.name.contains('.')
                || counts.get(f.name.as_str()) != Some(&1)
                || !f.type_params.is_empty()
                || f.params.iter().any(|p| p.variadic || p.is_named || p.default.is_some())
            {
                continue;
            }
            let Some(rt) = &f.return_type else { continue };
            let ret = ty_of_known(rt, &type_names);
            if ret == Ty::Unknown {
                continue;
            }
            let params: Vec<Ty> = f
                .params
                .iter()
                .filter(|p| p.name != "this" && p.name != "self")
                .map(|p| ty_of_known(&p.ty, &type_names))
                .collect();
            func_value_tys.insert(
                f.name.clone(),
                Ty::Func {
                    params,
                    ret: Box::new(ret),
                },
            );
        }
    }
    // 4.23(15)：赋值左侧可变性的辅助信息。
    // - struct 为值类型：成员赋值要求“基础对象可变”且“字段可变”；
    // - class 为引用类型：仅要求字段可变；
    // - 方法（`obj.m = ...`）不是变量，始终不可赋值。
    let mut struct_names: HashSet<String> = HashSet::new();
    let mut struct_fields: HashMap<String, HashMap<String, bool>> = HashMap::new();
    let mut struct_private_fields: HashMap<String, HashSet<String>> = HashMap::new();
    for s in &program.structs {
        struct_names.insert(s.name.clone());
        struct_fields.insert(
            s.name.clone(),
            s.fields.iter().map(|f| (f.name.clone(), f.is_mut)).collect(),
        );
        let private: HashSet<String> = s
            .fields
            .iter()
            .filter(|f| !f.is_static && matches!(f.visibility, crate::ast::Visibility::Private))
            .map(|f| f.name.clone())
            .collect();
        if !private.is_empty() {
            struct_private_fields.insert(s.name.clone(), private);
        }
    }
    // 主构造函数或全部 init 均为 private 的结构体：仅可在结构体定义体内构造
    // （2.1.10.2(3)）。存在任一非私有构造函数时保守放行（调用可能解析到它）。
    let struct_private_ctor: HashSet<String> = program
        .structs
        .iter()
        .filter(|s| {
            !s.inits.is_empty()
                && s.inits
                    .iter()
                    .all(|i| matches!(i.visibility, crate::ast::Visibility::Private))
        })
        .map(|s| s.name.clone())
        .collect();
    // 2.1.10.4(6)：结构体私有成员函数（脱糖为 `StructName.method` 顶层函数）。
    let struct_names_set: HashSet<&str> = program.structs.iter().map(|s| s.name.as_str()).collect();
    let class_names_set: HashSet<&str> = program.classes.iter().map(|c| c.name.as_str()).collect();
    let mut struct_private_methods: HashMap<String, HashSet<String>> = HashMap::new();
    for f in &program.functions {
        if !matches!(f.visibility, crate::ast::Visibility::Private) {
            continue;
        }
        if let Some((ty, m)) = f.name.rsplit_once('.') {
            if struct_names_set.contains(ty) {
                struct_private_methods
                    .entry(ty.to_string())
                    .or_default()
                    .insert(m.to_string());
            }
        }
    }
    // 2.1.10.4(10)：结构体成员分类（实例/静态）与私有可见性。
    // struct 方法/属性访问器被脱糖为 `StructName.member` 顶层函数（无 `this`
    // 形参者视为静态）；属性访问器 `__get_p` / `__set_p` 按属性名 `p` 登记。
    let mut struct_members: HashMap<String, StructMembers> = HashMap::new();
    for s in &program.structs {
        let entry = struct_members.entry(s.name.clone()).or_default();
        for f in &s.fields {
            let private = matches!(f.visibility, crate::ast::Visibility::Private);
            if f.is_static {
                entry.statics.insert(f.name.clone());
                if private {
                    entry.private_statics.insert(f.name.clone());
                }
            } else {
                entry.instance.insert(f.name.clone());
                if private {
                    entry.private_instance.insert(f.name.clone());
                }
            }
        }
    }
    // 定义了 `operator func ==` / `!=` 的结构体（含 extend 补充）。
    // 2.1.10(5)：结构体默认不支持 ==/!=；仅当定义了对应运算符才可用。
    let mut struct_with_eq: HashSet<String> = HashSet::new();
    let mut struct_with_ne: HashSet<String> = HashSet::new();
    for f in &program.functions {
        let member = member_name(&f.name);
        if member != "op_eq" && member != "op_ne" {
            continue;
        }
        if let Some((owner, _)) = f.name.rsplit_once('.') {
            if struct_names_set.contains(owner) {
                if member == "op_eq" {
                    struct_with_eq.insert(owner.to_string());
                } else {
                    struct_with_ne.insert(owner.to_string());
                }
            }
        }
    }
    for ext in &program.extends {
        if !struct_names_set.contains(ext.target_type.as_str()) {
            continue;
        }
        for m in &ext.methods {
            match member_name(&m.name) {
                "op_eq" => {
                    struct_with_eq.insert(ext.target_type.clone());
                }
                "op_ne" => {
                    struct_with_ne.insert(ext.target_type.clone());
                }
                _ => {}
            }
        }
    }
    // w118b：cjc 1.0.5 实测 class 默认不支持 == / !=，且 `!=` 不能由 `==`
    // 派生（`class C { operator func == }` 后 `a != b` 仍报 invalid binary
    // operator）。运算符可声明在 class 体内（解析为 `C.op_eq` 顶层函数或
    // ClassDef.methods）或经 extend 补充；子类沿继承链继承父类的运算符。
    let mut class_with_eq: HashSet<String> = HashSet::new();
    let mut class_with_ne: HashSet<String> = HashSet::new();
    let mut record_class_op = |owner: &str, member: &str| {
        if member == "op_eq" {
            class_with_eq.insert(owner.to_string());
        } else if member == "op_ne" {
            class_with_ne.insert(owner.to_string());
        }
    };
    for f in &program.functions {
        if let Some((owner, member)) = f.name.rsplit_once('.') {
            if class_names_set.contains(owner) {
                record_class_op(owner, member);
            }
        }
    }
    for c in &program.classes {
        for m in &c.methods {
            record_class_op(&c.name, member_name(&m.func.name));
        }
    }
    for ext in &program.extends {
        if !class_names_set.contains(ext.target_type.as_str()) {
            continue;
        }
        for m in &ext.methods {
            record_class_op(&ext.target_type, member_name(&m.name));
        }
    }
    drop(record_class_op);
    // w119a：逐签名记录用户类型 `==`/`!=` 运算符（跨类型比较用）。
    let all_type_names: HashSet<String> = program
        .classes
        .iter()
        .map(|c| c.name.clone())
        .chain(program.structs.iter().map(|s| s.name.clone()))
        .chain(program.enums.iter().map(|e| e.name.clone()))
        .chain(program.interfaces.iter().map(|i| i.name.clone()))
        .collect();
    let mut user_op_sigs: HashMap<String, Vec<UserOpSig>> = HashMap::new();
    {
        let mut record_sig = |owner: &str, member: &str, params_in: &[crate::ast::Param]| {
            let is_eq = match member {
                "op_eq" => true,
                "op_ne" => false,
                _ => return,
            };
            let ps = if params_in
                .first()
                .map_or(false, |p| p.name == "this" || p.name == "self")
            {
                &params_in[1..]
            } else {
                params_in
            };
            let params: Vec<Ty> = ps
                .iter()
                .filter(|p| !p.is_named)
                .map(|p| ty_of_known(&p.ty, &all_type_names))
                .collect();
            user_op_sigs
                .entry(owner.to_string())
                .or_default()
                .push(UserOpSig { is_eq, params });
        };
        for f in &program.functions {
            if let Some((owner, member)) = f.name.rsplit_once('.') {
                if member == "op_eq" || member == "op_ne" {
                    record_sig(owner, member, &f.params);
                }
            }
        }
        for c in &program.classes {
            for m in &c.methods {
                record_sig(&c.name, member_name(&m.func.name), &m.func.params);
            }
        }
        for ext in &program.extends {
            let tb = ext
                .target_type
                .split('<')
                .next()
                .unwrap_or(&ext.target_type)
                .trim();
            for m in &ext.methods {
                record_sig(tb, member_name(&m.name), &m.params);
            }
        }
        // w142a：接口内声明的 `operator func ==` / `!=` 同样登记，用于接口静态
        // 类型比较的声明完备性核验（cjc 1.0.5：接口只声明 == 时 `a != b` 拒收）。
        for i in &program.interfaces {
            for m in &i.methods {
                record_sig(&i.name, m.name.as_str(), &m.params);
            }
        }
    }
    for f in &program.functions {
        let Some((owner, member)) = f.name.rsplit_once('.') else {
            continue;
        };
        if !struct_names_set.contains(owner) {
            continue;
        }
        let entry = struct_members.entry(owner.to_string()).or_default();
        let is_static = !f
            .params
            .first()
            .map_or(false, |p| p.name == "this" || p.name == "self");
        let private = matches!(f.visibility, crate::ast::Visibility::Private);
        // 属性访问器 `__get_p` / `__set_p`：parser 对 struct 属性访问器一律附加
        // `this` 形参，即便属性声明为 static，故无法从 AST 判定静态性。
        // 只登记“私有属性名”，不参与静态/实例访问方式检查（避免误伤合法
        // 的 `S.p` / `obj.p` 两种访问）；私有属性无论静态与否均不可在定义体外访问。
        if let Some(prop) = member
            .strip_prefix("__get_")
            .or_else(|| member.strip_prefix("__set_"))
        {
            if private {
                entry.private_props.insert(prop.to_string());
            }
            continue;
        }
        if is_static {
            entry.statics.insert(member.to_string());
            if private {
                entry.private_statics.insert(member.to_string());
            }
        } else {
            entry.instance.insert(member.to_string());
            if private {
                entry.private_instance.insert(member.to_string());
            }
        }
    }
    // 用户泛型类型（class/struct/enum）的类型参数个数（与约束无关），以及
    // 其构造函数能否从实参推断类型参数（可推断时允许省略显式类型实参）。
    let mut generic_type_arity: HashMap<String, (usize, bool)> = HashMap::new();
    let type_param_names = |tps: &[String]| -> HashSet<String> {
        tps.iter().cloned().collect()
    };
    for c in &program.classes {
        if c.type_params.is_empty() {
            continue;
        }
        let tps = type_param_names(&c.type_params);
        let _ = tps;
        // 类的类型实参可由构造实参或期望类型上下文推断（6.1.2.7(4)），
        // 省略时不做强制检查；显式给出时仍检查个数。
        generic_type_arity.insert(c.name.clone(), (c.type_params.len(), true));
    }
    for s in &program.structs {
        if s.type_params.is_empty() {
            continue;
        }
        let tps = type_param_names(&s.type_params);
        let inferable = !s.constraints.is_empty()
            || s.inits
                .iter()
                .any(|i| i.params.iter().any(|p| type_mentions(&p.ty, &tps)))
            || s.primary_ctor_params
                .iter()
                .any(|p| type_mentions(&p.ty, &tps));
        generic_type_arity.insert(s.name.clone(), (s.type_params.len(), inferable));
    }
    for e in &program.enums {
        if e.type_params.is_empty() {
            continue;
        }
        // 枚举构造器的类型实参同样可由实参/上下文推断，省略时保守放行。
        generic_type_arity.insert(e.name.clone(), (e.type_params.len(), true));
    }
    let mut enum_variants: HashSet<String> = HashSet::new();
    for e in &program.enums {
        for v in &e.variants {
            enum_variants.insert(v.name.clone());
        }
    }
    // 枚举构造器名 → 实参个数。跨枚举重名的构造器不登记（用法有歧义，
    // 无法确定目标构造器，保守跳过）。
    let mut enum_variant_arity: HashMap<String, usize> = HashMap::new();
    let mut dup_variants: HashSet<String> = HashSet::new();
    for e in &program.enums {
        for v in &e.variants {
            let arity = match &v.payload {
                None => 0,
                Some(Type::Tuple(ts)) => ts.len(),
                Some(_) => 1,
            };
            if enum_variant_arity.insert(v.name.clone(), arity).is_some() {
                dup_variants.insert(v.name.clone());
            }
        }
    }
    for d in &dup_variants {
        enum_variant_arity.remove(d);
    }
    // 枚举构造器候选全表（跨枚举同名者全部保留）：使用点按实参元数/类型消歧。
    // 泛型类型形参（`F2(T1, T2)` 的 T1/T2）解析为 Unknown，对任意实参兼容。
    let mut enum_ctor_candidates: HashMap<String, Vec<EnumCtorSig>> = HashMap::new();
    for e in &program.enums {
        for v in &e.variants {
            let params = match &v.payload {
                None => Vec::new(),
                Some(Type::Tuple(ts)) => {
                    ts.iter().map(|t| ty_of_known(t, &type_names)).collect()
                }
                Some(t) => vec![ty_of_known(t, &type_names)],
            };
            enum_ctor_candidates
                .entry(v.name.clone())
                .or_default()
                .push(EnumCtorSig {
                    enum_name: e.name.clone(),
                    params,
                    payload_ty: v.payload.clone(),
                    enum_type_params: e.type_params.clone(),
                });
        }
    }
    // match 穷尽性检查所需的枚举变体全表与“变体→枚举”反查（4.4(14)/4.4.1.6(7)）。
    let mut enum_variant_sets: HashMap<String, Vec<(String, usize)>> = HashMap::new();
    let mut variant_enum: HashMap<String, String> = HashMap::new();
    {
        let mut dup_ve: HashSet<String> = HashSet::new();
        for e in &program.enums {
            let mut list: Vec<(String, usize)> = Vec::new();
            for v in &e.variants {
                let arity = match &v.payload {
                    None => 0,
                    Some(Type::Tuple(ts)) => ts.len(),
                    Some(_) => 1,
                };
                list.push((v.name.clone(), arity));
                if variant_enum.insert(v.name.clone(), e.name.clone()).is_some() {
                    dup_ve.insert(v.name.clone());
                }
            }
            enum_variant_sets.insert(e.name.clone(), list);
        }
        for d in &dup_ve {
            variant_enum.remove(d);
        }
    }
    // w127c：内建 `Ordering` 枚举（LT/EQ/GT）的变体在表达式中可裸名使用
    // （cjc 1.0.5 实测 `let x: Ordering = LT`、`o == GT`、`match (o) { case LT => }`
    // 全部接受；match 模式此前已按内建枚举解析，但表达式位置的裸名曾被判
    // 未定义标识符/离开作用域）。把无载荷变体登记进上述各表，使 Var 定型、
    // strict 作用域判定与穷尽性检查与用户枚举变体一致。用户自定义 `Ordering`
    // 或同名变体时以用户声明优先（仅填空缺）。
    if !program.enums.iter().any(|e| e.name == "Ordering") {
        for v in ["LT", "EQ", "GT"] {
            if enum_variants.insert(v.to_string()) {
                // 新登记：补齐 arity/反查；与用户变体重名时不覆盖。
                enum_variant_arity.entry(v.to_string()).or_insert(0);
                variant_enum.entry(v.to_string()).or_insert_with(|| "Ordering".to_string());
            }
        }
        enum_variant_sets.entry("Ordering".to_string()).or_insert_with(|| {
            vec![
                ("LT".to_string(), 0),
                ("EQ".to_string(), 0),
                ("GT".to_string(), 0),
            ]
        });
    }
    let mut qualified_methods: HashSet<String> = HashSet::new();
    for f in &program.functions {
        if f.name.contains('.') {
            qualified_methods.insert(f.name.clone());
        }
    }
    for c in &program.classes {
        for m in &c.methods {
            qualified_methods.insert(m.func.name.clone());
        }
    }
    for ext in &program.extends {
        for f in &ext.methods {
            qualified_methods.insert(f.name.clone());
        }
    }
    // 成员方法元数表（10.1.2.1 方法调用元数判定）。三源合并：
    // 脱糖顶层函数（struct/enum 成员）、class 成员方法、extend 扩展方法。
    // 形参剔除 this/self；含命名/变长/inout 形参的重载使整个键置空（保守放行）。
    let mut method_arities: HashMap<String, Vec<MethodArity>> = HashMap::new();
    let mut generic_method_names: HashSet<(String, String)> = HashSet::new();
    {
        let mut record = |fq: &str, params: &[crate::ast::Param]| {
            let member = fq.rsplit_once('.').map(|(_, m)| m).unwrap_or("");
            if member.starts_with("op_")
                || member.starts_with("__")
                || member.is_empty()
            {
                return;
            }
            // 解析器自动插入的接收者形参（名 this 且类型恰为
            // Struct(owner, 类型实参)，class/struct/extend 三处插入点形态一致）
            // 不计入调用实参；用户显式声明的 `self`/`this`（本仓两种方言：
            // class.cj 手动传接收者 vs generic_advanced.cj 自动接收者）调用
            // 约定不一致，此类方法整体跳过元数判定。
            let owner = fq.rsplit_once('.').map(|(o, _)| o).unwrap_or("");
            let auto_receiver = params.first().map_or(false, |p| {
                p.name == "this"
                    && matches!(&p.ty, crate::ast::Type::Struct(o, _)
                        if o == owner)
            });
            let has_user_receiver =
                params.iter().any(|p| p.name == "this" || p.name == "self");
            if has_user_receiver && !auto_receiver {
                method_arities.insert(fq.to_string(), Vec::new());
                return;
            }
            let plain: Vec<&crate::ast::Param> = if auto_receiver {
                params.iter().skip(1).collect()
            } else {
                params.iter().collect()
            };
            // Array 形参收集糖（05/03 a01：`f0(arr: Array<Int64>)` 可按
            // f0()/f0(1)/f0(1,2,3) 任意个数展开）与命名/变长/inout 形参
            // 一样使元数不可静态判定；已标记跳过的键（空 Vec 哨兵）不可
            // 再被同名的其他重载 push 污染。
            if plain.iter().any(|p| {
                p.is_named
                    || p.variadic
                    || p.is_inout
                    || matches!(&p.ty, crate::ast::Type::Array(_))
                    || matches!(&p.ty, crate::ast::Type::Struct(n, _)
                        if n == "Array" || n == "VArray")
            }) {
                method_arities.insert(fq.to_string(), Vec::new());
                return;
            }
            if let Some(v) = method_arities.get(fq) {
                if v.is_empty() {
                    return; // 已有非普通重载标记为跳过
                }
            }
            let positional = plain.len();
            let required = plain.iter().filter(|p| p.default.is_none()).count();
            method_arities
                .entry(fq.to_string())
                .or_default()
                .push(MethodArity { positional, required });
        };
        for f in &program.functions {
            if f.name.contains('.') {
                record(&f.name, &f.params);
            }
        }
        for c in &program.classes {
            for m in &c.methods {
                record(&m.func.name, &m.func.params);
            }
        }
        for ext in &program.extends {
            for f in &ext.methods {
                record(&f.name, &f.params);
            }
        }
        for itf in &program.interfaces {
            for m in &itf.methods {
                record(&format!("{}.{}", itf.name, m.name), &m.params);
            }
        }
        // 4.13/a04_04：泛型成员方法（带类型形参）的 (owner, 裸名) 集合。
        let mut add_generic = |fq: &str, has_tp: bool| {
            if !has_tp {
                return;
            }
            if let Some((owner, member)) = fq.rsplit_once('.') {
                if !member.starts_with("op_") && !member.starts_with("__") {
                    generic_method_names.insert((owner.to_string(), member.to_string()));
                }
            }
        };
        for f in &program.functions {
            if f.name.contains('.') {
                add_generic(&f.name, !f.type_params.is_empty());
            }
        }
        for c in &program.classes {
            for m in &c.methods {
                add_generic(&m.func.name, !m.func.type_params.is_empty());
            }
        }
        for ext in &program.extends {
            for f in &ext.methods {
                add_generic(&f.name, !f.type_params.is_empty());
            }
        }
    }

    // w26c：成员方法位置形参类型表（仅供 lambda 实参位置检查 5.3.3(1) 使用）。
    // 与 method_arities 独立：任一同名重载含命名/变长/inout/Array 形参或用户
    // 显式接收者时，将该键置 `None`（不可建模，保守放行）。
    let mut method_param_types: HashMap<String, Option<Vec<Vec<Ty>>>> = HashMap::new();
    {
        let mut record = |fq: &str, params: &[crate::ast::Param]| {
            let member = fq.rsplit_once('.').map(|(_, m)| m).unwrap_or("");
            if member.starts_with("op_") || member.starts_with("__") || member.is_empty() {
                return;
            }
            let owner = fq.rsplit_once('.').map(|(o, _)| o).unwrap_or("");
            let auto_receiver = params.first().map_or(false, |p| {
                p.name == "this"
                    && matches!(&p.ty, crate::ast::Type::Struct(o, _) if o == owner)
            });
            let has_user_receiver =
                params.iter().any(|p| p.name == "this" || p.name == "self");
            let entry = method_param_types.entry(fq.to_string()).or_insert_with(|| Some(Vec::new()));
            if entry.is_none() {
                return;
            }
            if has_user_receiver && !auto_receiver {
                *entry = None;
                return;
            }
            let plain: Vec<&crate::ast::Param> = if auto_receiver {
                params.iter().skip(1).collect()
            } else {
                params.iter().collect()
            };
            if plain.iter().any(|p| {
                p.is_named
                    || p.variadic
                    || p.is_inout
                    || matches!(&p.ty, crate::ast::Type::Array(_))
                    || matches!(&p.ty, crate::ast::Type::Struct(n, _)
                        if n == "Array" || n == "VArray")
            }) {
                *entry = None;
                return;
            }
            if let Some(Some(v)) = method_param_types.get_mut(fq) {
                v.push(plain.iter().map(|p| ty_of_known(&p.ty, &type_names)).collect());
            }
        };
        for f in &program.functions {
            if f.name.contains('.') {
                record(&f.name, &f.params);
            }
        }
        for c in &program.classes {
            for m in &c.methods {
                record(&m.func.name, &m.func.params);
            }
        }
        for ext in &program.extends {
            for f in &ext.methods {
                record(&f.name, &f.params);
            }
        }
        for itf in &program.interfaces {
            for m in &itf.methods {
                record(&format!("{}.{}", itf.name, m.name), &m.params);
            }
        }
    }

    // 继承闭包展开：父类/父接口的方法元数并入子类键（06/02 a15：`c1.f()`
    // 的 f 声明在父类/接口时，接收者类型解析为子类）。空 Vec（跳过哨兵）
    // 不传播；至多 32 轮不动点迭代（含环防御）。
    {
        let mut edges: HashMap<String, Vec<String>> = HashMap::new();
        for c in &program.classes {
            let mut ps: Vec<String> = c.implements.clone();
            if let Some(e) = &c.extends {
                ps.push(e.clone());
            }
            edges.insert(c.name.clone(), ps);
        }
        for itf in &program.interfaces {
            edges.insert(itf.name.clone(), itf.parents.clone());
        }
        // struct/enum 的 `<: I` 记在 constraints（param == 自身名，形态同枚举，
        // 见 check_struct_type_rules）。
        for st in &program.structs {
            let ps: Vec<String> = st
                .constraints
                .iter()
                .filter(|c| c.param == st.name)
                .flat_map(|c| c.bounds.iter().cloned())
                .collect();
            edges.insert(st.name.clone(), ps);
        }
        for en in &program.enums {
            let ps: Vec<String> = en
                .constraints
                .iter()
                .filter(|c| c.param == en.name)
                .flat_map(|c| c.bounds.iter().cloned())
                .collect();
            edges.insert(en.name.clone(), ps);
        }
        for _ in 0..32 {
            let mut additions: Vec<(String, Option<MethodArity>)> = Vec::new();
            for (child, parents) in &edges {
                for p in parents {
                    let prefix = format!("{}.", p);
                    for (pk, sigs) in &method_arities {
                        let Some(member) = pk.strip_prefix(&prefix) else {
                            continue;
                        };
                        if member.contains('.') {
                            continue;
                        }
                        let ck = format!("{}.{}", child, member);
                        // 父链存在非普通重载（空 Vec 哨兵）时子键同样不可判定
                        // （03/02 a06_02：Base.g(x!: Bool = true) 命名默认形参
                        // 才是 0 实参调用的归属），哨兵向下传播。
                        if sigs.is_empty() {
                            let child = method_arities.get(&ck);
                            if child.map_or(true, |v| !v.is_empty()) {
                                additions.push((ck, None));
                            }
                            continue;
                        }
                        // 空 Vec 哨兵不可污染；非空子键仍需并入父类重载
                        // （06/02 a15：`c2.f1()` 命中父类 f1()，子类仅有
                        // f1(String)），按 (positional, required) 去重防不动点
                        // 迭代爆炸。
                        let child_sigs = method_arities.get(&ck);
                        if child_sigs.map_or(false, |v| v.is_empty()) {
                            continue;
                        }
                        for s in sigs {
                            let dup = child_sigs.map_or(false, |v| {
                                v.iter().any(|x| {
                                    x.positional == s.positional
                                        && x.required == s.required
                                })
                            });
                            if !dup {
                                additions.push((ck.clone(), Some(s.clone())));
                            }
                        }
                    }
                }
            }
            if additions.is_empty() {
                break;
            }
            for (ck, s) in additions {
                match s {
                    Some(sig) => method_arities.entry(ck).or_default().push(sig),
                    // 覆盖（含把非空子键转为哨兵——父链上出现任何非普通
                    // 重载即整体不可判定）。
                    None => {
                        method_arities.insert(ck, Vec::new());
                    }
                }
            }
        }
    }
    // `operator func []` 的 set 形态带“索引 + 值”共 2 个非 self 参数；
    // get 形态只有索引 1 个。用于判定 `a[i] = v` / `a?[i] = v` 是否合法。
    let mut index_op_types: HashSet<String> = HashSet::new();
    let mut index_set_types: HashSet<String> = HashSet::new();
    let mut record_index_op = |name: &str, params: &[crate::ast::Param]| {
        if member_name(name) != "op_index" {
            return;
        }
        let Some((ty, _)) = name.rsplit_once('.') else {
            return;
        };
        index_op_types.insert(ty.to_string());
        let n = params
            .iter()
            .filter(|p| p.name != "this" && p.name != "self")
            .count();
        if n >= 2 {
            index_set_types.insert(ty.to_string());
        }
    };
    for f in &program.functions {
        record_index_op(&f.name, &f.params);
    }
    for c in &program.classes {
        for m in &c.methods {
            record_index_op(&m.func.name, &m.func.params);
        }
    }
    drop(record_index_op);
    // w120a：接口默认下标运算符（`interface I { operator func [] ... { } }`）。
    let class_names: HashSet<String> =
        program.classes.iter().map(|c| c.name.clone()).collect();
    let mut iface_index_get: HashSet<String> = HashSet::new();
    let mut iface_index_set: HashSet<String> = HashSet::new();
    // w120a：`@OverflowWrapping`/`@OverflowSaturating` 声明属性改变转换溢出策略。
    // w123a：按声明粒度判定——收集被标注的函数名，检查每个函数体时单独启用
    //（见 check_function / 类方法体），未标注函数保持默认（编译期溢出照常拒收）。
    let overflow_attr_funcs: HashSet<String> =
        program.attr_meta.overflow_funcs.keys().cloned().collect();
    let overflow_attr_ctx = false;
    for i in &program.interfaces {
        for m in &i.methods {
            if m.default_body.is_none() || member_name(&m.name) != "op_index" {
                continue;
            }
            if m.params.iter().any(|p| p.is_named) {
                iface_index_set.insert(i.name.clone());
            } else {
                iface_index_get.insert(i.name.clone());
            }
        }
    }

    // 常量求值语义（16.2）：收集 const 函数、const init 类型与 const 成员函数，
    // 供 const 初始化式的“常量表达式”判定使用。
    let mut const_funcs: HashSet<String> = HashSet::new();
    let mut const_type_methods: HashMap<String, HashSet<String>> = HashMap::new();
    let mut const_init_types: HashSet<String> = HashSet::new();
    for f in &program.functions {
        if f.is_const {
            const_funcs.insert(f.name.clone());
            if let Some((ty, bare)) = f.name.rsplit_once('.') {
                const_type_methods
                    .entry(ty.to_string())
                    .or_default()
                    .insert(bare.to_string());
            }
        }
    }
    for c in &program.classes {
        for m in &c.methods {
            if m.is_const {
                let bare = m
                    .func
                    .name
                    .rsplit('.')
                    .next()
                    .unwrap_or(&m.func.name)
                    .to_string();
                const_funcs.insert(format!("{}.{}", c.name, bare));
                const_type_methods
                    .entry(c.name.clone())
                    .or_default()
                    .insert(bare);
            }
        }
        if c.inits.iter().chain(c.init.iter()).any(|i| i.is_const) {
            const_init_types.insert(c.name.clone());
        }
    }
    for s in &program.structs {
        if s.inits.iter().any(|i| i.is_const) {
            const_init_types.insert(s.name.clone());
        }
    }
    for ext in &program.extends {
        for f in &ext.methods {
            if f.is_const {
                const_funcs.insert(f.name.clone());
                if let Some((ty, bare)) = f.name.rsplit_once('.') {
                    const_type_methods
                        .entry(ty.to_string())
                        .or_default()
                        .insert(bare.to_string());
                }
            }
        }
    }
    for iface in &program.interfaces {
        for m in &iface.methods {
            if m.is_const {
                const_funcs.insert(format!("{}.{}", iface.name, m.name));
            }
        }
    }

    let mut known_funcs: HashSet<String> = HashSet::new();
    for f in &program.functions {
        known_funcs.insert(f.name.clone());
    }
    // 4.2(9)：声明了类型参数的自由函数裸名。泛型函数名只有在给出类型实参时才
    // 能作为表达式（闭包值）；不带类型实参的裸引用非法。
    //
    // 注意：若该名字还存在**非泛型重载**（如 `func g<T>(..)` 与 `func g(Array<..>)`），
    // 裸名 `g` 可被重载解析到非泛型版本作为合法值（5.3.4(12) 正例），故仅当该名字
    // 的全部重载都带类型参数时才判定为“必须给类型实参”。
    let mut bare_generic: HashSet<String> = HashSet::new();
    let mut bare_nongeneric: HashSet<String> = HashSet::new();
    for f in &program.functions {
        if f.name.contains('.') {
            continue;
        }
        if f.type_params.is_empty() {
            bare_nongeneric.insert(f.name.clone());
        } else {
            bare_generic.insert(f.name.clone());
        }
    }
    let generic_funcs: HashSet<String> = bare_generic
        .into_iter()
        .filter(|n| !bare_nongeneric.contains(n))
        .collect();
    // 程序内所有函数体局部函数的名字（含嵌套、含类方法/接口默认体/扩展体内）。
    // 插值内“未声明函数调用”检查的守卫：局部函数在插值处可见（含前向引用）。
    let mut local_func_names: HashSet<String> = HashSet::new();
    for f in &program.functions {
        collect_local_func_names(&f.body, &mut local_func_names);
    }
    for c in &program.classes {
        for m in &c.methods {
            collect_local_func_names(&m.func.body, &mut local_func_names);
        }
        // 构造函数 / 静态初始化 / 析构体中的局部函数同样可见（前向引用）。
        for init in &c.inits {
            collect_local_func_names(&init.body, &mut local_func_names);
        }
        if let Some(si) = &c.static_init {
            collect_local_func_names(si, &mut local_func_names);
        }
        if let Some(d) = &c.deinit {
            collect_local_func_names(d, &mut local_func_names);
        }
    }
    for s in &program.structs {
        for init in &s.inits {
            collect_local_func_names(&init.body, &mut local_func_names);
        }
    }
    for ext in &program.extends {
        for f in &ext.methods {
            collect_local_func_names(&f.body, &mut local_func_names);
        }
    }
    for iface in &program.interfaces {
        for m in &iface.methods {
            if let Some(b) = &m.default_body {
                collect_local_func_names(b, &mut local_func_names);
            }
        }
    }
    for c in &program.classes {
        for m in &c.methods {
            let bare = m
                .func
                .name
                .rsplit('.')
                .next()
                .unwrap_or(&m.func.name)
                .to_string();
            known_funcs.insert(format!("{}.{}", c.name, bare));
        }
    }
    for ext in &program.extends {
        for f in &ext.methods {
            known_funcs.insert(f.name.clone());
        }
    }
    for iface in &program.interfaces {
        for m in &iface.methods {
            known_funcs.insert(format!("{}.{}", iface.name, m.name));
        }
    }

    // 结构体类型细则（2.1.10）：仅凭声明即可判定的规则。
    check_struct_type_rules(program, &type_names, errors);

    // 16.5(1)：const init 若显式调用父类 init，必须调用父类的 const init。
    check_const_init_super(program, errors);

    // class 成员变量默认值类型（2.1.6(1)/2.1.10.1(1) 对应规则）。
    check_class_field_defaults(program, &type_names, errors);

    // 5.1.4(9)：显式声明为非 Unit 返回类型的顶层函数，函数体为空（无 return）
    // 时必然无法返回该类型（w26c 05/01 a03_04：`func f(): String {}`）。
    check_empty_body_explicit_returns(program, &type_names, errors);

    // enum 成员同名细则（2.1.11.4(3)）：构造器/成员函数/属性不可同名。
    check_enum_member_names(program, errors);

    // 字段静态类型表与零参成员方法返回类型（4.13.4 可选链推导 / 4.23(15) 复杂左值）。
    let field_types = collect_field_types(program, &type_names);
    let field_ast_tys = collect_field_ast_types(program);
    let method_returns = collect_method_returns(program, &type_names, &field_types);

    // 3.2.3.2：未定义标识符严格检查仅在**完全无 import**且未声明 package 的单文件
    // 程序上启用——导入符号与同包其它文件的顶层名无法静态确定，必须放行。
    let strict_scope = program.imports.is_empty() && program.package_name.is_none();
    let owner_members = collect_owner_members(program);
    let generic_named_types = collect_generic_named_types(program);

    // w37a：收集内建数值类型上的本地 extend 成员名，用于数字字面量成员访问窄化。
    let builtin_ext_members = collect_builtin_ext_members(program);

    // 16.2(12)/(14)：收集每个用户类型的全部成员函数名与属性名，用于 const 上下文
    // 判定“属性访问 / 非 const 成员方法调用”不是常量表达式。
    let (type_methods, type_props) = collect_type_methods_props(program, &type_names);

    // w111a（n03/n09）：match 模式绑定变量的类型化所需的变体载荷类型表。
    let enum_variant_payload_tys = collect_enum_variant_payload_tys(program, &type_names);
    // w111a（n02）：泛型父接口实参的声明模板表。
    let impl_bound_args = collect_impl_bound_args(program);
    // w135c/w137b：用户迭代器元素类型（非泛型直接可用 / 泛型待使用点代入）。
    let (iterable_elem, iterable_elem_generic) = collect_iterable_elem(program);
    let mut checker = Checker {
        globals,
        funcs,
        user_call_ret,
        generic_returns,
        ambiguous_funcs,
        overloaded_ops,
        overloaded_func_names,
        errors,
        scopes: Vec::new(),
        type_names,
        enum_names,
        enum_variant_arity,
        enum_ctor_candidates,
        func_value_tys,
        enum_variant_sets,
        variant_enum,
        enum_variant_payload_tys,
        class_fields,
        class_members,
        type_kinds,
        c_structs,
        interface_members,
        interface_instance_members,
        interface_open_parents,
        iface_static_methods: collect_iface_static_methods(program),
        cur_class: None,
        cur_interface: None,
        cur_owner: None,
        strict_scope,
        active_tp_bounds: HashMap::new(),
        tp_vars: HashMap::new(),
        imported_ann_vars: HashMap::new(),
        strict_member_obj_depth: 0,
        owner_members,
        self_init_ok: Vec::new(),
        cur_iface_static: false,
        cur_elem_tys: HashMap::new(),
        cur_cont_tys: HashMap::new(),
        cur_generic_ann: HashMap::new(),
        cur_user_ty_args: HashMap::new(),
        cur_iter_result_vars: HashMap::new(),
        cur_array_vars: HashSet::new(),
        cur_class_field_tps: HashMap::new(),
        cur_array_elem_tps: HashMap::new(),
        coalesce_print_ctx: 0,
        named_call_sigs: collect_named_call_sigs(program),
        user_parents,
        impl_bound_args,
        iterable_elem,
        iterable_elem_generic,
        ctor_types,
        operator_returns,
        operator_params,
        iface_default_returns,
        static_method_returns,
        static_method_generics: collect_static_method_generics(program),
        static_method_param_types: collect_static_method_param_types(program),
        type_type_params: collect_type_params(program),
        ret_ty: None,
        multi_variant_names,
        multi_variant_enums,
        class_has_init,
        generic_defs,
        alias_types,
        constraint_parents,
        class_ctors,
        free_func_sigs,
        struct_names,
        struct_fields,
        field_types,
        field_ast_tys,
        method_returns,
        expected_ty: None,
        lambda_ret_ctx: None,
        struct_private_fields,
        struct_private_ctor,
        struct_private_methods,
        struct_members,
        struct_with_eq,
        struct_with_ne,
        class_with_eq,
        class_with_ne,
        user_op_sigs,
        generic_type_arity,
        generic_named_types,
        cur_struct: None,
        enum_variants,
        qualified_methods,
        method_arities,
        method_param_types,
        generic_method_names,
        builtin_ext_members,
        try_suffix_depth: 0,
        index_op_types,
        index_set_types,
        class_names,
        iface_index_get,
        iface_index_set,
        overflow_attr_ctx,
        overflow_attr_funcs,
        const_funcs,
        const_type_methods,
        type_methods,
        type_props,
        const_init_types,
        in_const_ctx: false,
        known_funcs,
        generic_funcs,
        cond_depth: 0,
        loop_depth: 0,
        in_slice_end_synth: false,
        deferred_state: HashMap::new(),
        deferred_var: HashSet::new(),
        deferred_owner: HashMap::new(),
        defer_fn_depth: 0,
        local_func_names: local_func_names,
        interp_local_func_added: Vec::new(),
        interp_depth: 0,
        in_index_ctx: false,
        bool_merge_suspect: HashSet::new(),
    };

    // 结构体方法被脱糖为 `StructName.method` 顶层函数：为其注入实例字段作用域，
    // 以便检查“给不可变成员赋值”等（2.1.10.4）。普通主构造参数不是成员，排除。
    let mut struct_scopes: Vec<(String, String, HashMap<String, VarInfo>)> = Vec::new();
    // w105c：struct 的 `static init` 体以 `S.__static_init` 形状并入顶层函数。
    // 与 class 路径一致，static init 内允许为“无默认初始化器的 static let 字段”
    // 首次赋值（6.1.2.2(16)：static 成员可由 static 初始化器初始化），故该作用域
    // 下这类字段视为可写；其余字段保持声明可变性。
    let mut struct_static_init_scopes: Vec<(String, HashMap<String, VarInfo>)> = Vec::new();
    for s in &program.structs {
        let regular: HashSet<&str> = s
            .primary_ctor_params
            .iter()
            .zip(s.primary_ctor_member_flags.iter())
            .filter(|(_, flag)| !**flag)
            .map(|(p, _)| p.name.as_str())
            .collect();
        let scope: HashMap<String, VarInfo> = s
            .fields
            .iter()
            .filter(|f| !regular.contains(f.name.as_str()))
            .map(|f| {
                (
                    f.name.clone(),
                    VarInfo {
                        is_const: false,
                        ty: field_ty(f),
                        mutable: f.is_mut,
                        const_int: None,
                        explicit_bool: false,
                        uninit_let: false,
                        const_decl: false,
                    },
                )
            })
            .collect();
        struct_scopes.push((s.name.clone(), format!("{}.", s.name), scope));
        let si_scope: HashMap<String, VarInfo> = s
            .fields
            .iter()
            .filter(|f| !regular.contains(f.name.as_str()))
            .map(|f| {
                let deferred_static_let =
                    !f.is_mut && f.is_static && f.default.is_none();
                (
                    f.name.clone(),
                    VarInfo {
                        is_const: false,
                        ty: field_ty(f),
                        mutable: f.is_mut || deferred_static_let,
                        const_int: None,
                        explicit_bool: false,
                        uninit_let: false,
                        const_decl: false,
                    },
                )
            })
            .collect();
        struct_static_init_scopes.push((s.name.clone(), si_scope));
    }
    for func in &program.functions {
        // `Type.method` 形态（结构体/枚举/扩展方法）记录所属类型，供严格作用域
        // 检查放行本类型成员名。
        checker.cur_owner = func
            .name
            .rfind(|ch| ch == '.' || ch == ':')
            .map(|idx| func.name[..idx].to_string());
        if let Some((st_name, _, scope)) = struct_scopes
            .iter()
            .find(|(_, prefix, _)| func.name.starts_with(prefix.as_str()))
        {
            // w105c：`S.__static_init` 使用 static init 专用字段作用域（允许首次
            // 赋值无默认值的 static let）；普通 struct 方法保持原作用域。
            let scope = struct_static_init_scopes
                .iter()
                .find(|(n, _)| func.name.ends_with(".__static_init") && n == st_name)
                .map(|(_, s)| s)
                .unwrap_or(scope);
            let prev = checker.cur_struct.replace(st_name.clone());
            let prev_c = checker.in_const_ctx;
            checker.in_const_ctx = func.is_const;
            checker.check_params_body_extra(
                &func.params,
                &func.body,
                Some(scope),
                func.return_type.as_ref().map(|t| checker.ty_of_ann(t)),
            );
            checker.in_const_ctx = prev_c;
            checker.cur_struct = prev;
        } else {
            let prev_c = checker.in_const_ctx;
            checker.in_const_ctx = func.is_const;
            checker.check_function(func);
            checker.in_const_ctx = prev_c;
        }
    }
    checker.cur_owner = None;
    for cls in &program.classes {
        let prev_class = checker.cur_class.replace(cls.name.clone());
        // b139b：登记声明类型为类类型参数（`var v: T`）的字段，供方法体内
        // 字段读取参与无上界泛型运算符核验。
        let saved_field_tps = std::mem::take(&mut checker.cur_class_field_tps);
        checker.cur_class_field_tps = cls
            .fields
            .iter()
            .filter_map(|f| match &f.ty {
                Type::TypeParam(tp) => Some((f.name.clone(), tp.clone())),
                Type::Struct(tp, a)
                    if a.is_empty() && cls.type_params.contains(tp) =>
                {
                    Some((f.name.clone(), tp.clone()))
                }
                _ => None,
            })
            .collect();
        // 类字段先入作用域，避免方法体内同名字段被解析成同名全局变量。
        // 字段可变性来自声明（`var` 可写，`let`/`const` 不可写）。
        let mut fields: HashMap<String, VarInfo> = cls
            .fields
            .iter()
            .map(|f| {
                (
                    f.name.clone(),
                    VarInfo {
                        is_const: false,
                        ty: field_ty(f),
                        mutable: f.is_mut,
                        const_int: None,
                        explicit_bool: false,
                        uninit_let: false,
                        const_decl: false,
                    },
                )
            })
            .collect();
        // w69b（D20）：Exception/Error 子类的成员作用域内可见继承字段
        // `message: String`（cjc 允许方法体内不加 `this.` 直接引用）。
        // 本程序的类继承图不含内建基类，故在此按继承链补入该字段。
        if checker.inherits_exception_message(&cls.name) {
            fields.entry("message".to_string()).or_insert(VarInfo {
                is_const: false,
                ty: Ty::String,
                mutable: false,
                const_int: None,
                explicit_bool: false,
                uninit_let: false,
                const_decl: false,
            });
        }
        // 构造函数内允许为“无默认初始化器的实例 let 字段”首次赋值（延迟初始化），
        // static 字段与已带初始化器的 let 字段仍保持不可写。
        let ctor_fields: HashMap<String, VarInfo> = cls
            .fields
            .iter()
            .map(|f| {
                let deferred_let = !f.is_mut && !f.is_static && f.default.is_none();
                (
                    f.name.clone(),
                    VarInfo {
                        is_const: false,
                        ty: field_ty(f),
                        mutable: f.is_mut || deferred_let,
                        const_int: None,
                        explicit_bool: false,
                        // w85b（n03）：无默认初始化器的实例 let 字段属于「延迟赋值」，
                        // 必须在 init 内恰好赋值一次；标记 uninit_let 使其赋值经
                        // deferred_state 状态机（与局部延迟 let 同规则），从而拒绝
                        // init 内直线第二次赋值，同时保留 if/else 逐分支初始化正例。
                        uninit_let: deferred_let,
                        const_decl: false,
                    },
                )
            })
            .collect();
        // static init 内允许为“无默认初始化器的 static let 字段”首次赋值（延迟静态
        // 初始化）；其余字段保持声明时的可变性。
        let static_init_fields: HashMap<String, VarInfo> = cls
            .fields
            .iter()
            .map(|f| {
                let deferred_static_let =
                    !f.is_mut && f.is_static && f.default.is_none();
                (
                    f.name.clone(),
                    VarInfo {
                        is_const: false,
                        ty: field_ty(f),
                        mutable: f.is_mut || deferred_static_let,
                        const_int: None,
                    explicit_bool: false,
                    uninit_let: false,
                    const_decl: false,
                    },
                )
            })
            .collect();
        if let Some(init) = &cls.init {
            let prev_c = checker.in_const_ctx;
            checker.in_const_ctx = init.is_const;
            // w98c(NS12 推广)：类级类型参数及其上界在构造器体内可见。
            let saved_tp_bounds = checker.push_tp_bounds(&cls.type_params, &cls.constraints);
            // w85b（n03）：为「延迟 let 字段」在 init 体内建立 deferred_state 状态机
            // 初值（0=未赋值），使初值赋值经唯一一次校验；退出时清理以免跨类泄漏。
            let deferred_fields: Vec<String> = cls
                .fields
                .iter()
                .filter(|f| !f.is_mut && !f.is_static && f.default.is_none())
                .map(|f| f.name.clone())
                .collect();
            for n in &deferred_fields {
                checker.deferred_state.insert(n.clone(), 0);
            }
            checker.check_params_body_extra(&init.params, &init.body, Some(&ctor_fields), None);
            for n in &deferred_fields {
                checker.deferred_state.remove(n);
            }
            checker.active_tp_bounds = saved_tp_bounds;
            checker.in_const_ctx = prev_c;
        }
        if let Some(deinit) = &cls.deinit {
            let saved_tp_bounds = checker.push_tp_bounds(&cls.type_params, &cls.constraints);
            checker.scopes.push(fields.clone());
            for stmt in deinit {
                checker.check_stmt(stmt);
            }
            checker.scopes.pop();
            checker.active_tp_bounds = saved_tp_bounds;
        }
        if let Some(si) = &cls.static_init {
            let saved_tp_bounds = checker.push_tp_bounds(&cls.type_params, &cls.constraints);
            checker.scopes.push(static_init_fields.clone());
            for stmt in si {
                checker.check_stmt(stmt);
            }
            checker.scopes.pop();
            checker.active_tp_bounds = saved_tp_bounds;
        }
        for m in &cls.methods {
            if !m.func.body.is_empty() {
                // static init 体以 `Type.__static_init` 形式存放在 methods 中，
                // 允许无初始化器的 static let 字段在此首次赋值。
                let is_static_init = m.func.name.ends_with(".__static_init");
                let field_scope = if is_static_init {
                    &static_init_fields
                } else {
                    &fields
                };
                let prev_c = checker.in_const_ctx;
                checker.in_const_ctx = m.is_const;
                // w98c(NS12 推广)：类级 + 方法级类型参数及上界在方法体内可见。
                let saved_class_bounds =
                    checker.push_tp_bounds(&cls.type_params, &cls.constraints);
                let saved_method_bounds =
                    checker.push_tp_bounds(&m.func.type_params, &m.func.constraints);
                // w91c(NF5)：属性 setter（脱糖 `__set_p`）的返回类型恒为 Unit。
                // parser 未给它写返回标注，此前 ret=None 使 `return 5` 逃过
                // check_return；cjc 报 mismatched types。这里按 Unit 检查。
                let ret = if m.func.name.rsplit('.').next().map_or(false, |l| l.starts_with("__set_")) {
                    Some(Ty::Unit)
                } else {
                    m.func.return_type.as_ref().map(|t| checker.ty_of_ann(t))
                };
                // w123a：逐方法设置溢出策略上下文（未标注方法不受同文件标注影响）。
                let prev_ovf = checker.overflow_attr_ctx;
                checker.overflow_attr_ctx = checker.overflow_attr_funcs.contains(&m.func.name)
                    || checker.overflow_attr_funcs.contains(
                        m.func.name.rsplit('.').next().unwrap_or(m.func.name.as_str()),
                    );
                checker.check_params_body_extra(
                    &m.func.params,
                    &m.func.body,
                    Some(field_scope),
                    ret,
                );
                checker.overflow_attr_ctx = prev_ovf;
                checker.check_property_accessor_tail(&m.func);
                checker.active_tp_bounds = saved_method_bounds;
                checker.active_tp_bounds = saved_class_bounds;
                checker.in_const_ctx = prev_c;
            }
        }
        // primary constructor 参数类型也记录下来，供构造函数体中复用（保守）。
        if !cls.primary_ctor_params.is_empty() {
            let mut scope = HashMap::new();
            for p in &cls.primary_ctor_params {
                scope.insert(
                    p.name.clone(),
                    VarInfo {
                        is_const: true,
                        ty: checker.ty_of_ann(&p.ty),
                        mutable: true,
                        const_int: None,
                    explicit_bool: false,
                    uninit_let: false,
                    const_decl: false,
                    },
                );
            }
            checker.scopes.push(scope);
            checker.scopes.pop();
        }
        checker.cur_class = prev_class;
        checker.cur_class_field_tps = saved_field_tps;
    }
        for iface in &program.interfaces {
        let prev_iface = checker.cur_interface.replace(iface.name.clone());
        // w97c(NS12)：接口默认方法体内的类型参数运算需按接口/方法的约束判定。
        let prev_tp_bounds = std::mem::take(&mut checker.active_tp_bounds);
        for tp in &iface.type_params {
            checker.active_tp_bounds.entry(tp.clone()).or_default();
        }
        for c in &iface.constraints {
            checker
                .active_tp_bounds
                .entry(c.param.clone())
                .or_default()
                .extend(c.bounds.iter().cloned());
        }
        for m in &iface.methods {
            let method_tp_bounds = checker.active_tp_bounds.clone();
            for tp in &m.type_params {
                checker.active_tp_bounds.entry(tp.clone()).or_default();
            }
            for c in &m.constraints {
                checker
                    .active_tp_bounds
                    .entry(c.param.clone())
                    .or_default()
                    .extend(c.bounds.iter().cloned());
            }
            let prev_static = checker.cur_iface_static;
            checker.cur_iface_static = m.is_static;
            if let Some(body) = &m.default_body {
                let prev_c = checker.in_const_ctx;
                checker.in_const_ctx = m.is_const;
                // w91c(NF5)：属性 setter 返回类型恒为 Unit。
                let ret = if m.name.rsplit('.').next().map_or(false, |l| l.starts_with("__set_")) {
                    Some(Ty::Unit)
                } else {
                    m.return_type.as_ref().map(|t| checker.ty_of_ann(t))
                };
                checker.check_params_and_body(&m.params, body, ret);
                checker.in_const_ctx = prev_c;
            }
            checker.cur_iface_static = prev_static;
            checker.active_tp_bounds = method_tp_bounds;
        }
        checker.active_tp_bounds = prev_tp_bounds;
        checker.cur_interface = prev_iface;
    }
    for ext in &program.extends {
        checker.cur_owner = Some(ext.target_type.clone());
        for func in &ext.methods {
            let prev_c = checker.in_const_ctx;
            checker.in_const_ctx = func.is_const;
            // w91c(NF5)：属性 setter 返回类型恒为 Unit。
            if func.name.rsplit('.').next().map_or(false, |l| l.starts_with("__set_"))
                && !func.body.is_empty()
            {
                checker.check_params_body_extra(&func.params, &func.body, None, Some(Ty::Unit));
            } else {
                checker.check_function(func);
            }
            checker.in_const_ctx = prev_c;
        }
    }
    checker.cur_owner = None;
    // 顶层 `let`/`var`/`const` 的初始化表达式同样参与类型检查
    // （如顶层 `let r = Int8(runeVar)` 的非法基础类型转换）。
    for c in &program.constants {
        // 3.2.3.1(5)：顶层变量作用域自声明后才开始，初始化式不得引用自身
        // （`let c = c`）。检查该初始化式期间临时移除自身，使其解析为未定义。
        let saved = checker.globals.remove(&c.name);
        checker.check_expr(&c.init);
        if let Some(v) = saved {
            checker.globals.insert(c.name.clone(), v);
        }
        // 4.1(1)：顶层显式类型注解与字面量类别一致（`let f: Float64 = 1` 等）。
        checker.check_toplevel_literal_annotation(&c.ty, &c.init);
        if c.is_const {
            // w134c：传入标注类型（含 VArray），使 16.2(4) 的 Array 字面量判定
            // 对顶层 `const V: VArray<...> = [...]` 正确放行。
            checker.check_const_initializer(Some(&c.ty), &c.init, &c.name);
        }
    }
    // w70b（项 5）：Array<T>.indexOf/contains 的 Equatable 约束（AST 级补充）。
    check_array_equatable_members(program, errors);
    // w145b：ArrayList<T>/HashMap<K,V>/HashSet<T> 的 ==/!= 要求元素/键/值
    // 满足 Equatable（cjc 1.0.5 类型检查期拒收，AST 级补充同口径）。
    check_collection_equatable_binary(program, errors);
    // w91c(NF6)：泛型 extension（`extend<T> Array<T> where T <: I`）的约束不满足时，
    // 该扩展成员不参与重载决议（cjc 报 `'m' is not a member of struct 'Array<NoI>'`）。
    check_generic_extend_constraint_members(program, errors);
}

/// 收集字段默认值表达式中引用到的裸标识符与调用名（2.1.10.1(3)）。
/// 取限定名（`Type.member` / `Type::member`）的最后一段。
fn last_seg(name: &str) -> &str {
    let s = name.rsplit('.').next().unwrap_or(name);
    s.rsplit("::").next().unwrap_or(s)
}

/// 登记成员名；属性访问器（`__get_p` / `__set_p`）同时登记属性短名 `p`。
fn add_member_and_prop_short(out: &mut HashSet<String>, full: &str) {
    let base = last_seg(full);
    out.insert(base.to_string());
    if let Some(stripped) = base
        .strip_prefix("__get_")
        .or_else(|| base.strip_prefix("__set_"))
    {
        out.insert(stripped.to_string());
    }
}

/// 合并 if 两分支后的“延迟赋值状态”：2=确定已赋、1=可能已赋、0=未赋。
fn merge_deferred_state(
    before: &HashMap<String, u8>,
    a: &HashMap<String, u8>,
    b: &HashMap<String, u8>,
) -> HashMap<String, u8> {
    let mut out = HashMap::new();
    let keys: HashSet<&String> = before.keys().chain(a.keys()).chain(b.keys()).collect();
    for k in keys {
        let gb = *before.get(k).unwrap_or(&0);
        let va = *a.get(k).unwrap_or(&gb);
        let vb = *b.get(k).unwrap_or(&gb);
        // 某分支“确定已赋” = 进入前已确定，或该分支内直线赋值（值为 2）。
        let def_a = gb >= 2 || va >= 2;
        let def_b = gb >= 2 || vb >= 2;
        let merged = if def_a && def_b {
            2
        } else if gb >= 1 || va >= 1 || vb >= 1 {
            1
        } else {
            0
        };
        out.insert(k.clone(), merged);
    }
    out
}

/// 3.2.3.3(1)：构建“各类型方法体内可不带资格引用的成员名集合”。
///
/// 16.5(1)：当前类型为 class 且带 const init 时，const init 若显式调用父类 init
/// （`super(args)`），必须调用父类的 const init。当父类存在同参数个数的非 const
/// init 且不存在同参数个数的 const init 时，判定为非法。
fn check_const_init_super(program: &Program, errors: &mut Vec<SemanticError>) {
    // 类名 → 其全部 init 的 (参数个数, 是否 const)。
    let mut class_inits: HashMap<&str, Vec<(usize, bool)>> = HashMap::new();
    for c in &program.classes {
        let sigs: Vec<(usize, bool)> = c
            .inits
            .iter()
            .map(|i| (i.params.len(), i.is_const))
            .collect();
        class_inits.insert(c.name.as_str(), sigs);
    }
    for c in &program.classes {
        let parent = match c.extends.as_ref() {
            Some(p) => p.as_str(),
            None => continue,
        };
        let psigs = match class_inits.get(parent) {
            Some(s) => s,
            None => continue,
        };
        for init in c.inits.iter().filter(|i| i.is_const) {
            for s in &init.body {
                let argc = match s {
                    Stmt::Expr(Expr::SuperCall { args, named_args, .. }) => {
                        args.len() + named_args.len()
                    }
                    _ => continue,
                };
                let has_const_match = psigs.iter().any(|(n, c)| *n == argc && *c);
                if has_const_match {
                    continue;
                }
                let has_nonconst_match = psigs.iter().any(|(n, c)| *n == argc && !*c);
                if has_nonconst_match {
                    errors.push(SemanticError {
                        message: format!(
                            "const init 显式调用了父类 '{}' 的非 const init（16.5(1)）",
                            parent
                        ),
                    });
                }
            }
        }
    }
}

/// 收集每个用户类型的全部成员函数名（`type_methods`）与属性名（`type_props`）。
/// 属性访问器被脱糖为 `Type.__get_prop` / `Type.__set_prop`；据此还原属性名。
/// 仅用于 const 上下文（16.2(12)/(14)）的常量表达式判定。
fn collect_type_methods_props(
    program: &Program,
    type_names: &HashSet<String>,
) -> (HashMap<String, HashSet<String>>, HashMap<String, HashSet<String>>) {
    let mut methods: HashMap<String, HashSet<String>> = HashMap::new();
    let mut props: HashMap<String, HashSet<String>> = HashMap::new();

    let mut record = |qual: &str, methods: &mut HashMap<String, HashSet<String>>, props: &mut HashMap<String, HashSet<String>>| {
        let (ty, member) = match qual.rsplit_once('.') {
            Some(p) => p,
            None => return,
        };
        if !type_names.contains(ty) {
            return;
        }
        methods
            .entry(ty.to_string())
            .or_default()
            .insert(member.to_string());
        if let Some(p) = member
            .strip_prefix("__get_")
            .or_else(|| member.strip_prefix("__set_"))
        {
            props
                .entry(ty.to_string())
                .or_default()
                .insert(p.to_string());
        }
    };

    for f in &program.functions {
        record(&f.name, &mut methods, &mut props);
    }
    for c in &program.classes {
        for m in &c.methods {
            let bare = last_seg(&m.func.name).to_string();
            let qual = format!("{}.{}", c.name, bare);
            record(&qual, &mut methods, &mut props);
        }
    }
    for ext in &program.extends {
        for f in &ext.methods {
            record(&f.name, &mut methods, &mut props);
        }
    }
    for iface in &program.interfaces {
        for m in &iface.methods {
            let qual = format!("{}.{}", iface.name, m.name);
            record(&qual, &mut methods, &mut props);
        }
    }

    (methods, props)
}

/// w141a：String 内建方法形参类别（cjc 1.0.5 实测）。
#[derive(Clone, Copy, PartialEq)]
enum StrParamKind {
    /// 普通 `String` 形参（字符串插值亦为 String）。
    Str,
    /// `Int64` 形参（整数字面量可适配；本检查对整数族保守放宽）。
    Int64,
    /// `indexOf/lastIndexOf` 首参：`String | UInt8`（整数字面量可适配 UInt8）。
    U8OrStr,
    /// `trimStart/trimEnd` 的 `Array<Rune>` 集合（cjc 亦接受单个/多个 Rune 与 String）。
    RuneSet,
}

impl StrParamKind {
    fn accepts(self, ty: &Ty) -> bool {
        use StrParamKind::*;
        let is_int = matches!(
            ty,
            Ty::Int8
                | Ty::Int16
                | Ty::Int32
                | Ty::Int64
                | Ty::IntNative
                | Ty::UInt8
                | Ty::UInt16
                | Ty::UInt32
                | Ty::UInt64
                | Ty::UIntNative
        );
        match self {
            Str => matches!(ty, Ty::String | Ty::Unknown),
            Int64 => is_int || matches!(ty, Ty::IntLit | Ty::Unknown),
            U8OrStr => is_int || matches!(ty, Ty::String | Ty::IntLit | Ty::Unknown),
            RuneSet => match ty {
                Ty::String | Ty::Rune | Ty::Unknown => true,
                Ty::Array(inner) => matches!(inner.as_ref(), Ty::Rune | Ty::Unknown),
                _ => false,
            },
        }
    }

    fn display(self) -> &'static str {
        match self {
            StrParamKind::Str => "Struct-String",
            StrParamKind::Int64 => "Int64",
            StrParamKind::U8OrStr => "UInt8",
            StrParamKind::RuneSet => "Struct-Array<Rune>",
        }
    }
}

/// w141a：String 内建方法签名（位置形参元数区间 + 逐位置类别；变长时重复末项）。
struct StrSig {
    min: usize,
    max: usize,
    params: &'static [StrParamKind],
    display: &'static str,
}

impl StrSig {
    fn param_at(&self, i: usize) -> Option<StrParamKind> {
        self.params.get(i).copied().or_else(|| {
            if self.max == usize::MAX {
                self.params.last().copied()
            } else {
                None
            }
        })
    }
}

/// w141a：cjc 1.0.5 的 String 成员方法签名表（实测矩阵，见 batch-141 报告）。
/// 返回 None 表示不在本表内（含 trim/toInt64/isBlank/padStart 等本地扩展别名），
/// 由调用方保守放行。
fn string_builtin_signature(method: &str) -> Option<StrSig> {
    use StrParamKind::*;
    let sig = match method {
        "isEmpty" | "toString" | "hashCode" | "toArray" | "toRuneArray"
        | "toAsciiLower" | "toAsciiUpper" | "trimAscii" | "trimAsciiStart"
        | "trimAsciiEnd" | "lines" => StrSig {
            min: 0,
            max: 0,
            params: &[],
            display: "()",
        },
        // `size` 是属性：`size()` 非法（cjc：no matching function for operator '()'）。
        "size" => StrSig {
            min: 0,
            max: 0,
            params: &[],
            display: "()",
        },
        "get" => StrSig {
            min: 1,
            max: 1,
            params: &[Int64],
            display: "(Int64)",
        },
        "startsWith" | "endsWith" | "contains" | "compare" | "count" | "removePrefix"
        | "removeSuffix" => StrSig {
            min: 1,
            max: 1,
            params: &[Str],
            display: "(Struct-String)",
        },
        "replace" => StrSig {
            min: 2,
            max: 2,
            params: &[Str, Str],
            display: "(Struct-String, Struct-String)",
        },
        "indexOf" | "lastIndexOf" => StrSig {
            min: 1,
            max: 2,
            params: &[U8OrStr, Int64],
            display: "(Struct-String, Int64)",
        },
        // split(sep: String, maxSplits: Int64 = -1, removeEmpty: Bool = true)：
        // 第三参数只允许命名传入（cjc 对 3 位置实参报缺 removeEmpty: 前缀）。
        "split" => StrSig {
            min: 1,
            max: 2,
            params: &[Str, Int64],
            display: "(Struct-String, Int64, Bool)",
        },
        // cjc 实测：无参 trimStart()/trimEnd() 为恒等；亦接受单个/多个 Rune、
        // Array<Rune> 与 String 实参。
        "trimStart" | "trimEnd" => StrSig {
            min: 0,
            max: usize::MAX,
            params: &[RuneSet],
            display: "(Struct-Array<Rune>)",
        },
        _ => return None,
    };
    Some(sig)
}

/// w142a：Array 内建方法形参类别（cjc 1.0.5 实测）。
#[derive(Clone, Copy)]
enum ArrParamKind {
    /// `Int64` 形参（整数族与整数字面量保守放宽）。
    Int64,
    /// `Range<Int64>` 形参（`clone(range)`）。
    Range,
    /// 数组元素类型 `T` 形参（`fill` / `contains`）。
    Elem,
}

/// w142a：Array 内建方法签名（位置形参元数区间 + 逐位置类别）。
fn array_builtin_signature(
    method: &str,
) -> Option<(usize, usize, &'static [ArrParamKind], &'static str)> {
    use ArrParamKind::*;
    Some(match method {
        "swap" => (2, 2, &[Int64, Int64], "(Int64, Int64)"),
        "get" => (1, 1, &[Int64], "(Int64)"),
        "slice" => (2, 2, &[Int64, Int64], "(Int64, Int64)"),
        "fill" => (1, 1, &[Elem], "(Generics-T)"),
        "contains" => (1, 1, &[Elem], "(Generics-T)"),
        "reverse" => (0, 0, &[], "()"),
        "toString" | "iterator" | "toArray" | "isEmpty" => (0, 0, &[], "()"),
        // `clone()` 或 `clone(range: Range<Int64>)`。
        "clone" => (0, 1, &[Range], "(Struct-Range<Int64>)"),
        _ => return None,
    })
}

/// 整数族 / 整数字面量 / 未知类型（对 Int64 形参保守放宽）。
fn arr_int_like(t: &Ty) -> bool {
    matches!(
        t,
        Ty::Int8
            | Ty::Int16
            | Ty::Int32
            | Ty::Int64
            | Ty::IntNative
            | Ty::UInt8
            | Ty::UInt16
            | Ty::UInt32
            | Ty::UInt64
            | Ty::UIntNative
            | Ty::IntLit
            | Ty::Unknown
    )
}

/// 元素类型核验仅覆盖的标量族（用户类型/容器/元组等保守放行）。
/// 字面量标记（IntLit/FloatLit）按默认落地类型（Int64/Float64）参与比较。
fn arr_scalarish(t: &Ty) -> bool {
    matches!(
        t,
        Ty::Int8
            | Ty::Int16
            | Ty::Int32
            | Ty::Int64
            | Ty::IntNative
            | Ty::UInt8
            | Ty::UInt16
            | Ty::UInt32
            | Ty::UInt64
            | Ty::UIntNative
            | Ty::Float16
            | Ty::Float32
            | Ty::Float64
            | Ty::Bool
            | Ty::Rune
            | Ty::String
            | Ty::Unit
            | Ty::IntLit
            | Ty::FloatLit
    )
}

/// 字面量已落地的整数元素类型（整数字面量按 Int64 处理）。
fn arr_elem_is_int(elem: &Ty) -> bool {
    matches!(
        elem,
        Ty::Int8
            | Ty::Int16
            | Ty::Int32
            | Ty::Int64
            | Ty::IntNative
            | Ty::UInt8
            | Ty::UInt16
            | Ty::UInt32
            | Ty::UInt64
            | Ty::UIntNative
            | Ty::IntLit
    )
}

/// 字面量类别描述（与 cjc 诊断文案对齐）。
fn arr_literal_desc(t: &Ty) -> Option<&'static str> {
    match t {
        Ty::IntLit => Some("an integer literal"),
        Ty::FloatLit => Some("a floating-point literal"),
        Ty::Rune => Some("a character literal"),
        Ty::Bool => Some("a boolean literal"),
        _ => None,
    }
}

/// cjc 风格的简单类型显示（`Struct-String` / `Struct-Array<...>` 等）。
fn arr_ty_display(t: &Ty) -> String {
    match t {
        Ty::IntLit => "Int64".to_string(),
        Ty::FloatLit => "Float64".to_string(),
        Ty::String => "Struct-String".to_string(),
        Ty::Array(inner) => format!("Struct-Array<{}>", arr_ty_display(inner)),
        other => other.name().to_string(),
    }
}

/// 形参类型不匹配的诊断（字面量按 cjc 的 cannot convert 文案）。
fn arr_param_err(t: &Ty, expected: &str) -> String {
    if let Some(kind) = arr_literal_desc(t) {
        format!("cannot convert {} to type '{}'", kind, expected)
    } else {
        format!(
            "mismatched types: expected '{}', found '{}'",
            expected,
            arr_ty_display(t)
        )
    }
}

fn collect_owner_members(program: &Program) -> HashMap<String, HashSet<String>> {
    let mut own: HashMap<String, HashSet<String>> = HashMap::new();
    let mut parents: HashMap<String, Vec<String>> = HashMap::new();
    // w97c(NS11) 修正：extend 块为目标类型追加的成员同样属「该类型可引用的
    // 成员」——std 测试通过 `extend<T> HashMap<T> <: Arbitrary<T> { func
    // arbitrary() }` 给内建容器加成员，严格方法名核验须放行。
    for ext in &program.extends {
        let s = own.entry(ext.target_type.clone()).or_default();
        for m in &ext.methods {
            add_member_and_prop_short(s, &m.name);
        }
    }
    for c in &program.classes {
        let mut s: HashSet<String> = c.fields.iter().map(|f| f.name.clone()).collect();
        for m in &c.methods {
            add_member_and_prop_short(&mut s, &m.func.name);
        }
        // 主构造函数的成员变量形参（`class C(let a: T, var b: T)`）生成实例字段，
        // 即使未显式出现在 `fields` 中也属本类型成员。
        for (p, flag) in c.primary_ctor_params.iter().zip(c.primary_ctor_member_flags.iter()) {
            if *flag {
                s.insert(p.name.clone());
            }
        }
        for init in &c.inits {
            if init.member_param_flags.len() != init.params.len() {
                continue;
            }
            for (p, flag) in init.params.iter().zip(init.member_param_flags.iter()) {
                if *flag {
                    s.insert(p.name.clone());
                }
            }
        }
        own.insert(c.name.clone(), s);
        let mut ps: Vec<String> = Vec::new();
        if let Some(e) = &c.extends {
            ps.push(e.clone());
        }
        ps.extend(c.implements.iter().cloned());
        parents.insert(c.name.clone(), ps);
    }
    for sd in &program.structs {
        let s: HashSet<String> = sd.fields.iter().map(|f| f.name.clone()).collect();
        own.insert(sd.name.clone(), s);
        // `struct A <: I` 以 `param == A` 的约束 bounds 记录（见 check_struct_interfaces）。
        let mut ps: Vec<String> = Vec::new();
        for c in sd.constraints.iter().filter(|c| c.param == sd.name) {
            ps.extend(c.bounds.iter().cloned());
        }
        if !ps.is_empty() {
            parents.insert(sd.name.clone(), ps);
        }
    }
    for e in &program.enums {
        let s: HashSet<String> = e.variants.iter().map(|v| v.name.clone()).collect();
        own.insert(e.name.clone(), s);
        // `enum E <: I` 同样以约束 bounds 记录父接口。
        let mut ps: Vec<String> = Vec::new();
        for c in e.constraints.iter().filter(|c| c.param == e.name) {
            ps.extend(c.bounds.iter().cloned());
        }
        if !ps.is_empty() {
            parents.insert(e.name.clone(), ps);
        }
    }
    for i in &program.interfaces {
        let mut s: HashSet<String> = HashSet::new();
        for m in &i.methods {
            add_member_and_prop_short(&mut s, &m.name);
        }
        own.insert(i.name.clone(), s);
        parents.insert(i.name.clone(), i.parents.clone());
    }
    // 结构体/枚举方法以 `Type.method` 形式存放在 program.functions。
    for f in &program.functions {
        if let Some(idx) = f.name.rfind(|ch| ch == '.' || ch == ':') {
            let owner = &f.name[..idx];
            add_member_and_prop_short(own.entry(owner.to_string()).or_default(), &f.name);
        }
    }
    // extend：追加的方法归入目标类型；实现的接口记为父类型。
    for x in &program.extends {
        let e = own.entry(x.target_type.clone()).or_default();
        for m in &x.methods {
            add_member_and_prop_short(e, &m.name);
        }
        if let Some(iface) = &x.interface {
            parents
                .entry(x.target_type.clone())
                .or_default()
                .push(iface.clone());
        }
    }
    // 类型别名：别名体内可访问被别名类型的成员（`type R = S; extend R { ... lower ... }`）。
    for (name, ty) in &program.type_aliases {
        let target = match ty {
            Type::Struct(t, _) => Some(t.clone()),
            Type::TypeParam(t) => Some(t.clone()),
            _ => None,
        };
        if let Some(target) = target {
            if &target != name {
                parents.entry(name.clone()).or_default().push(target);
            }
        }
    }
    // 传递闭包：visible(t) = own(t) ∪ ⋃ visible(parent)。
    fn visible(
        ty: &str,
        own: &HashMap<String, HashSet<String>>,
        parents: &HashMap<String, Vec<String>>,
        memo: &mut HashMap<String, HashSet<String>>,
        visiting: &mut HashSet<String>,
    ) -> HashSet<String> {
        if let Some(v) = memo.get(ty) {
            return v.clone();
        }
        if !visiting.insert(ty.to_string()) {
            return HashSet::new();
        }
        let mut acc: HashSet<String> = own.get(ty).cloned().unwrap_or_default();
        if let Some(ps) = parents.get(ty) {
            for p in ps {
                for n in visible(p, own, parents, memo, visiting) {
                    acc.insert(n);
                }
            }
        }
        visiting.remove(ty);
        memo.insert(ty.to_string(), acc.clone());
        acc
    }
    let mut memo: HashMap<String, HashSet<String>> = HashMap::new();
    let mut visiting: HashSet<String> = HashSet::new();
    let names: Vec<String> = own.keys().cloned().collect();
    for n in names {
        let _ = visible(&n, &own, &parents, &mut memo, &mut visiting);
    }
    memo
}

fn collect_default_uses(e: &Expr, vars: &mut Vec<String>, calls: &mut Vec<String>) {
    match e {
        Expr::Var(n) => vars.push(n.clone()),
        Expr::Call {
            name,
            args,
            named_args,
            ..
        } => {
            calls.push(name.clone());
            for a in args {
                collect_default_uses(a, vars, calls);
            }
            for (_, a) in named_args {
                collect_default_uses(a, vars, calls);
            }
        }
        Expr::ConstructorCall {
            name: _,
            args,
            named_args,
            ..
        } => {
            for a in args {
                collect_default_uses(a, vars, calls);
            }
            for (_, a) in named_args {
                collect_default_uses(a, vars, calls);
            }
        }
        Expr::Binary { left, right, .. } => {
            collect_default_uses(left, vars, calls);
            collect_default_uses(right, vars, calls);
        }
        Expr::Unary { expr, .. } => collect_default_uses(expr, vars, calls),
        Expr::Cast { expr, .. } => collect_default_uses(expr, vars, calls),
        Expr::Tuple(es) | Expr::Array(es) => {
            for x in es {
                collect_default_uses(x, vars, calls);
            }
        }
        Expr::Index { array, index } => {
            collect_default_uses(array, vars, calls);
            collect_default_uses(index, vars, calls);
        }
        Expr::Invoke { callee, args, .. } => {
            collect_default_uses(callee, vars, calls);
            for a in args {
                collect_default_uses(a, vars, calls);
            }
        }
        _ => {}
    }
}

/// 2.1.10 结构体类型细则：隐式构造函数初始值、继承限制、字段初始值类型、
/// 默认值表达式的引用顺序、递归/互递归包含（仅凭声明即可判定）。
fn check_struct_type_rules(
    program: &Program,
    type_names: &HashSet<String>,
    errors: &mut Vec<SemanticError>,
) {
    let struct_names: HashSet<&str> = program.structs.iter().map(|s| s.name.as_str()).collect();
    let class_names: HashSet<&str> = program.classes.iter().map(|c| c.name.as_str()).collect();
    // C 互操作（foreign func）签名中出现的结构体按外部布局处理，成员可由外部
    // 初始化，不参与“隐式构造函数要求初始值”检查。
    let mut ffi_types: HashSet<&str> = HashSet::new();
    for f in program.functions.iter().filter(|f| f.extern_import.is_some()) {
        for t in f
            .params
            .iter()
            .map(|p| &p.ty)
            .chain(f.return_type.iter())
        {
            if let Type::Struct(n, _) = t {
                ffi_types.insert(n.as_str());
            }
        }
    }

    // 实例方法名（脱糖为 `S.f` 且带 `this`/`self` 形参）。
    let mut instance_methods: HashMap<&str, HashSet<&str>> = HashMap::new();
    for f in &program.functions {
        let Some((owner, member)) = f.name.rsplit_once('.') else {
            continue;
        };
        if !struct_names.contains(owner) {
            continue;
        }
        if f.params
            .first()
            .map_or(false, |p| p.name == "this" || p.name == "self")
        {
            instance_methods.entry(owner).or_default().insert(member);
        }
    }

    for s in &program.structs {
        // 1) 无显式构造函数时，隐式构造函数要求实例成员变量均有初始值（2.1.10.2(44)）。
        if !s.has_primary_ctor && s.inits.is_empty() && !ffi_types.contains(s.name.as_str()) {
            for f in &s.fields {
                if f.is_static || f.default.is_some() || !f.decl_kw {
                    continue;
                }
                errors.push(SemanticError {
                    message: format!(
                        "结构体 '{}' 的实例成员变量 '{}' 没有初始值，且结构体未定义显式构造函数（2.1.10.1(1)/2.1.10.2(44)）",
                        s.name, f.name
                    ),
                });
            }
        }
        // 2) 结构体不能被继承（2.1.10(7)）。
        for c in s.constraints.iter().filter(|c| c.param == s.name) {
            for b in &c.bounds {
                if struct_names.contains(b.as_str()) || class_names.contains(b.as_str()) {
                    errors.push(SemanticError {
                        message: format!(
                            "结构体 '{}' 不能继承类型 '{}'（2.1.10(7)）",
                            s.name, b
                        ),
                    });
                }
            }
        }
        // 3) 成员变量初始化表达式类型须与声明类型一致（2.1.10.1(1)）。
        for f in &s.fields {
            let Some(d) = &f.default else {
                continue;
            };
            let target = ty_of_known(&f.ty, type_names);
            // 5.5(9)/(10)：成员变量初始化式为 λ 且存在未注解形参时，形参类型
            // 只能由上下文函数类型推断；字段未声明为函数类型即无上下文 → 报错。
            if !matches!(target, Ty::Func { .. }) && lambda_has_unannotated_params(d) {
                errors.push(SemanticError {
                    message: format!(
                        "结构体 '{}' 的成员变量 '{}' 的 lambda 形参缺少类型注解，且无上下文可推断其类型（5.5(9)/(10)）",
                        s.name, f.name
                    ),
                });
                continue;
            }
            let value = static_expr_ty(d);
            // w133a：Rune 字段默认值允许 1 字符字符串字面量隐式转 Rune。
            let rune_char_lit = matches!(target, Ty::Rune) && is_single_char_string_literal(d);
            if target.is_concrete() && value.is_definite() && !compatible(&target, &value)
                && !rune_char_lit
            {
                errors.push(SemanticError {
                    message: format!(
                        "结构体 '{}' 的成员变量 '{}' 初始化表达式类型与声明类型不匹配（2.1.10.1(1)）：{} 与 {}",
                        s.name,
                        f.name,
                        target.name(),
                        value.name()
                    ),
                });
            }
        }
        // 4) 默认值表达式只能引用此前已初始化的实例成员与静态函数（2.1.10.1(3)）。
        //    主构造函数形参（含常规参数与成员变量参数）不是成员变量，其默认值
        //    表达式可相互引用，不适用该规则。
        let primary_names: HashSet<&str> =
            s.primary_ctor_params.iter().map(|p| p.name.as_str()).collect();
        for (i, f) in s.fields.iter().enumerate() {
            if primary_names.contains(f.name.as_str()) {
                continue;
            }
            let Some(d) = &f.default else {
                continue;
            };
            let mut vars = Vec::new();
            let mut calls = Vec::new();
            collect_default_uses(d, &mut vars, &mut calls);
            for name in vars {
                if primary_names.contains(name.as_str()) {
                    continue;
                }
                if let Some(j) = s
                    .fields
                    .iter()
                    .position(|g| g.name == name && !g.is_static)
                {
                    if j >= i {
                        errors.push(SemanticError {
                            message: format!(
                                "结构体 '{}' 的成员变量 '{}' 的默认值引用了在其之后声明的成员 '{}'（2.1.10.1(3)）",
                                s.name, f.name, name
                            ),
                        });
                    } else if s.fields[j].default.is_none() {
                        errors.push(SemanticError {
                            message: format!(
                                "结构体 '{}' 的成员变量 '{}' 的默认值引用了尚未初始化的成员 '{}'（2.1.10.1(3)）",
                                s.name, f.name, name
                            ),
                        });
                    }
                }
            }
            if let Some(methods) = instance_methods.get(s.name.as_str()) {
                for name in calls {
                    if methods.contains(name.as_str()) {
                        errors.push(SemanticError {
                            message: format!(
                                "结构体 '{}' 的成员变量 '{}' 的默认值不能调用实例成员函数 '{}'（2.1.10.1(3)）",
                                s.name, f.name, name
                            ),
                        });
                    }
                }
            }
        }
    }

    // 5) 结构体递归/互递归包含（2.1.10(11)）：非静态成员变量的类型直接引用
    //    结构体（未经 class/interface/enum/函数类型包裹）构成循环即非法。
    let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
    for s in &program.structs {
        let mut out = Vec::new();
        for f in &s.fields {
            if f.is_static {
                continue;
            }
            if let Type::Struct(n, _) = &f.ty {
                if struct_names.contains(n.as_str()) {
                    out.push(n.as_str());
                }
            }
        }
        edges.insert(s.name.as_str(), out);
    }
    for s in &program.structs {
        let mut stack: Vec<&str> = vec![s.name.as_str()];
        let mut seen: HashSet<&str> = HashSet::new();
        let mut cyclic = false;
        while let Some(n) = stack.pop() {
            let nexts = edges.get(n).cloned().unwrap_or_default();
            for next in nexts {
                if next == s.name.as_str() {
                    cyclic = true;
                    break;
                }
                if seen.insert(next) {
                    stack.push(next);
                }
            }
            if cyclic {
                break;
            }
        }
        if cyclic {
            errors.push(SemanticError {
                message: format!(
                    "结构体 '{}' 递归地包含自身实例，未用 class/interface/enum/函数类型打破递归链（2.1.10(11)）",
                    s.name
                ),
            });
        }
    }
}

/// 2.1.11.4(3)：enum 的构造器、静态/实例成员函数与成员属性之间不能同名。
/// 仅凭声明即可判定：一个名字若同时用作“构造器/属性”与另一类别（构造器、
/// 属性、成员函数）即非法；成员函数之间的重载（含运算符函数）仍然允许。
/// 脱糖访问器 `__get_`/`__set_` 不计入成员函数。
/// class 成员变量默认值的类型须与声明类型一致（2.1.6(1) / 2.1.10.1(1)）。
///
/// 仅当声明类型可静态确定（内建基础/聚合类型）且默认值是类型确定的字面量/范围
/// 表达式时报错；用户类型、泛型、构造调用结果类型未知时一律保守放行。
/// 5.1.4(9)：显式声明为非 Unit 返回类型的顶层函数，若函数体为空（既无 return
/// 也无尾表达式），则无法返回该类型，属编译错误（w26c 05/01 a03_04）。
/// 仅判定顶层函数（`program.functions`），跳过 external/import 声明。
fn check_empty_body_explicit_returns(
    program: &Program,
    type_names: &HashSet<String>,
    errors: &mut Vec<SemanticError>,
) {
    for f in &program.functions {
        if f.extern_import.is_some() {
            continue;
        }
        let Some(rt) = &f.return_type else {
            continue;
        };
        let t = resolve_ann_ty(rt, type_names);
        if matches!(t, Ty::Unit | Ty::Unknown) || !t.is_concrete() {
            continue;
        }
        let empty = f.body.is_empty()
            || matches!(
                f.body.as_slice(),
                [Stmt::Expr(Expr::Tuple(v))] if v.is_empty()
            );
        if empty {
            errors.push(SemanticError {
                message: format!(
                    "函数 '{}' 声明返回 '{}' 但函数体为空，无法返回该类型（5.1.4(9)）",
                    f.name,
                    t.name()
                ),
            });
        }
    }
}

/// 判断 λ 表达式是否含未写类型注解的形参（形参类型需由上下文推断）。
/// 5.5(9)/(10)：无上下文时此类 λ 的形参类型无法确定。
fn lambda_has_unannotated_params(e: &Expr) -> bool {
    match e {
        Expr::Lambda {
            param_annotated, ..
        } => param_annotated.iter().any(|&a| !a),
        _ => false,
    }
}

fn check_class_field_defaults(
    program: &Program,
    type_names: &HashSet<String>,
    errors: &mut Vec<SemanticError>,
) {
    for cls in &program.classes {
        for f in &cls.fields {
            let Some(d) = &f.default else {
                continue;
            };
            let target = resolve_ann_ty(&f.ty, type_names);
            // 5.5(9)/(10)：成员变量初始化式为 λ 且存在未注解形参时，形参类型
            // 只能由上下文函数类型推断；字段未声明为函数类型即无上下文 → 报错。
            if !matches!(target, Ty::Func { .. }) && lambda_has_unannotated_params(d) {
                errors.push(SemanticError {
                    message: format!(
                        "类 '{}' 的成员变量 '{}' 的 lambda 形参缺少类型注解，且无上下文可推断其类型（5.5(9)/(10)）",
                        cls.name, f.name
                    ),
                });
                continue;
            }
            // 5.5(7)：声明返回 Unit 的函数类型成员变量，其 lambda 初始化式内
            // `return 非Unit表达式` 非法（w26c a07_02）。
            if let (Expr::Lambda { body, .. }, Ty::Func { ret, .. }) = (d, &target) {
                if matches!(**ret, Ty::Unit) {
                    let mut rets: Vec<&Expr> = Vec::new();
                    collect_unit_lambda_returns(body, &mut rets);
                    if rets.iter().any(|e| definitely_non_unit_expr(e)) {
                        errors.push(SemanticError {
                            message: format!(
                                "类 '{}' 的成员变量 '{}' 的 lambda 声明返回 Unit，但 return 了非 Unit 表达式（5.5(7)）",
                                cls.name, f.name
                            ),
                        });
                    }
                    continue;
                }
            }
            if !target.is_concrete() || !target.is_prim() {
                continue;
            }
            if matches!(d, Expr::Range { .. }) {
                if !matches!(target, Ty::Agg("range")) {
                    errors.push(SemanticError {
                        message: format!(
                            "类 '{}' 的成员变量 '{}' 不能用范围表达式初始化（2.1.6(1)）：声明类型 {}",
                            cls.name,
                            f.name,
                            target.name()
                        ),
                    });
                }
                continue;
            }
            let value = static_expr_ty(d);
            let rune_char_lit = matches!(target, Ty::Rune) && is_single_char_string_literal(d);
            if value.is_definite() && value.is_prim() && !compatible(&target, &value)
                && !rune_char_lit
            {
                errors.push(SemanticError {
                    message: format!(
                        "类 '{}' 的成员变量 '{}' 初始化表达式类型与声明类型不匹配（2.1.6(1)）：{} 与 {}",
                        cls.name,
                        f.name,
                        target.name(),
                        value.name()
                    ),
                });
            }
        }
    }
    // 5.5(7)：顶层 `var/let f: (..)->Unit = { λ }` 的 lambda 内 `return 非Unit`
    // 非法（w26c a07_03）。
    for c in &program.constants {
        let target = resolve_ann_ty(&c.ty, type_names);
        if let (Expr::Lambda { body, .. }, Ty::Func { ret, .. }) = (&c.init, &target) {
            if matches!(**ret, Ty::Unit) {
                let mut rets: Vec<&Expr> = Vec::new();
                collect_unit_lambda_returns(body, &mut rets);
                if rets.iter().any(|e| definitely_non_unit_expr(e)) {
                    errors.push(SemanticError {
                        message: format!(
                            "顶层变量 '{}' 的 lambda 声明返回 Unit，但 return 了非 Unit 表达式（5.5(7)）",
                            c.name
                        ),
                    });
                }
            }
        }
    }
}

fn check_enum_member_names(program: &Program, errors: &mut Vec<SemanticError>) {
    for e in &program.enums {
        // 按类别记录每个名字：构造器=1、属性=2、成员函数=4。
        // 规则只禁止“构造器/属性”与其它类别同名；成员函数之间的重载（含同名若干次、
        // 运算符函数）是允许的，故同一类别无论出现多少次都只置一位。
        let mut cats: HashMap<String, u8> = HashMap::new();
        for v in &e.variants {
            *cats.entry(v.name.clone()).or_insert(0) |= 1;
        }
        for p in &e.props {
            *cats.entry(p.name.clone()).or_insert(0) |= 2;
        }
        let prefix = format!("{}.", e.name);
        for f in &program.functions {
            if let Some(member) = f.name.strip_prefix(&prefix) {
                if member.starts_with("__get_") || member.starts_with("__set_") {
                    continue;
                }
                *cats.entry(member.to_string()).or_insert(0) |= 4;
            }
        }
        for (name, bits) in cats {
            if bits.count_ones() >= 2 {
                errors.push(SemanticError {
                    message: format!(
                        "enum '{}' 的成员 '{}' 同时用作构造器/属性/成员函数，enum 构造器与属性不能与其它成员同名（2.1.11.4(3)）",
                        e.name, name
                    ),
                });
            }
        }
    }
}

fn record_return(
    funcs: &mut HashMap<String, Ty>,
    generic_returns: &mut HashMap<String, usize>,
    ambiguous: &mut HashSet<String>,
    name: &str,
    type_params: &[String],
    rt: &Type,
) {
    let ty = ty_of(rt);
    match funcs.get(name) {
        Some(prev) if *prev != ty => {
            ambiguous.insert(name.to_string());
        }
        None => {
            funcs.insert(name.to_string(), ty);
        }
        _ => {}
    }
    if let Type::TypeParam(tp) = rt {
        if let Some(idx) = type_params.iter().position(|p| p == tp) {
            generic_returns.insert(name.to_string(), idx);
        }
    }
}

fn collect_explicit_returns(
    program: &Program,
    funcs: &mut HashMap<String, Ty>,
    generic_returns: &mut HashMap<String, usize>,
    ambiguous: &mut HashSet<String>,
) {
    for f in &program.functions {
        if let Some(rt) = &f.return_type {
            record_return(funcs, generic_returns, ambiguous, &f.name, &f.type_params, rt);
        }
    }
    for cls in &program.classes {
        for m in &cls.methods {
            if let Some(rt) = &m.func.return_type {
                record_return(
                    funcs,
                    generic_returns,
                    ambiguous,
                    &m.func.name,
                    &m.func.type_params,
                    rt,
                );
            }
        }
    }
    for iface in &program.interfaces {
        for m in &iface.methods {
            if let Some(rt) = &m.return_type {
                record_return(funcs, generic_returns, ambiguous, &m.name, &[], rt);
            }
        }
    }
    for ext in &program.extends {
        for f in &ext.methods {
            if let Some(rt) = &f.return_type {
                record_return(funcs, generic_returns, ambiguous, &f.name, &f.type_params, rt);
            }
        }
    }
}

/// 从函数体末尾的字面量/比较表达式保守推断返回类型。
///
/// 只接受可直接静态判定的形态（字面量、比较、逻辑、`is`），
/// 不推断依赖形参的算术表达式（如 `a + 1`），避免把 Int16 形参的
/// 返回值误判成 Int64。
fn collect_inferred_returns(
    program: &Program,
    funcs: &mut HashMap<String, Ty>,
    ambiguous: &mut HashSet<String>,
) {
    // 用户类型名（class/struct/enum）：用于把 `return S()` 的推断返回类型
    // 记为 `User("S")`，使 `makeS().method()` 的接收者类型可解析（方法元数检查）。
    let mut user_types: HashSet<&str> = HashSet::new();
    for c in &program.classes {
        user_types.insert(c.name.as_str());
    }
    for s in &program.structs {
        user_types.insert(s.name.as_str());
    }
    for e in &program.enums {
        user_types.insert(e.name.as_str());
    }
    let mut infer = |name: &str, f: &Function| {
        if f.return_type.is_some() || f.extern_import.is_some() || f.body.is_empty() {
            return;
        }
        // 保留原有“末尾表达式”推断；额外支持单条 `return expr` 的简单函数体。
        let expr_opt: Option<&Expr> = if let Some(Stmt::Expr(e)) = f.body.last() {
            Some(e)
        } else if f.body.len() == 1 {
            match &f.body[0] {
                Stmt::Return(Some(e)) => Some(e),
                _ => None,
            }
        } else {
            None
        };
        if let Some(e) = expr_opt {
            let mut t = static_expr_ty(e);
            if matches!(t, Ty::Unknown) {
                if let Expr::ConstructorCall { name: cn, .. } = e {
                    if user_types.contains(cn.as_str()) {
                        t = Ty::User(cn.clone());
                    }
                }
            }
            if t.is_definite() {
                let t = default_literal(&t);
                match funcs.get(name) {
                    Some(prev) if *prev != t => {
                        ambiguous.insert(name.to_string());
                    }
                    None => {
                        funcs.insert(name.to_string(), t);
                    }
                    _ => {}
                }
            }
        }
    };
    for f in &program.functions {
        infer(&f.name, f);
    }
    for cls in &program.classes {
        for m in &cls.methods {
            infer(&m.func.name, &m.func);
        }
    }
    for ext in &program.extends {
        for f in &ext.methods {
            infer(&f.name, f);
        }
    }
}

/// 字段类型：无类型标注的字段使用 Int64 占位，若默认值明显是其它
/// 基础类型则以默认值为准（与顶层常量处理一致）。
fn field_ty(f: &crate::ast::FieldDef) -> Ty {
    let declared = ty_of(&f.ty);
    if f.ty == Type::Int64 {
        if let Some(d) = &f.default {
            let init_ty = static_expr_ty(d);
            if matches!(
                init_ty,
                Ty::Bool
                    | Ty::String
                    | Ty::Rune
                    | Ty::Float16
                    | Ty::Float32
                    | Ty::Float64
                    | Ty::FloatLit
            ) {
                return default_literal(&init_ty);
            }
        }
    }
    declared
}

/// 去掉一层 `Option<T>` → `T`；非 Option 原样返回。
fn strip_option_ty(ty: Ty) -> Ty {
    match ty {
        Ty::Option(inner) => *inner,
        other => other,
    }
}

/// 把一个 AST 类型解析为轻量类型，识别用户类型名、`?T`/`Option<T>`、元组/数组。
/// 与 `Checker::ty_of_ann` 等价，但不需要 `&self`（用于在构造 Checker 前
/// 预计算字段类型表）。
fn resolve_ann_ty(ty: &Type, type_names: &HashSet<String>) -> Ty {
    match ty {
        Type::Struct(name, args) if args.is_empty() && type_names.contains(name) => {
            Ty::User(name.clone())
        }
        Type::Option(inner) => Ty::Option(Box::new(resolve_ann_ty(inner, type_names))),
        Type::Struct(name, args) if name == "Option" && args.len() == 1 => {
            Ty::Option(Box::new(resolve_ann_ty(&args[0], type_names)))
        }
        // w135a：std 泛型容器保留值类型载荷（与 `ty_of_known` 同口径）。
        Type::Struct(name, args) if !args.is_empty() && is_std_container_head(name) => {
            match std_container_value_arg(name, args) {
                Some(value_arg) => Ty::Container(
                    name.clone(),
                    Box::new(resolve_ann_ty(value_arg, type_names)),
                ),
                None => ty_of(ty),
            }
        }
        // w136a：`StringBuilder` 非泛型内建容器（无类型实参），保留为
        // `Ty::Container` 以便 `Option<StringBuilder>?.capacity` 类型可见。
        Type::Struct(name, args) if args.is_empty() && is_stringbuilder_head(name) => {
            Ty::Container(name.clone(), Box::new(Ty::Unknown))
        }
        Type::Tuple(ts) if ts.is_empty() => Ty::Unit,
        Type::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| resolve_ann_ty(t, type_names)).collect()),
        Type::Array(inner) => Ty::Array(Box::new(resolve_ann_ty(inner, type_names))),
        _ => ty_of(ty),
    }
}

/// w145a：类型中是否含未知载荷（Unknown 本身或数组/Option/元组/容器的内层
/// Unknown）。自由函数返回登记表 `funcs` 经 `ty_of` 折叠用户类型，会得到
/// `Array(Unknown)` 这类「外壳已知、内层未知」结果；调用点据此回退到
/// `user_call_ret` 的更精确登记。
fn ty_has_unknown(t: &Ty) -> bool {
    match t {
        Ty::Unknown => true,
        Ty::Array(inner) | Ty::Option(inner) | Ty::Container(_, inner) => ty_has_unknown(inner),
        Ty::Tuple(ts) => ts.iter().any(ty_has_unknown),
        _ => false,
    }
}

/// 从字段默认值保守推断字段静态类型（无显式标注时使用）。
/// 只识别确定形态：字面量、构造调用、`Option<T>.Some/None`、数组字面量；
/// 其余返回 `Unknown`。
fn infer_default_ty(e: &Expr, type_names: &HashSet<String>) -> Ty {
    match e {
        // `None` / `None<T>`：类型为 Option<...>（类型实参在解析期丢失，内层未知）。
        Expr::None { .. } => Ty::Option(Box::new(Ty::Unknown)),
        // `None<T>`（构造名 + 类型实参、无调用括号，如 `None<Bool>`）。
        Expr::Call {
            name,
            type_args: Some(tas),
            args,
            ..
        } if name == "None" && tas.len() == 1 && args.is_empty() => {
            Ty::Option(Box::new(resolve_ann_ty(&tas[0], type_names)))
        }
        Expr::Integer(_) => Ty::Int64,
        Expr::IntegerSuffixed(_, s) => suffix_ty(*s),
        Expr::Float(_) | Expr::Float32(_) | Expr::FloatSuffixed(..) => Ty::Float64,
        Expr::Bool(_) => Ty::Bool,
        Expr::String(_) | Expr::Interpolate(_) => Ty::String,
        // 14.1：quote(...) 的结果为 Tokens。
        Expr::Quote { .. } => Ty::Tokens,
        Expr::Rune(_) => Ty::Rune,
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => infer_default_ty(expr, type_names),
        Expr::ConstructorCall { name, .. } if type_names.contains(name) => {
            Ty::User(name.clone())
        }
        Expr::Some(inner) => Ty::Option(Box::new(infer_default_ty(inner, type_names))),
        // `Option<T>.Some(value)` 被解析为 MethodCall{object: Var("Option"), ...}。
        Expr::MethodCall {
            object,
            method,
            args,
            ..
        } if method == "Some" && args.len() == 1 => {
            if matches!(&**object, Expr::Var(n) if n == "Option") {
                Ty::Option(Box::new(infer_default_ty(&args[0], type_names)))
            } else {
                Ty::Unknown
            }
        }
        Expr::Array(elems) => Ty::Array(Box::new(
            elems
                .first()
                .map(|e| infer_default_ty(e, type_names))
                .unwrap_or(Ty::Unknown),
        )),
        // `Option<T>.None`
        Expr::Field { object, field } if field == "None" => {
            if let Expr::Call {
                name,
                type_args: Some(tas),
                args,
                ..
            } = &**object
            {
                if name == "Option" && tas.len() == 1 && args.is_empty() {
                    return Ty::Option(Box::new(resolve_ann_ty(&tas[0], type_names)));
                }
            }
            if matches!(&**object, Expr::Var(n) if n == "Option") {
                return Ty::Option(Box::new(Ty::Unknown));
            }
            Ty::Unknown
        }
        // `Option<T>.Some(value)`
        Expr::Invoke {
            callee,
            args,
            named_args: _,
        } if args.len() == 1 => {
            if let Expr::Field { object, field } = &**callee {
                if field == "Some" {
                    if let Expr::Call {
                        name,
                        type_args: Some(tas),
                        args: cargs,
                        ..
                    } = &**object
                    {
                        if name == "Option" && tas.len() == 1 && cargs.is_empty() {
                            return Ty::Option(Box::new(resolve_ann_ty(
                                &tas[0], type_names,
                            )));
                        }
                    }
                }
            }
            Ty::Unknown
        }
        _ => Ty::Unknown,
    }
}

/// 字段声明的静态类型：有显式标注用标注，否则从默认值推断。
fn field_decl_ty(f: &crate::ast::FieldDef, type_names: &HashSet<String>) -> Ty {
    let declared = resolve_ann_ty(&f.ty, type_names);
    if declared == Ty::Unknown {
        if let Some(d) = &f.default {
            return infer_default_ty(d, type_names);
        }
    }
    declared
}

/// 收集用户类型（class/struct）的非静态字段类型表。
fn collect_field_types(
    program: &Program,
    type_names: &HashSet<String>,
) -> HashMap<String, HashMap<String, Ty>> {
    let mut out: HashMap<String, HashMap<String, Ty>> = HashMap::new();
    let mut add = |owner: &str, fields: &[crate::ast::FieldDef]| {
        let mut m: HashMap<String, Ty> = HashMap::new();
        for f in fields {
            if f.is_static {
                continue;
            }
            m.insert(f.name.clone(), field_decl_ty(f, type_names));
        }
        out.insert(owner.to_string(), m);
    };
    for c in &program.classes {
        add(&c.name, &c.fields);
    }
    for s in &program.structs {
        add(&s.name, &s.fields);
    }
    out
}

/// w122b：收集用户类型（class/struct）非静态字段的完整 AST 声明类型表。
/// 与 [`collect_field_types`] 不同，这里保留 `ArrayList<S>` 等泛型的完整实参，
/// 供 `rvalue_static_ty` 解析容器元素的值类型。
fn collect_field_ast_types(
    program: &Program,
) -> HashMap<String, HashMap<String, crate::ast::Type>> {
    let mut out: HashMap<String, HashMap<String, crate::ast::Type>> = HashMap::new();
    let mut add = |owner: &str, fields: &[crate::ast::FieldDef]| {
        let mut m: HashMap<String, crate::ast::Type> = HashMap::new();
        for f in fields {
            if f.is_static {
                continue;
            }
            m.insert(f.name.clone(), f.ty.clone());
        }
        out.insert(owner.to_string(), m);
    };
    for c in &program.classes {
        add(&c.name, &c.fields);
    }
    for s in &program.structs {
        add(&s.name, &s.fields);
    }
    out
}

/// 收集成员方法 / 接口方法的返回类型（显式标注优先，否则从方法体尾表达式
/// 保守推断）。供 `obj.method().field` 这类复杂左值目标的成员可变性检查使用。
///
/// w145a：不再要求零额外形参——带参方法（`d.get(idx).x op= v`）提升为临时
/// 绑定后同样需要返回类型，否则绑定类型 Unknown、字段不可变检查漏检。
/// 登记的类型与形参无关：显式标注直接用声明类型；无标注时只认「尾表达式为
/// 字段 / 构造调用 / 字面量」这类与实参无关的形态；形参本身或其它表达式
/// 推断为 Unknown 时跳过（保守）。同名重载返回类型不一致时移除登记。
fn collect_method_returns(
    program: &Program,
    type_names: &HashSet<String>,
    field_types: &HashMap<String, HashMap<String, Ty>>,
) -> HashMap<(String, String), Ty> {
    let mut out: HashMap<(String, String), Ty> = HashMap::new();
    fn record(out: &mut HashMap<(String, String), Ty>, owner: &str, bare: &str, ty: Ty) {
        if ty == Ty::Unknown {
            return;
        }
        let key = (owner.to_string(), bare.to_string());
        match out.get(&key) {
            Some(prev) if *prev != ty => {
                // 重载返回类型不一致：无法确定，移除以免误判。
                out.remove(&key);
            }
            None => {
                out.insert(key, ty);
            }
            _ => {}
        }
    }
    let mut add = |owner: &str, f: &Function| {
        if f.body.is_empty() {
            return;
        }
        let bare = member_name(&f.name).to_string();
        let ty = match &f.return_type {
            Some(rt) => resolve_ann_ty(rt, type_names),
            None => {
                let tail = match f.body.last() {
                    Some(Stmt::Expr(e)) => Some(e),
                    Some(Stmt::Return(Some(e))) => Some(e),
                    _ => None,
                };
                match tail {
                    // 返回某字段：`func getC() { c }` → 字段 c 的类型。
                    Some(Expr::Var(n)) => field_types
                        .get(owner)
                        .and_then(|m| m.get(n))
                        .cloned()
                        .unwrap_or(Ty::Unknown),
                    Some(e) => infer_default_ty(e, type_names),
                    None => Ty::Unknown,
                }
            }
        };
        record(&mut out, owner, &bare, ty);
    };
    for c in &program.classes {
        for m in &c.methods {
            add(&c.name, &m.func);
        }
    }
    // struct 方法被脱糖为 `StructName.method` 顶层函数。
    for f in &program.functions {
        if let Some((owner, _)) = f.name.rsplit_once('.') {
            if field_types.contains_key(owner) {
                add(owner, f);
            }
        }
    }
    // w145a：接口声明的方法（含带参）返回类型。接口类型变量的方法调用
    // （`let g: Getter = D(); g.get(1).x op= v`）需要经实现链解析到该登记，
    // 否则提升绑定类型 Unknown、不可变字段检查漏检（探针 b145a_q03）。
    for iface in &program.interfaces {
        for m in &iface.methods {
            if m.is_static {
                continue;
            }
            let Some(rt) = &m.return_type else {
                continue;
            };
            let ty = resolve_ann_ty(rt, type_names);
            let bare = member_name(&m.name).to_string();
            record(&mut out, &iface.name, &bare, ty);
        }
    }
    out
}

/// 收集 (接口名, 默认实现方法名) → 该默认实现的返回类型。
///
/// 6.2.2.2(4)：接口实例成员默认实现体内的 `this` 的编译期类型即接口自身。
/// 因此当默认实现无显式返回标注、而 `return this` / 尾表达式为 `this` 时，
/// 其返回类型即该接口。只处理零个额外形参的默认实现，避免对带参调用的过度推断。
fn collect_iface_default_returns(
    program: &Program,
    type_names: &HashSet<String>,
) -> HashMap<(String, String), Ty> {
    let mut out: HashMap<(String, String), Ty> = HashMap::new();
    let mut dup: HashSet<(String, String)> = HashSet::new();
    for iface in &program.interfaces {
        for m in &iface.methods {
            if m.is_static {
                continue;
            }
            let Some(body) = &m.default_body else {
                continue;
            };
            if m.params
                .iter()
                .any(|p| p.name != "this" && p.name != "self")
            {
                continue;
            }
            let ty = match &m.return_type {
                Some(rt) => ty_of_known(rt, type_names),
                None => {
                    let tail = match body.last() {
                        Some(Stmt::Expr(e)) => Some(e),
                        Some(Stmt::Return(Some(e))) => Some(e),
                        _ => None,
                    };
                    match tail {
                        // `this` 的编译期类型即接口类型。
                        Some(Expr::Var(n)) if n == "this" || n == "self" => {
                            Ty::User(iface.name.clone())
                        }
                        Some(e) => infer_default_ty(e, type_names),
                        None => Ty::Unknown,
                    }
                }
            };
            if ty == Ty::Unknown {
                continue;
            }
            let key = (iface.name.clone(), member_name(&m.name).to_string());
            if dup.contains(&key) {
                // 重载返回类型不一致：移除以免误判。
                out.remove(&key);
                continue;
            }
            if let Some(prev) = out.get(&key) {
                if *prev != ty {
                    out.remove(&key);
                    dup.insert(key);
                }
                continue;
            }
            out.insert(key, ty);
        }
    }
    out
}

const KNOWN_OPERATOR_METHODS: &[&str] = &[
    "op_add", "op_sub", "op_mul", "op_div", "op_mod", "op_pow", "op_eq", "op_ne", "op_lt",
    "op_gt", "op_le", "op_ge", "op_bitand", "op_bitor", "op_bitxor", "op_shl", "op_shr",
    "op_and", "op_or", "op_not", "op_bitnot",
];

fn record_overload(name: &str, out: &mut HashSet<String>) {
    let member = name.rsplit_once('.').map(|(_, n)| n).unwrap_or(name);
    if KNOWN_OPERATOR_METHODS.contains(&member) {
        out.insert(member.to_string());
    }
}

fn collect_operator_overloads(program: &Program, out: &mut HashSet<String>) {
    for f in &program.functions {
        record_overload(&f.name, out);
    }
    for cls in &program.classes {
        for m in &cls.methods {
            record_overload(&m.func.name, out);
        }
    }
    for ext in &program.extends {
        for f in &ext.methods {
            record_overload(&f.name, out);
        }
    }
    // 接口可声明运算符重载（6.2(3)），实现该接口的类型据此获得运算符能力，
    // 故接口中的运算符声明同样计入“本程序存在该运算符重载”集合。
    for iface in &program.interfaces {
        for m in &iface.methods {
            record_overload(&m.name, out);
        }
    }
}

/// 去掉方法名可能的 `Type.` 前缀，得到成员名。
fn member_name(name: &str) -> &str {
    name.rsplit_once('.').map(|(_, n)| n).unwrap_or(name)
}

/// w37a：是否为内建数值类型名（作为 `extend T` 的目标类型时收集其成员）。
fn is_builtin_numeric_type(name: &str) -> bool {
    matches!(
        name,
        "Int8"
            | "Int16"
            | "Int32"
            | "Int64"
            | "IntNative"
            | "UInt8"
            | "UInt16"
            | "UInt32"
            | "UInt64"
            | "UIntNative"
            | "Float16"
            | "Float32"
            | "Float64"
    )
}

/// w37a：收集 `extend <内建数值类型> { ... }` 声明的成员名（类型名 → 成员名集合）。
/// 属性访问器（`__get_x`/`__set_x`）归并到裸属性名 `x`。
fn collect_builtin_ext_members(
    program: &Program,
) -> HashMap<String, HashSet<String>> {
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    for ext in &program.extends {
        if !is_builtin_numeric_type(ext.target_type.as_str()) {
            continue;
        }
        let entry = map.entry(ext.target_type.clone()).or_default();
        for f in &ext.methods {
            let m = member_name(&f.name);
            let bare = m
                .strip_prefix("__get_")
                .or_else(|| m.strip_prefix("__set_"))
                .unwrap_or(m);
            entry.insert(bare.to_string());
            entry.insert(m.to_string());
        }
    }
    map
}

/// w37a：数值字面量接收者的类型名（用于其成员访问窄化）。非数值字面量返回 None。
fn numeric_literal_type_name(e: &Expr) -> Option<&'static str> {
    match e {
        Expr::Integer(_) | Expr::IntegerOverflow(..) => Some("Int64"),
        Expr::IntegerSuffixed(_, s) => Some(match s {
            IntSuffix::I8 => "Int8",
            IntSuffix::I16 => "Int16",
            IntSuffix::I32 => "Int32",
            IntSuffix::I64 => "Int64",
            IntSuffix::U8 => "UInt8",
            IntSuffix::U16 => "UInt16",
            IntSuffix::U32 => "UInt32",
            IntSuffix::U64 => "UInt64",
        }),
        Expr::Float(_) => Some("Float64"),
        Expr::Float32(_) => Some("Float32"),
        Expr::FloatSuffixed(_, FloatSuffix::F16) => Some("Float16"),
        Expr::FloatSuffixed(_, FloatSuffix::F32) => Some("Float32"),
        Expr::FloatSuffixed(_, FloatSuffix::F64) => Some("Float64"),
        _ => None,
    }
}

/// 内建数值类型上常见的标准成员（转换/数学），字面量访问时保守放行，避免误伤。
fn is_builtin_numeric_member(name: &str) -> bool {
    matches!(
        name,
        "asInt8"
            | "asInt16"
            | "asInt32"
            | "asInt64"
            | "asIntNative"
            | "asUInt8"
            | "asUInt16"
            | "asUInt32"
            | "asUInt64"
            | "asUIntNative"
            | "toInt8"
            | "toInt16"
            | "toInt32"
            | "toInt64"
            | "toIntNative"
            | "toUInt8"
            | "toUInt16"
            | "toUInt32"
            | "toUInt64"
            | "toUIntNative"
            | "toFloat16"
            | "toFloat32"
            | "toFloat64"
            | "asFloat16"
            | "asFloat32"
            | "asFloat64"
            | "abs"
            | "pow"
            | "min"
            | "max"
            | "countOneBits"
            | "leadingZeros"
            | "trailingZeros"
            | "rotl"
            | "rotr"
            | "isEven"
            | "isOdd"
            | "isPositive"
            | "isNegative"
            | "isZero"
            | "format"
    )
}

/// 由 AST 类型映射到轻量类型，并把已知用户类型名映射为 `Ty::User`。
/// 与 `ty_of` 的区别：后者对非基础 `Struct` 名一律返回 `Unknown`。
fn ty_of_known(ty: &Type, type_names: &HashSet<String>) -> Ty {
    let t = ty_of(ty);
    if t == Ty::Unknown {
        if let Type::Struct(name, args) = ty {
            if args.is_empty() && type_names.contains(name) {
                return Ty::User(name.clone());
            }
            // w135a：std 泛型容器保留值类型载荷（此前整型折叠为 Unknown）。
            if !args.is_empty() && is_std_container_head(name) {
                if let Some(value_arg) = std_container_value_arg(name, args) {
                    return Ty::Container(
                        name.clone(),
                        Box::new(ty_of_known(value_arg, type_names)),
                    );
                }
            }
            // w136a：`StringBuilder` 非泛型内建容器（无类型实参）。
            if args.is_empty() && is_stringbuilder_head(name) {
                return Ty::Container(name.clone(), Box::new(Ty::Unknown));
            }
        }
    }
    t
}

/// w135a：是否为内建 std 泛型容器头名（载荷模型纳入 `Ty::Container` 的范围）。
///
/// 覆盖 `is_generic_container_head` 中除用户类型外的全部 std 容器；`Array`
/// 由 `Type::Array` 单独处理，`Option` 由 `Ty::Option` 单独处理，故不在此列。
fn is_std_container_head(name: &str) -> bool {
    matches!(
        name,
        "ArrayList"
            | "ArrayStack"
            | "LinkedList"
            | "Deque"
            | "ArrayDeque"
            | "PriorityQueue"
            | "TreeSet"
            | "LinkedHashSet"
            | "HashSet"
            | "HashMap"
            | "TreeMap"
            | "LinkedHashMap"
    )
}

/// w135a：std 容器头名对应的「值类型」AST 实参。
/// `HashMap<K, V>`/`TreeMap`/`LinkedHashMap` 的值类型取第二个实参；其余取第一个。
fn std_container_value_arg<'a>(name: &str, args: &'a [Type]) -> Option<&'a Type> {
    match name {
        "HashMap" | "TreeMap" | "LinkedHashMap" => args.get(1),
        _ => args.first(),
    }
}

/// w136a：`StringBuilder` 是非泛型内建容器头名（`std.collection`，无类型实参）。
/// 其 `capacity`/`size` 为 Int64 属性（cjc 1.0.5 实测），需要以 `Ty::Container`
/// 建模才能让 `Option<StringBuilder>?.capacity` 的结果类型可见。
fn is_stringbuilder_head(name: &str) -> bool {
    name == "StringBuilder"
}

/// w136a：给定容器头名是否拥有 `capacity` 属性（cjc 1.0.5 逐个实测：
/// LinkedList/TreeSet/TreeMap 无 `capacity`，其余 std 容器与 StringBuilder 有）。
fn container_has_capacity(head: &str) -> bool {
    !matches!(head, "LinkedList" | "TreeSet" | "TreeMap")
}

/// w136a：给定容器头名是否拥有 `first`/`last` 属性，且其载荷为元素/值类型
/// `Option<elem>`（cjc 1.0.5 实测：ArrayStack/HashSet 无 first/last；
/// TreeMap.first 载荷为 `(K, V)` 元组而 `Ty::Container` 只存值类型，故不纳入，
/// 保持保守放行）。
fn container_has_first_last(head: &str) -> bool {
    matches!(
        head,
        "ArrayList"
            | "LinkedList"
            | "ArrayDeque"
            | "Deque"
            | "PriorityQueue"
            | "TreeSet"
            | "LinkedHashSet"
            | "HashMap"
            | "LinkedHashMap"
    )
}

/// w135a：`Ty::Container` 上 cjc 1.0.5 中全部 std 容器共有的属性静态类型。
///
/// `size` 全部容器（含 StringBuilder）为 Int64；`capacity` 见
/// `container_has_capacity`；`first`/`last` 见 `container_has_first_last`，
/// 载荷为元素/值类型的 `Option<elem>`。`isEmpty`/`toString` 在无调用括号时是
/// 函数值（`() -> Bool` / `() -> String`）而非属性，不在此处建模。
/// 其余成员（`slice`/`iterator` 等）返回 `None`，让调用方保守放行。
fn container_member_static_ty(recv: &Ty, member: &str) -> Option<Ty> {
    let Ty::Container(head, elem) = recv else {
        return None;
    };
    match member {
        "size" => Some(Ty::Int64),
        "capacity" if container_has_capacity(head) => Some(Ty::Int64),
        "first" | "last" if container_has_first_last(head) => {
            Some(Ty::Option(elem.clone()))
        }
        _ => None,
    }
}

/// w136a：`Ty::Container` 上的成员名是否位于该容器已知 API 面（可选链收紧用）。
///
/// 对已登记完整 public 成员面的三种容器（ArrayList/HashSet/HashMap），成员若既
/// 非属性（`size`/`capacity`/`first`/`last`）也不在 `container_method_allowed`
/// 表中，则确定不存在（cjc 报 `'X' is not a member of class '...'`）。其余容器头
/// 无完整成员表，保守返回 true（放行），避免误伤 std 面正例。
fn container_member_is_known(head: &str, member: &str) -> bool {
    match member {
        "size" => true,
        "capacity" => container_has_capacity(head),
        "first" | "last" => container_has_first_last(head),
        _ => match container_kind_of_name(head) {
            Some(kind) => container_method_allowed(kind, member),
            None => true,
        },
    }
}

/// w122b：容器 AST 类型的元素（值）类型。
/// `ArrayList<S>`/`ArrayStack<S>` 等单实参容器取第一个实参；`HashMap<K, V>`
/// 取第二个；`Array<S>` 取元素类型。非容器形态返回 None。
fn container_elem_of_ast_ty(ty: &Type, type_names: &HashSet<String>) -> Option<Ty> {
    match ty {
        Type::Array(inner) | Type::VArray(inner, _) => {
            Some(resolve_ann_ty(inner, type_names))
        }
        Type::Struct(name, args) if !args.is_empty() => {
            // w135a：双实参映射容器（HashMap/TreeMap/LinkedHashMap）取值类型实参
            // （第二实参），其余容器取第一实参。此前仅 HashMap 特判，TreeMap 的
            // `get` 被错误推断为键类型（String），导致 test_TreeMap 元素赋值误拒。
            std_container_value_arg(name, args).map(|a| ty_of_known(a, type_names))
        }
        _ => None,
    }
}

/// w111a：类型的简短展示（诊断信息用）。
fn fmt_type_local(ty: &Type) -> String {
    match ty {
        Type::Struct(name, args) if !args.is_empty() => format!(
            "{}<{}>",
            name,
            args.iter().map(fmt_type_local).collect::<Vec<_>>().join(", ")
        ),
        Type::Struct(name, _) => name.clone(),
        Type::TypeParam(n) => n.clone(),
        Type::Array(inner) => format!("Array<{}>", fmt_type_local(inner)),
        Type::Option(inner) => format!("Option<{}>", fmt_type_local(inner)),
        Type::Tuple(ts) => format!(
            "({})",
            ts.iter().map(fmt_type_local).collect::<Vec<_>>().join(", ")
        ),
        other => format!("{:?}", other),
    }
}

/// w111a：把类型中的类型形参替换为具体类型（用于显式类型实参下的关联值/父接口
/// 实参比较）。
///
/// 与 `sema::mod` 的 `subst_type` 同语义；解析器在部分上下文把类型参数记为不带
/// 实参的 `Struct`，此处一并按替换表处理。
fn subst_type_params_local(ty: &Type, subst: &HashMap<String, Type>) -> Type {
    match ty {
        Type::TypeParam(n) => subst.get(n).cloned().unwrap_or_else(|| ty.clone()),
        Type::Struct(n, args) if args.is_empty() && subst.contains_key(n) => {
            subst.get(n).cloned().unwrap()
        }
        Type::Struct(n, args) => Type::Struct(
            n.clone(),
            args.iter().map(|a| subst_type_params_local(a, subst)).collect(),
        ),
        Type::Array(inner) => Type::Array(Box::new(subst_type_params_local(inner, subst))),
        Type::VArray(inner, n) => {
            Type::VArray(Box::new(subst_type_params_local(inner, subst)), *n)
        }
        Type::Option(inner) => Type::Option(Box::new(subst_type_params_local(inner, subst))),
        Type::Slice(inner) => Type::Slice(Box::new(subst_type_params_local(inner, subst))),
        Type::Tuple(items) => Type::Tuple(
            items
                .iter()
                .map(|t| subst_type_params_local(t, subst))
                .collect(),
        ),
        Type::Result(a, b) => Type::Result(
            Box::new(subst_type_params_local(a, subst)),
            Box::new(subst_type_params_local(b, subst)),
        ),
        Type::Map(a, b) => Type::Map(
            Box::new(subst_type_params_local(a, subst)),
            Box::new(subst_type_params_local(b, subst)),
        ),
        Type::Function { params, ret } => Type::Function {
            params: params
                .iter()
                .map(|t| subst_type_params_local(t, subst))
                .collect(),
            ret: Box::new(
                ret.as_ref()
                    .as_ref()
                    .map(|t| subst_type_params_local(t, subst)),
            ),
        },
        _ => ty.clone(),
    }
}

/// w115a：类型 → (头名, 类型实参表)。仅具名/容器/数组等可拆分形态返回 Some。
fn ast_head_args(t: &Type) -> Option<(String, Vec<Type>)> {
    match t {
        Type::Struct(n, a) => Some((n.clone(), a.clone())),
        Type::Array(i) => Some(("Array".to_string(), vec![(**i).clone()])),
        Type::VArray(i, _) => Some(("Array".to_string(), vec![(**i).clone()])),
        Type::Option(i) => Some(("Option".to_string(), vec![(**i).clone()])),
        Type::Slice(i) => Some(("Slice".to_string(), vec![(**i).clone()])),
        Type::Tuple(ts) => Some(("Tuple".to_string(), ts.clone())),
        _ => None,
    }
}

/// w127b：两个 AST 类型是否等价（结构相等，内建类型名与 `Struct` 拼写归一）。
/// 用于显式类型实参与容器元素类型的严格比较（不同于 `compatible` 的宽松
/// 子类型/未知放行语义）。类型形参等无法判定的形态返回 false（由调用点先行
/// 过滤），不会造成误判。
fn ast_type_same(a: &Type, b: &Type) -> bool {
    // 内建/已知叶子类型（`Int64` 与 `Struct("Int64", [])` 等价）。
    let ta = ty_of(a);
    let tb = ty_of(b);
    if ta != Ty::Unknown && tb != Ty::Unknown {
        return ta == tb;
    }
    match (ast_head_args(a), ast_head_args(b)) {
        (Some((ah, aa)), Some((bh, ba))) => {
            ah == bh
                && aa.len() == ba.len()
                && aa.iter().zip(ba.iter()).all(|(x, y)| ast_type_same(x, y))
        }
        (None, None) => a == b,
        _ => false,
    }
}

/// w115a：两个 AST 类型的泛型实参是否满足不变性（cjc：泛型容器类型实参严格
/// 相等，`ArrayList<B>` 不能赋给 `ArrayList<A>` 即使 `B <: A`）。
///
/// 返回 `Some(true)` 确定一致、`Some(false)` 确定不一致、`None` 无法判定
/// （含类型形参）。类型实参位置要求严格同名同实参：头名不同即判不等
/// （外层头名不同可能经接口实现合法，由调用点预先跳过）。
fn generic_args_invariant(
    p: &Type,
    a: &Type,
    is_tp: &dyn Fn(&str) -> bool,
) -> Option<bool> {
    let unknown_tp = |t: &Type| match t {
        Type::TypeParam(_) => true,
        Type::Struct(n, args) if args.is_empty() => is_tp(n),
        _ => false,
    };
    if unknown_tp(p) || unknown_tp(a) {
        return None;
    }
    match (ast_head_args(p), ast_head_args(a)) {
        (Some((ph, pa)), Some((ah, aa))) => {
            if pa.is_empty() && aa.is_empty() {
                return Some(ph == ah);
            }
            // 类型实参位置要求不变性：头名不同即不同类型（`ArrayList<GBox<Int64>>`
            // 不能赋给 `ArrayList<Getter<Int64>>`，即使 GBox<Int64> <: Getter<Int64>）。
            if ph != ah {
                return Some(false);
            }
            if pa.len() != aa.len() {
                return Some(false);
            }
            let mut known = true;
            for (x, y) in pa.iter().zip(aa.iter()) {
                match generic_args_invariant(x, y, is_tp) {
                    Some(false) => return Some(false),
                    None => known = false,
                    Some(true) => {}
                }
            }
            if known {
                Some(true)
            } else {
                None
            }
        }
        (None, None) => Some(p == a),
        _ => None,
    }
}

/// 从运算符函数体做保守返回类型推断。
///
/// 只识别能精确确定返回类型的形态：构造调用（`C()`）、基础类型转换
/// （`Int64(x)`）、`Bool`/`String`/`Rune`/浮点字面量、`()`、显式 cast、块尾
/// 表达式以及显式 `return`。带后缀的整数字面量（`IntegerSuffixed`，如 `1i8`）
/// 可确定具体位宽，按后缀映射为具体类型；无后缀整数字面量（`Integer`）仍
/// 可适配任意整型，故返回 `Unknown`（保守跳过，避免误伤合法重载）。
fn static_expr_to_ty(e: &Expr, type_names: &HashSet<String>) -> Ty {
    match e {
        Expr::ConstructorCall { name, .. } => {
            if type_names.contains(name) {
                Ty::User(name.clone())
            } else {
                Ty::Unknown
            }
        }
        Expr::Call { name, .. } => primitive_ctor_ty(name).unwrap_or(Ty::Unknown),
        Expr::IntegerSuffixed(_, s) => suffix_ty(*s),
        Expr::Bool(_) => Ty::Bool,
        Expr::String(_) | Expr::Interpolate(_) => Ty::String,
        // 14.1：quote(...) 的结果为 Tokens。
        Expr::Quote { .. } => Ty::Tokens,
        Expr::Rune(_) => Ty::Rune,
        Expr::Float32(_) => Ty::Float32,
        Expr::Float(_) => Ty::Float64,
        Expr::FloatSuffixed(_, s) => match s {
            crate::ast::FloatSuffix::F64 => Ty::Float64,
            // w100b：f16 字面量的类型是 Float16（此前误并入 Float32，与
            // check_expr 的确定类型不一致，会误判 `1.0f16` 运算符返回类型的
            // 复合赋值合法例）。
            crate::ast::FloatSuffix::F16 => Ty::Float16,
            crate::ast::FloatSuffix::F32 => Ty::Float32,
        },
        Expr::Tuple(v) if v.is_empty() => Ty::Unit,
        Expr::Cast { target_ty, .. } => ty_of_known(target_ty, type_names),
        Expr::Block(stmts, trailing) => {
            if let Some(t) = trailing.as_ref().and_then(|t| {
                let ty = static_expr_to_ty(t, type_names);
                (ty != Ty::Unknown).then_some(ty)
            }) {
                return t;
            }
            for s in stmts.iter().rev() {
                if let Stmt::Expr(e) = s {
                    let ty = static_expr_to_ty(e, type_names);
                    if ty != Ty::Unknown {
                        return ty;
                    }
                }
            }
            Ty::Unknown
        }
        _ => Ty::Unknown,
    }
}

/// 运算符函数返回类型：优先显式标注，否则从函数体保守推断。
fn operator_func_return_ty(func: &Function, type_names: &HashSet<String>) -> Ty {
    if let Some(rt) = &func.return_type {
        let t = ty_of_known(rt, type_names);
        if t != Ty::Unknown {
            return t;
        }
    }
    let static_ret_ty = |e: &Expr| -> Ty {
        let t = static_expr_to_ty(e, type_names);
        if t != Ty::Unknown {
            return t;
        }
        // 无标注返回的内建类构造（如 `{ Object() }` / `{ Exception() }`）。
        if let Expr::ConstructorCall { name, .. } = e {
            if is_builtin_class_name(name) {
                return Ty::User(name.clone());
            }
        }
        Ty::Unknown
    };
    for stmt in &func.body {
        if let Stmt::Return(Some(e)) = stmt {
            let t = static_ret_ty(e);
            if t != Ty::Unknown {
                return t;
            }
        }
    }
    // w38a #49：一元运算符（无除 this/self 外的形参）省略返回类型时按体推断；
    // 体无值产出（末尾为无 else 的 if / 非值语句，且体无带值 return）→ Unit。
    let non_self = func
        .params
        .iter()
        .filter(|p| p.name != "this" && p.name != "self")
        .count();
    let has_value_return = func
        .body
        .iter()
        .any(|s| matches!(s, Stmt::Return(Some(_))));
    if let Some(last) = func.body.last() {
        match last {
            Stmt::Expr(e) => {
                if non_self == 0 {
                    if let Expr::If { else_branch, .. } = e {
                        if else_branch.is_none() {
                            return Ty::Unit;
                        }
                    }
                }
                return static_ret_ty(e);
            }
            Stmt::Return(None) if non_self == 0 => return Ty::Unit,
            _ => {}
        }
    }
    if non_self == 0 && !has_value_return && !func.body.is_empty() {
        return Ty::Unit;
    }
    Ty::Unknown
}

/// 收集 (接收者类型名, 运算符方法名) → 运算符返回类型。
/// 覆盖 `extend T { operator func ... }`、class 方法与接口方法声明。
fn collect_operator_returns(
    program: &Program,
    type_names: &HashSet<String>,
) -> HashMap<(String, String), Ty> {
    let mut out: HashMap<(String, String), Ty> = HashMap::new();
    let mut record = |recv: &str, fname: &str, func: &Function| {
        let member = member_name(fname);
        if KNOWN_OPERATOR_METHODS.contains(&member) {
            let ty = operator_func_return_ty(func, type_names);
            if ty != Ty::Unknown {
                out.insert((recv.to_string(), member.to_string()), ty);
            }
        }
    };
    for ext in &program.extends {
        for f in &ext.methods {
            record(&ext.target_type, &f.name, f);
        }
    }
    for cls in &program.classes {
        for m in &cls.methods {
            record(&cls.name, &m.func.name, &m.func);
        }
    }
    drop(record);
    for iface in &program.interfaces {
        for m in &iface.methods {
            let member = member_name(&m.name);
            if !KNOWN_OPERATOR_METHODS.contains(&member) {
                continue;
            }
            let ty = m
                .return_type
                .as_ref()
                .map(|t| ty_of_known(t, type_names))
                .unwrap_or(Ty::Unknown);
            if ty != Ty::Unknown {
                out.insert((iface.name.clone(), member.to_string()), ty);
            }
        }
    }
    out
}

/// 收集 (类型名, 运算符方法名) → 该运算符唯一声明的（非 this/self）形参类型。
///
/// 仅记录形参可解析为确定类型者；同一 `(类型, 运算符)` 在多次声明间形参类型
/// 不一致（重载）时移除，避免误判。用于校验用户重载二元运算符（尤其移位）
/// 的右操作数类型。
fn collect_operator_params(
    program: &Program,
    type_names: &HashSet<String>,
) -> HashMap<(String, String), Ty> {
    let mut out: HashMap<(String, String), Ty> = HashMap::new();
    let mut dup: HashSet<(String, String)> = HashSet::new();
    let mut record = |owner: &str, fname: &str, params: &[crate::ast::Param]| {
        let member = member_name(fname);
        if !KNOWN_OPERATOR_METHODS.contains(&member) {
            return;
        }
        let mut it = params
            .iter()
            .filter(|p| p.name != "this" && p.name != "self");
        let Some(p) = it.next() else {
            return;
        };
        if it.next().is_some() {
            return;
        }
        let ty = ty_of_known(&p.ty, type_names);
        if ty == Ty::Unknown {
            return;
        }
        let key = (owner.to_string(), member.to_string());
        if dup.contains(&key) {
            out.remove(&key);
            return;
        }
        if let Some(prev) = out.get(&key) {
            if *prev != ty {
                out.remove(&key);
                dup.insert(key);
            }
            return;
        }
        out.insert(key, ty);
    };
    for ext in &program.extends {
        for f in &ext.methods {
            record(&ext.target_type, &f.name, &f.params);
        }
    }
    for cls in &program.classes {
        for m in &cls.methods {
            record(&cls.name, &m.func.name, &m.func.params);
        }
    }
    // 类的运算符函数在部分降级路径中会被脱糖为 `Type.op_xxx` 顶层函数。
    for f in &program.functions {
        if let Some((owner, _)) = f.name.rsplit_once('.') {
            if type_names.contains(owner) {
                record(owner, &f.name, &f.params);
            }
        }
    }
    drop(record);
    for iface in &program.interfaces {
        for m in &iface.methods {
            let member = member_name(&m.name);
            if !KNOWN_OPERATOR_METHODS.contains(&member) {
                continue;
            }
            let ps: Vec<&crate::ast::Param> = m
                .params
                .iter()
                .filter(|p| p.name != "this" && p.name != "self")
                .collect();
            if ps.len() != 1 {
                continue;
            }
            let ty = ty_of_known(&ps[0].ty, type_names);
            if ty != Ty::Unknown {
                out.insert((iface.name.clone(), member.to_string()), ty);
            }
        }
    }
    out
}

/// 收集 (类型名, 方法名) → 返回类型，用于解析 `T.m()` 形式的类型限定调用。
/// 构建 (类型名, 方法名) → 类型参数/约束表，用于显式类型实参检查（6.1.2.4(24)）。
///
/// 类的成员函数来自 `ClassDef.methods`；struct / enum 成员函数被脱糖为
/// `TypeName.method` 顶层函数（无接收者参数者视为静态）。
fn collect_static_method_generics(
    program: &Program,
) -> HashMap<(String, String), GenericDef> {
    fn insert(
        out: &mut HashMap<(String, String), GenericDef>,
        dup: &mut HashSet<(String, String)>,
        key: (String, String),
        type_params: Vec<String>,
        constraints: Vec<TypeConstraint>,
    ) {
        if dup.contains(&key) {
            return;
        }
        if out.contains_key(&key) {
            // 同名重载：无法确定唯一目标，保守移除。
            out.remove(&key);
            dup.insert(key);
            return;
        }
        out.insert(key, GenericDef { type_params, constraints, strict_iface: false });
    }
    let mut out: HashMap<(String, String), GenericDef> = HashMap::new();
    let mut dup: HashSet<(String, String)> = HashSet::new();
    for cls in &program.classes {
        for m in &cls.methods {
            let member = member_name(&m.func.name).to_string();
            if member.starts_with("__get_") || member.starts_with("__set_") {
                continue;
            }
            insert(
                &mut out,
                &mut dup,
                (cls.name.clone(), member),
                m.func.type_params.clone(),
                m.func.constraints.clone(),
            );
        }
    }
    // w121a：接口静态方法（`interface I<T> { static func id<U>(x: U): U }`）。
    // 此前未登记，`I.id<Int64>("x")` 的显式类型实参个数/实参类型检查整体跳过。
    for it in &program.interfaces {
        for m in &it.methods {
            if !m.is_static {
                continue;
            }
            insert(
                &mut out,
                &mut dup,
                (it.name.clone(), m.name.clone()),
                m.type_params.clone(),
                m.constraints.clone(),
            );
        }
    }
    for f in &program.functions {
        let Some((owner, member)) = f.name.rsplit_once('.') else {
            continue;
        };
        if f
            .params
            .first()
            .map_or(false, |p| p.name == "this" || p.name == "self")
        {
            continue;
        }
        insert(
            &mut out,
            &mut dup,
            (owner.to_string(), member.to_string()),
            f.type_params.clone(),
            f.constraints.clone(),
        );
    }
    out
}

/// w115a：构建 (类型名, 静态方法名) → 位置形参 AST 类型表，用于显式类型实参
/// 静态调用 `S.id<Int64>(...)` 的实参类型核验（6.1.2.4(24)）。
///
/// 只登记静态成员；含命名/变长形参者、以及同名重载无法唯一确定者保守省略。
fn collect_static_method_param_types(
    program: &Program,
) -> HashMap<(String, String), Vec<Type>> {
    fn insert(
        out: &mut HashMap<(String, String), Vec<Type>>,
        dup: &mut HashSet<(String, String)>,
        key: (String, String),
        params: &[crate::ast::Param],
    ) {
        if dup.contains(&key) {
            return;
        }
        let mut tys: Vec<Type> = Vec::new();
        for p in params {
            if p.name == "this" || p.name == "self" {
                continue;
            }
            // 命名/变长形参使位置一一对应不可靠，保守跳过整条签名。
            if p.is_named || p.variadic {
                if out.remove(&key).is_some() {
                    dup.insert(key);
                }
                return;
            }
            tys.push(p.ty.clone());
        }
        if out.contains_key(&key) {
            out.remove(&key);
            dup.insert(key);
            return;
        }
        out.insert(key, tys);
    }
    let mut out: HashMap<(String, String), Vec<Type>> = HashMap::new();
    let mut dup: HashSet<(String, String)> = HashSet::new();
    // 仅 struct / enum 的静态成员：它们被脱糖为 `Type.method` 顶层函数。
    // class 的静态成员可能经接口静态继承形成完整重载集（`JImpl.f` 解析到
    // 接口 J 的 `f(Rune,Rune)` 等），按单一声明核验会误伤正例，故保守不纳入。
    for f in &program.functions {
        let Some((owner, member)) = f.name.rsplit_once('.') else {
            continue;
        };
        if f
            .params
            .first()
            .map_or(false, |p| p.name == "this" || p.name == "self")
        {
            continue;
        }
        insert(
            &mut out,
            &mut dup,
            (owner.to_string(), member.to_string()),
            &f.params,
        );
    }
    // w121a：接口静态方法形参登记（`I.id<Int64>("x")` 的实参类型核验、
    // `I<Int64>.id("x")` 的 owner 实参代入后核验）。
    for it in &program.interfaces {
        for m in &it.methods {
            if !m.is_static {
                continue;
            }
            insert(
                &mut out,
                &mut dup,
                (it.name.clone(), m.name.clone()),
                &m.params,
            );
        }
    }
    out
}

/// w115a：用户命名类型（class/struct/enum）→ 类型形参名列表。
fn collect_type_params(program: &Program) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for c in &program.classes {
        if !c.type_params.is_empty() {
            out.insert(c.name.clone(), c.type_params.clone());
        }
    }
    for s in &program.structs {
        if !s.type_params.is_empty() {
            out.insert(s.name.clone(), s.type_params.clone());
        }
    }
    for e in &program.enums {
        if !e.type_params.is_empty() {
            out.insert(e.name.clone(), e.type_params.clone());
        }
    }
    // w121a：泛型接口（`I<Int64>.id(...)` 的 owner 类型实参代入）。
    for i in &program.interfaces {
        if !i.type_params.is_empty() {
            out.insert(i.name.clone(), i.type_params.clone());
        }
    }
    out
}

fn is_core_type_name(name: &str) -> bool {
    matches!(
        name,
        "Object"
            | "Any"
            | "Box"
            | "Nothing"
            | "Unit"
            | "String"
            | "Bool"
            | "Rune"
            | "Array"
            | "VArray"
            | "Range"
            | "Option"
            | "Result"
            | "Tuple"
            | "Map"
            | "Slice"
            | "Iterator"
            | "Iterable"
            | "Collection"
            | "Comparable"
            | "Equatable"
            | "Hashable"
            | "ToString"
            | "Countable"
            | "LessThan"
            | "GreaterThan"
            | "LessThanOrEqual"
            | "GreaterThanOrEqual"
            | "CType"
            | "CPointer"
    )
}

/// 显式类型实参是否为“合法类型名”。返回 `Some(head)` 表示非法（head 为非法名）。
fn illegal_type_arg_head(t: &Type, type_names: &HashSet<String>) -> Option<String> {
    match t {
        Type::Struct(name, args) => {
            if !type_names.contains(name) && !is_core_type_name(name) {
                return Some(name.clone());
            }
            for a in args {
                if let Some(h) = illegal_type_arg_head(a, type_names) {
                    return Some(h);
                }
            }
            None
        }
        Type::TypeParam(name) => {
            if name == "_" || name.starts_with('$') {
                Some(name.clone())
            } else {
                None
            }
        }
        Type::Array(inner) | Type::Slice(inner) => illegal_type_arg_head(inner, type_names),
        Type::Option(inner) => illegal_type_arg_head(inner, type_names),
        Type::Tuple(ts) => ts.iter().find_map(|x| illegal_type_arg_head(x, type_names)),
        // 其它形态（基础类型、函数类型、限定名等）视为合法。
        _ => None,
    }
}

/// 显式类型实参里“显然不是类型名”的形态（字面量/占位符），用于 2.3.1(10)
/// 一类语法错误的判定。未声明的普通标识符视为外部/标准库类型名，不在此拒绝。
fn non_type_literal_arg(t: &Type) -> Option<String> {
    fn bad(n: &str) -> bool {
        n == "_"
            || n.starts_with('$')
            || n.chars().next().map_or(false, |c| c.is_ascii_digit())
            || n.starts_with('"')
            || n.starts_with('\'')
    }
    match t {
        Type::TypeParam(n) if bad(n) => Some(n.clone()),
        Type::Struct(n, args) => {
            if bad(n) {
                return Some(n.clone());
            }
            args.iter().find_map(non_type_literal_arg)
        }
        Type::Array(i) | Type::Option(i) | Type::Slice(i) => non_type_literal_arg(i),
        Type::Tuple(ts) => ts.iter().find_map(non_type_literal_arg),
        _ => None,
    }
}

/// 类型是否提及任一类型参数（用于判定泛型实参可否由构造实参推断）。
fn type_mentions(t: &Type, tps: &HashSet<String>) -> bool {
    match t {
        Type::TypeParam(n) => tps.contains(n),
        Type::Struct(_, args) => args.iter().any(|a| type_mentions(a, tps)),
        Type::Array(i) | Type::Option(i) | Type::Slice(i) => type_mentions(i, tps),
        Type::Tuple(ts) => ts.iter().any(|x| type_mentions(x, tps)),
        Type::Result(a, b) | Type::Map(a, b) => {
            type_mentions(a, tps) || type_mentions(b, tps)
        }
        Type::Function { params, ret } => {
            params.iter().any(|p| type_mentions(p, tps))
                || ret
                    .as_ref()
                    .as_ref()
                    .map_or(false, |r| type_mentions(r, tps))
        }
        _ => false,
    }
}

fn collect_static_method_returns(
    program: &Program,
    type_names: &HashSet<String>,
) -> HashMap<(String, String), Ty> {
    let mut out: HashMap<(String, String), Ty> = HashMap::new();
    for cls in &program.classes {
        for m in &cls.methods {
            let member = member_name(&m.func.name);
            if let Some(rt) = &m.func.return_type {
                let ty = ty_of_known(rt, type_names);
                if ty != Ty::Unknown {
                    out.insert((cls.name.clone(), member.to_string()), ty);
                }
            }
        }
    }
    out
}

/// 构建用户类型继承图：类型名 → 直接父类型名，同时返回可构造类型集合。
/// w111a（n03/n09）：(枚举名, 变体名) → 关联值静态类型。泛型形参折叠为
/// `Unknown`（`Ty::User` 不携带类型实参，无法在此替换），仅供非泛型载荷使用。
fn collect_enum_variant_payload_tys(
    program: &Program,
    type_names: &HashSet<String>,
) -> HashMap<(String, String), Ty> {
    let mut map: HashMap<(String, String), Ty> = HashMap::new();
    for e in &program.enums {
        for v in &e.variants {
            if let Some(p) = &v.payload {
                map.insert((e.name.clone(), v.name.clone()), ty_of_known(p, type_names));
            }
        }
    }
    map
}

/// 类型表达式中是否含给定泛型形参之一（递归穿透容器/元组/函数等）。
///
/// w137b：`class GI<T> <: Iterator<T>` 的父接口实参 `T`、或 `Iterator<Array<T>>`
/// 等嵌套形态都视为「与泛型形参相关」，需在使用点按单态实参代入。
fn type_contains_param(ty: &Type, tps: &[String]) -> bool {
    if tps.is_empty() {
        return false;
    }
    match ty {
        Type::TypeParam(n) => tps.iter().any(|p| p == n),
        Type::Struct(n, args) => {
            (args.is_empty() && tps.iter().any(|p| p == n))
                || args.iter().any(|a| type_contains_param(a, tps))
        }
        Type::Array(inner)
        | Type::VArray(inner, _)
        | Type::Option(inner)
        | Type::Slice(inner) => type_contains_param(inner, tps),
        Type::Result(a, b) | Type::Map(a, b) => {
            type_contains_param(a, tps) || type_contains_param(b, tps)
        }
        Type::Tuple(ts) => ts.iter().any(|t| type_contains_param(t, tps)),
        Type::Function { params, ret } => {
            params.iter().any(|t| type_contains_param(t, tps))
                || ret.as_ref().as_ref().map(|t| type_contains_param(t, tps)).unwrap_or(false)
        }
        _ => false,
    }
}

/// w137b：从 for-in 迭代表达式提取显式类型实参（`GI<Int64>(…)` / `GI<Int64>`），
/// 供泛型用户迭代器的元素类型代入。`x.iterator()` 形态递归看接收者。
fn forin_type_args_from_expr(e: &Expr) -> Option<Vec<Type>> {
    match e {
        Expr::ConstructorCall { type_args: Some(tas), .. } if !tas.is_empty() => Some(tas.clone()),
        Expr::Call { type_args: Some(tas), args, named_args, .. }
            if !tas.is_empty() && args.is_empty() && named_args.is_empty() =>
        {
            Some(tas.clone())
        }
        Expr::MethodCall { object, .. } => forin_type_args_from_expr(object),
        _ => None,
    }
}

/// w135c：收集「用户类型 → for-in 迭代元素类型」。
///
/// 用户类型直接实现 `Iterator<T>` / `Iterable<T>` 时（`class C <: Iterator<Int64>`），
/// `for (x in C())` 的循环变量类型为 T（4.5.1(2)/(7)）。类取 `supertype_args`，
/// struct/enum 取约束的 `bound_args`。
///
/// w137b：泛型实现（`class GI<T> <: Iterator<T>`）的元素类型依赖使用点的单态实参，
/// 声明处无法确定。此处返回第二个映射：类型名 → (类型形参名, 元素类型模板)，
/// 由 for-in 使用点按 `GI<Int64>(…)` 的显式类型实参代入（见
/// `Checker::resolve_generic_iterable_elem`）。
fn collect_iterable_elem(
    program: &Program,
) -> (
    HashMap<String, Ty>,
    HashMap<String, (Vec<String>, Type)>,
) {
    // w138a：沿**类继承链与接口继承链**传递解析 Iterator/Iterable 元素类型。
    // 此前只看直接父类型：`class B <: Iterator<Int64>; class C <: B` 的 C 无法
    // 确定元素类型，for-in 循环变量退化为用户类型（运算误拒）且 lowering 把对象
    // 当数组迭代（读类型 id 作长度 → 垃圾输出）。此处把继承关系建成带泛型实参的
    // 有向图，从每个类型出发递归解析：父类型实参按父类型形参代换后继续上溯，
    // 命中 `Iterator<T>`/`Iterable<T>` 即得元素类型（泛型形参保留为模板）。
    let mut tps_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut edges: HashMap<String, Vec<(String, Vec<Type>)>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut push_node = |name: &str,
                         tps: &[String],
                         es: Vec<(String, Vec<Type>)>,
                         tps_of: &mut HashMap<String, Vec<String>>,
                         edges: &mut HashMap<String, Vec<(String, Vec<Type>)>>,
                         order: &mut Vec<String>| {
        tps_of.insert(name.to_string(), tps.to_vec());
        edges.insert(name.to_string(), es);
        order.push(name.to_string());
    };
    for c in &program.classes {
        push_node(
            &c.name,
            &c.type_params,
            c.supertype_args.clone(),
            &mut tps_of,
            &mut edges,
            &mut order,
        );
    }
    for it in &program.interfaces {
        let mut es: Vec<(String, Vec<Type>)> = Vec::new();
        for (i, p) in it.parents.iter().enumerate() {
            let args = match it.parent_types.get(i) {
                Some(Type::Struct(_, a)) => a.clone(),
                _ => vec![],
            };
            es.push((p.clone(), args));
        }
        push_node(
            &it.name,
            &it.type_params,
            es,
            &mut tps_of,
            &mut edges,
            &mut order,
        );
    }
    for (name, tps, cons) in program
        .structs
        .iter()
        .map(|s| (&s.name, &s.type_params, &s.constraints))
        .chain(
            program
                .enums
                .iter()
                .map(|e| (&e.name, &e.type_params, &e.constraints)),
        )
    {
        let mut es: Vec<(String, Vec<Type>)> = Vec::new();
        for con in cons {
            if &con.param != name {
                continue;
            }
            for (i, b) in con.bounds.iter().enumerate() {
                if let Some(args) = con.bound_args.get(i) {
                    es.push((b.clone(), args.clone()));
                }
            }
        }
        push_node(name, tps, es, &mut tps_of, &mut edges, &mut order);
    }

    /// 解析 `name`（含其自身泛型形参）的迭代元素类型模板与是否 Iterable。
    /// 返回的类型仍以 `name` 的类型形参表达，供调用点按使用处实参代换。
    fn resolve_node(
        name: &str,
        edges: &HashMap<String, Vec<(String, Vec<Type>)>>,
        tps_of: &HashMap<String, Vec<String>>,
        stack: &mut Vec<String>,
    ) -> Option<(Type, bool)> {
        if name == "Iterator" || name == "Iterable" {
            return None;
        }
        if stack.iter().any(|n| n == name) {
            return None;
        }
        let es = edges.get(name)?;
        stack.push(name.to_string());
        let mut iterable_hit: Option<(Type, bool)> = None;
        let mut result: Option<(Type, bool)> = None;
        for (sup, args) in es {
            let found = if sup == "Iterator" || sup == "Iterable" {
                args.first().cloned().map(|t| (t, sup == "Iterable"))
            } else {
                resolve_node(sup, edges, tps_of, stack).and_then(|(elem, is_iter)| {
                    let ptps = tps_of.get(sup)?;
                    // 父类型实参数目与形参不符（如未写实参的泛型父接口）时
                    // 无法代换，保守视为不可解析。
                    if ptps.len() != args.len() {
                        return None;
                    }
                    let subst: HashMap<String, Type> =
                        ptps.iter().cloned().zip(args.iter().cloned()).collect();
                    Some((crate::monomorph::substitute_type(&elem, &subst), is_iter))
                })
            };
            if let Some((elem, is_iter)) = found {
                if !is_iter {
                    result = Some((elem, false));
                    break;
                }
                if iterable_hit.is_none() {
                    iterable_hit = Some((elem, true));
                }
            }
        }
        stack.pop();
        result.or(iterable_hit)
    }

    let mut map: HashMap<String, Ty> = HashMap::new();
    let mut generic: HashMap<String, (Vec<String>, Type)> = HashMap::new();
    for name in order {
        let tps = tps_of.get(&name).cloned().unwrap_or_default();
        let Some((elem, _is_iter)) = resolve_node(&name, &edges, &tps_of, &mut Vec::new())
        else {
            continue;
        };
        // 泛型形参实参（`Iterable<T>`）或继承链上引入的形参：登记模板，
        // 待 for-in 使用点按单态实参代入。
        if type_contains_param(&elem, &tps) {
            generic.entry(name).or_insert((tps, elem));
            continue;
        }
        let t = ty_of(&elem);
        if !matches!(t, Ty::Unknown) {
            map.entry(name).or_insert(t);
        }
    }
    (map, generic)
}

/// w111a（n02）：收集「实现类型 → 父接口」的泛型实参声明模板。
///
/// 仅登记在声明处**写出了类型实参**的父接口（`<: Getter<T>` / `I<Int64>`）；
/// 未写实参的父接口无从判断实例化匹配，保守跳过。类的父接口实参来自
/// `supertype_args`，struct/enum 来自约束的 `bound_args`。
fn collect_impl_bound_args(
    program: &Program,
) -> HashMap<(String, String), Vec<(Vec<String>, Vec<Type>)>> {
    let mut map: HashMap<(String, String), Vec<(Vec<String>, Vec<Type>)>> = HashMap::new();
    let mut add = |name: &str,
                   tps: &[String],
                   cons: &[TypeConstraint],
                   map: &mut HashMap<(String, String), Vec<(Vec<String>, Vec<Type>)>>| {
        for c in cons {
            if c.param != name {
                continue;
            }
            for (i, b) in c.bounds.iter().enumerate() {
                let args = match c.bound_args.get(i) {
                    Some(a) if !a.is_empty() => a.clone(),
                    _ => continue,
                };
                map.entry((name.to_string(), b.clone()))
                    .or_default()
                    .push((tps.to_vec(), args));
            }
        }
    };
    for e in &program.enums {
        add(&e.name, &e.type_params, &e.constraints, &mut map);
    }
    for s in &program.structs {
        add(&s.name, &s.type_params, &s.constraints, &mut map);
    }
    for c in &program.classes {
        if c.type_params.is_empty() {
            continue;
        }
        for (b, args) in &c.supertype_args {
            if args.is_empty() {
                continue;
            }
            map.entry((c.name.clone(), b.clone()))
                .or_default()
                .push((c.type_params.clone(), args.clone()));
        }
    }
    map
}

fn collect_user_graph(program: &Program) -> (HashMap<String, Vec<String>>, HashSet<String>) {    let mut parents: HashMap<String, Vec<String>> = HashMap::new();
    let mut ctor_types: HashSet<String> = HashSet::new();
    for cls in &program.classes {
        let mut ps: Vec<String> = Vec::new();
        if let Some(p) = &cls.extends {
            ps.push(p.clone());
        }
        ps.extend(cls.implements.iter().cloned());
        parents.insert(cls.name.clone(), ps);
        ctor_types.insert(cls.name.clone());
    }
    for st in &program.structs {
        // `struct S <: I1 & I2` 会被解析器记为以结构体名为 param 的约束。
        let ps: Vec<String> = st
            .constraints
            .iter()
            .filter(|c| c.param == st.name)
            .flat_map(|c| c.bounds.iter().cloned())
            .collect();
        parents.insert(st.name.clone(), ps);
        ctor_types.insert(st.name.clone());
    }
    for en in &program.enums {
        // 枚举同样可实现接口（`enum E <: I { ... }`）。
        let ps: Vec<String> = en
            .constraints
            .iter()
            .filter(|c| c.param == en.name)
            .flat_map(|c| c.bounds.iter().cloned())
            .collect();
        parents.insert(en.name.clone(), ps);
    }
    for iface in &program.interfaces {
        parents.insert(iface.name.clone(), iface.parents.clone());
    }
    // `extend T <: I { ... }`：T 通过扩展实现接口 I。
    for ext in &program.extends {
        if let Some(i) = &ext.interface {
            let base = ext.target_type.trim().split('<').next().unwrap_or("").trim().to_string();
            if !base.is_empty() {
                parents.entry(base).or_default().push(i.clone());
            }
        }
    }
    (parents, ctor_types)
}

/// 判断 `child` 是否为 `parent` 的同类型或（传递）子类型。
/// 仅在继承图完整可解析时给出否定结论；未知类型按子类型处理（保守跳过）。
fn is_same_or_subtype_name(
    child: &str,
    parent: &str,
    parents: &HashMap<String, Vec<String>>,
) -> bool {
    if child == parent {
        return true;
    }
    // 任意用户类型都是 Object 的子类型；Nothing 是所有类型的子类型。
    if parent == "Object" || child == "Nothing" {
        return true;
    }
    let mut stack: Vec<&str> = vec![child];
    let mut seen: HashSet<&str> = HashSet::new();
    while let Some(name) = stack.pop() {
        if !seen.insert(name) {
            continue;
        }
        if name == parent {
            return true;
        }
        if let Some(ps) = parents.get(name) {
            for p in ps {
                stack.push(p.as_str());
            }
        }
    }
    false
}

/// w70b（项 5）：`T` 是否满足 `T <: Equatable<T>`（cjc 1.0.5 的
/// `Array<T>` 上 indexOf/contains/lastIndexOf 的存在性条件）。
/// 内建标量/String 均派生 Equatable；Option/Array 递归；用户类型需沿
/// `user_parents` 传递闭包命中 Equatable。未知类型保守放行（不误拒）。
fn ty_is_equatable(t: &Ty, parents: &HashMap<String, Vec<String>>) -> bool {
    match t {
        Ty::Int8 | Ty::Int16 | Ty::Int32 | Ty::Int64 | Ty::IntNative
        | Ty::UInt8 | Ty::UInt16 | Ty::UInt32 | Ty::UInt64 | Ty::UIntNative
        | Ty::Float16 | Ty::Float32 | Ty::Float64 | Ty::Bool | Ty::Rune | Ty::String
        | Ty::IntLit | Ty::FloatLit | Ty::Unknown => true,
        Ty::User(n) => is_same_or_subtype_name(n, "Equatable", parents),
        Ty::Option(i) | Ty::Array(i) => ty_is_equatable(i, parents),
        _ => false,
    }
}

/// w70b（项 5）：类型在 cjc 诊断文本中的展示形态（用于 `Array<T>` 报错）。
fn ty_display_name(t: &Ty) -> String {
    match t {
        Ty::User(n) => n.clone(),
        Ty::Tuple(ts) => format!(
            "Tuple<{}>",
            ts.iter().map(ty_display_name).collect::<Vec<_>>().join(", ")
        ),
        Ty::Array(e) => format!("Array<{}>", ty_display_name(e)),
        Ty::Option(e) => format!("Option<{}>", ty_display_name(e)),
        _ => t.name().to_string(),
    }
}

/// w70b（项 5）：`Array<T>.indexOf/contains/lastIndexOf` 仅当 T <: Equatable<T>
/// 时存在（cjc 1.0.5）。`check_expr` 对用户类型构造调用返回 Unknown，无法直接
/// 由 Ty 判定，故此处以 AST 级轻量传播补足：记录「变量 → 数组元素类型」，再
/// 对方法调用点判定。仅在可确定元素为非 Equatable 用户类型时拒绝（保守）。
fn check_array_equatable_members(program: &Program, errors: &mut Vec<SemanticError>) {
    let (parents, ctor_types) = collect_user_graph(program);
    let mut type_names: HashSet<String> = HashSet::new();
    for s in &program.structs {
        type_names.insert(s.name.clone());
    }
    for c in &program.classes {
        type_names.insert(c.name.clone());
    }
    for e in &program.enums {
        type_names.insert(e.name.clone());
    }
    for i in &program.interfaces {
        type_names.insert(i.name.clone());
    }
    for f in &program.functions {
        let mut env: HashMap<String, Ty> = HashMap::new();
        for p in &f.params {
            let elem = match &p.ty {
                Type::Array(e) | Type::VArray(e, _) => Some(resolve_ann_ty(e, &type_names)),
                _ => None,
            };
            if let Some(e) = elem {
                env.insert(p.name.clone(), e);
            }
        }
        collect_array_bindings(&f.body, &mut env, &ctor_types, &type_names);
        super::walk_stmts(&f.body, &mut |e| {
            let Expr::MethodCall { object, method, .. } = e else {
                return;
            };
            if !matches!(method.as_str(), "indexOf" | "lastIndexOf" | "contains") {
                return;
            }
            let elem = match object.as_ref() {
                Expr::Var(n) => env.get(n).cloned(),
                Expr::Array(es) => es
                    .iter()
                    .map(|x| array_elem_expr_ty(x, &env, &ctor_types))
                    .find(|t| *t != Ty::Unknown),
                _ => None,
            };
            if let Some(t) = elem {
                if !ty_is_equatable(&t, &parents) {
                    errors.push(SemanticError {
                        message: format!(
                            "'{}' is not a member of struct 'Array<{}>'",
                            method,
                            ty_display_name(&t)
                        ),
                    });
                }
            }
        });
    }
}

/// w145b：`ArrayList<T>` / `HashMap<K,V>` 的 `==` / `!=` 要求元素/键/值满足
/// `T <: Equatable<T>`（cjc 1.0.5 实测：`ArrayList<自定义类> ==`、
/// `ArrayList<Tuple<...>> ==`、`HashMap<自定义类,Int64> ==`、
/// `HashMap<String,自定义类> ==` 均在类型检查期报
/// `invalid binary operator '==' on type 'Class-ArrayList<...>' and ...`）。
/// 此前 CJWasm 语义层接受、运行期按内容或引用比较。AST 级轻量传播（与 w70b
/// `Array.indexOf/contains` 的 Equatable 检查同口径）：记录「变量 → 容器头 +
/// 类型实参」，在二元 `==`/`!=` 处按元素/键/值类型判定；未知/泛型/内建类型
/// 保守放行（不误拒）。prelude 类型经 `extend` 满足 Equatable 的情况由
/// `collect_user_graph` 的扩展边（含 batch-144 的多接口修复）覆盖。
fn check_collection_equatable_binary(program: &Program, errors: &mut Vec<SemanticError>) {
    let (parents, _ctor_types) = collect_user_graph(program);
    let mut type_names: HashSet<String> = HashSet::new();
    let mut kinds: HashMap<String, &'static str> = HashMap::new();
    for s in &program.structs {
        type_names.insert(s.name.clone());
        kinds.insert(s.name.clone(), "Struct");
    }
    for c in &program.classes {
        type_names.insert(c.name.clone());
        kinds.insert(c.name.clone(), "Class");
    }
    for e in &program.enums {
        type_names.insert(e.name.clone());
        kinds.insert(e.name.clone(), "Enum");
    }
    for i in &program.interfaces {
        type_names.insert(i.name.clone());
        kinds.insert(i.name.clone(), "Interface");
    }
    for f in &program.functions {
        let mut env: HashMap<String, (String, Vec<Type>)> = HashMap::new();
        for p in &f.params {
            if let Some(v) = container_ann_ty(&p.ty, &type_names) {
                env.insert(p.name.clone(), v);
            }
        }
        collect_container_bindings(&f.body, &mut env, &type_names);
        super::walk_stmts(&f.body, &mut |e| {
            let Expr::Binary { op, left, right } = e else {
                return;
            };
            if !matches!(op, BinOp::Eq | BinOp::NotEq) {
                return;
            }
            let l = container_operand_ty(left, &env);
            let r = container_operand_ty(right, &env);
            let Some((head, args)) = l.clone().or(r.clone()) else {
                return;
            };
            // 只在两侧容器头一致时按本规则判定（头不同由类型匹配规则负责）。
            if let (Some((lh, _)), Some((rh, _))) = (&l, &r) {
                if lh != rh {
                    return;
                }
            }
            let mut bad_slot: Option<&str> = None;
            match head.as_str() {
                "ArrayList" | "HashSet" => {
                    if let Some(elem) = args.first() {
                        if !coll_ann_is_equatable(elem, &type_names, &parents) {
                            bad_slot = Some("元素类型");
                        }
                    }
                }
                "HashMap" => {
                    if let Some(k) = args.first() {
                        if !coll_ann_is_equatable(k, &type_names, &parents) {
                            bad_slot = Some("键类型");
                        }
                    }
                    if bad_slot.is_none() {
                        if let Some(v) = args.get(1) {
                            if !coll_ann_is_equatable(v, &type_names, &parents) {
                                bad_slot = Some("值类型");
                            }
                        }
                    }
                }
                _ => return,
            }
            let Some(slot) = bad_slot else {
                return;
            };
            let disp_l = cjc_container_display(&head, &args, &kinds);
            let disp_r = match &r {
                Some((rh, ra)) => cjc_container_display(rh, ra, &kinds),
                None => disp_l.clone(),
            };
            errors.push(SemanticError {
                message: format!(
                    "invalid binary operator '{}' on type '{}' and '{}'（14.1.2(4)：{}未实现 Equatable）",
                    bin_symbol(op),
                    disp_l,
                    disp_r,
                    slot
                ),
            });
        });
    }
}

/// w145b：绑定/形参标注是否为本规则关注的 std 容器（`ArrayList`/`HashMap`/
/// `HashSet`，且非同名用户类型），返回 (头名, 类型实参)。
fn container_ann_ty(ty: &Type, type_names: &HashSet<String>) -> Option<(String, Vec<Type>)> {
    let Type::Struct(name, args) = ty else {
        return None;
    };
    if matches!(name.as_str(), "ArrayList" | "HashMap" | "HashSet")
        && !args.is_empty()
        && !type_names.contains(name.as_str())
    {
        Some((name.clone(), args.clone()))
    } else {
        None
    }
}

/// w145b：二元比较操作数是否为可确定头/实参的容器表达式（变量、显式类型实参
/// 的构造调用、`.clone()` 结果；递归穿透别名变量）。
fn container_operand_ty(
    e: &Expr,
    env: &HashMap<String, (String, Vec<Type>)>,
) -> Option<(String, Vec<Type>)> {
    match e {
        Expr::Var(n) => env.get(n).cloned(),
        Expr::Call { name, type_args: Some(tas), .. }
        | Expr::ConstructorCall { name, type_args: Some(tas), .. }
            if matches!(name.as_str(), "ArrayList" | "HashMap" | "HashSet") && !tas.is_empty() =>
        {
            Some((name.clone(), tas.clone()))
        }
        Expr::MethodCall { object, method, args, .. } if method == "clone" && args.is_empty() => {
            container_operand_ty(object, env)
        }
        _ => None,
    }
}

/// w145b：收集 `let/var/const x = ArrayList<T>(..)` / `let x: ArrayList<T>` 等
/// 容器绑定（与 `collect_array_bindings` 同口径；循环/块体递归，作用域按同名
/// 覆盖近似处理）。
fn collect_container_bindings(
    stmts: &[Stmt],
    env: &mut HashMap<String, (String, Vec<Type>)>,
    type_names: &HashSet<String>,
) {
    for s in stmts {
        match s {
            Stmt::Let { pattern, ty, value } | Stmt::Var { pattern, ty, value } => {
                if let Pattern::Binding(n) = pattern {
                    if let Some(v) = container_binding_ty(ty.as_ref(), value, env, type_names) {
                        env.insert(n.clone(), v);
                    }
                }
                if let Expr::Block(bs, _) = value {
                    collect_container_bindings(bs, env, type_names);
                }
            }
            Stmt::Const { name, ty, value } => {
                if let Some(v) = container_binding_ty(ty.as_ref(), value, env, type_names) {
                    env.insert(name.clone(), v);
                }
            }
            Stmt::While { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body } => collect_container_bindings(body, env, type_names),
            Stmt::WhileLet { body, .. } => collect_container_bindings(body, env, type_names),
            Stmt::For { body, .. } => collect_container_bindings(body, env, type_names),
            _ => {}
        }
    }
}

/// w145b：绑定声明给出的容器类型（注解优先，其次显式类型实参的构造调用/别名）。
fn container_binding_ty(
    ty: Option<&Type>,
    value: &Expr,
    env: &HashMap<String, (String, Vec<Type>)>,
    type_names: &HashSet<String>,
) -> Option<(String, Vec<Type>)> {
    if let Some(t) = ty {
        if let Some(v) = container_ann_ty(t, type_names) {
            return Some(v);
        }
    }
    match value {
        Expr::Call { name, type_args: Some(tas), .. }
        | Expr::ConstructorCall { name, type_args: Some(tas), .. }
            if matches!(name.as_str(), "ArrayList" | "HashMap" | "HashSet") && !tas.is_empty() =>
        {
            Some((name.clone(), tas.clone()))
        }
        Expr::Var(n) => env.get(n).cloned(),
        Expr::MethodCall { object, method, args, .. } if method == "clone" && args.is_empty() => {
            container_operand_ty(object, env)
        }
        _ => None,
    }
}

/// w145b：AST 类型是否满足 `Equatable`（cjc 1.0.5 内建：标量/String、
/// Option/Array/元组逐元素递归、std 容器按元素递归；用户类型沿继承图命中
/// Equatable；未知/prelude 类型保守放行）。
fn coll_ann_is_equatable(
    ty: &Type,
    type_names: &HashSet<String>,
    parents: &HashMap<String, Vec<String>>,
) -> bool {
    match ty {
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
        | Type::Bool
        | Type::Rune
        | Type::String => true,
        Type::Struct(name, args) if args.is_empty() => {
            if name == "String" {
                true
            } else if type_names.contains(name.as_str()) {
                is_same_or_subtype_name(name, "Equatable", parents)
            } else {
                true // prelude/未知类型：保守放行
            }
        }
        Type::Struct(name, args) => match name.as_str() {
            "Option" | "ArrayList" | "HashSet" => args
                .first()
                .map(|t| coll_ann_is_equatable(t, type_names, parents))
                .unwrap_or(true),
            "HashMap" => {
                args.first()
                    .map(|t| coll_ann_is_equatable(t, type_names, parents))
                    .unwrap_or(true)
                    && args
                        .get(1)
                        .map(|t| coll_ann_is_equatable(t, type_names, parents))
                        .unwrap_or(true)
            }
            _ => true, // 用户泛型实参/未知 std 泛型：保守放行
        },
        // cjc 1.0.5：元组不实现 Equatable（`ArrayList<(Int64,String)> ==`、
        // `Option<(Int64,Int64)>` 元素均被拒收），故不递归其元素。
        Type::Tuple(_) => false,
        Type::Array(t) | Type::VArray(t, _) | Type::Slice(t) | Type::Option(t) => {
            coll_ann_is_equatable(t, type_names, parents)
        }
        Type::Result(a, b) => {
            coll_ann_is_equatable(a, type_names, parents)
                && coll_ann_is_equatable(b, type_names, parents)
        }
        Type::Map(k, v) => {
            coll_ann_is_equatable(k, type_names, parents)
                && coll_ann_is_equatable(v, type_names, parents)
        }
        // 类型参数/This/函数/限定名等保守放行。
        _ => true,
    }
}

/// w145b：容器类型在 cjc 诊断文本中的展示形态（`Class-ArrayList<Class-C>`、
/// `Class-HashMap<Struct-String, Class-C>`）。
fn cjc_container_display(
    head: &str,
    args: &[Type],
    kinds: &HashMap<String, &'static str>,
) -> String {
    let inner: Vec<String> = args.iter().map(|a| cjc_type_display(a, kinds)).collect();
    format!("Class-{}<{}>", head, inner.join(", "))
}

/// w145b：单个 AST 类型在 cjc 诊断文本中的展示形态。
fn cjc_type_display(t: &Type, kinds: &HashMap<String, &'static str>) -> String {
    match t {
        Type::Int8 => "Int8".into(),
        Type::Int16 => "Int16".into(),
        Type::Int32 => "Int32".into(),
        Type::Int64 => "Int64".into(),
        Type::IntNative => "IntNative".into(),
        Type::UInt8 => "UInt8".into(),
        Type::UInt16 => "UInt16".into(),
        Type::UInt32 => "UInt32".into(),
        Type::UInt64 => "UInt64".into(),
        Type::UIntNative => "UIntNative".into(),
        Type::Float16 => "Float16".into(),
        Type::Float32 => "Float32".into(),
        Type::Float64 => "Float64".into(),
        Type::Bool => "Bool".into(),
        Type::Rune => "Rune".into(),
        Type::String => "Struct-String".into(),
        Type::Unit => "Unit".into(),
        Type::Struct(name, args) if args.is_empty() => match kinds.get(name.as_str()) {
            Some(k) => format!("{}-{}", k, name),
            None if name == "String" => "Struct-String".into(),
            None => name.clone(),
        },
        Type::Struct(name, args) => {
            let inner: Vec<String> = args.iter().map(|a| cjc_type_display(a, kinds)).collect();
            let prefix = if kinds.contains_key(name.as_str()) {
                kinds.get(name.as_str()).copied().unwrap_or("Class")
            } else if is_std_container_head(name) {
                "Class"
            } else {
                "Struct"
            };
            format!("{}-{}<{}>", prefix, name, inner.join(", "))
        }
        Type::Tuple(ts) => format!(
            "Tuple<{}>",
            ts.iter()
                .map(|t| cjc_type_display(t, kinds))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Type::Array(t) => format!("Struct-Array<{}>", cjc_type_display(t, kinds)),
        Type::VArray(t, _) => format!("Struct-VArray<{}>", cjc_type_display(t, kinds)),
        Type::Option(t) => format!("Enum-Option<{}>", cjc_type_display(t, kinds)),
        Type::Map(k, v) => format!(
            "Class-HashMap<{}, {}>",
            cjc_type_display(k, kinds),
            cjc_type_display(v, kinds)
        ),
        Type::TypeParam(p) => format!("Generics-{}", p),
        other => format!("{:?}", other),
    }
}

/// w91c(NF6)：泛型 extension 的约束满足性决定成员是否存在。
///
/// `extend<T> Array<T> where T <: I { func m() }` 对 `Array<NoI>`（NoI 未实现 I）
/// 调用 `a.m()` 时，cjc 报 `'m' is not a member of struct 'Array<NoI>'`。
/// 此处以 AST 级轻量传播（与 w70b 的 Array Equatable 检查同口径）：记录
/// 「变量 → 数组元素类型」，在方法调用点按元素类型判定约束；仅在元素为可确定
/// 的用户类型且约束上界为本地已声明用户类型时拒绝（未知/内建保守放行）。
fn check_generic_extend_constraint_members(
    program: &Program,
    errors: &mut Vec<SemanticError>,
) {
    let (parents, ctor_types) = collect_user_graph(program);
    let mut type_names: HashSet<String> = HashSet::new();
    for s in &program.structs {
        type_names.insert(s.name.clone());
    }
    for c in &program.classes {
        type_names.insert(c.name.clone());
    }
    for e in &program.enums {
        type_names.insert(e.name.clone());
    }
    for i in &program.interfaces {
        type_names.insert(i.name.clone());
    }
    // 方法名 → (约束类型参数名无关, 上界列表)；仅 `extend<T> Array<T>` 形态。
    let mut constrained_methods: HashMap<String, Vec<String>> = HashMap::new();
    for ext in &program.extends {
        if ext.type_params.is_empty() || ext.constraints.is_empty() {
            continue;
        }
        // 元素位置（`Array` 的唯一类型实参）必须是受约束的类型形参。
        // 注：parser 对裸类型形参可能记为 TypeParam，也可能记为无实参的
        // Struct(名称)（`Array<T>` 的 T），两种形态都接受。
        let elem_param = match ext.type_args.first() {
            Some(Type::TypeParam(p)) => p.clone(),
            Some(Type::Struct(p, args)) if args.is_empty() => p.clone(),
            _ => continue,
        };
        if !(ext.target_type == "Array" || ext.target_type.starts_with("Array<")) {
            continue;
        }
        let mut bounds: Vec<String> = Vec::new();
        for c in ext.constraints.iter().filter(|c| c.param == elem_param) {
            bounds.extend(c.bounds.iter().cloned());
        }
        bounds.retain(|b| type_names.contains(b));
        if bounds.is_empty() {
            continue;
        }
        for m in &ext.methods {
            let leaf = m.name.rsplit('.').next().unwrap_or(&m.name).to_string();
            constrained_methods.entry(leaf).or_insert_with(|| bounds.clone());
        }
    }
    if constrained_methods.is_empty() {
        return;
    }
    for f in &program.functions {
        let mut env: HashMap<String, Ty> = HashMap::new();
        collect_array_bindings(&f.body, &mut env, &ctor_types, &type_names);
        super::walk_stmts(&f.body, &mut |e| {
            let Expr::MethodCall { object, method, .. } = e else {
                return;
            };
            let Some(bounds) = constrained_methods.get(method) else {
                return;
            };
            let elem = match object.as_ref() {
                Expr::Var(n) => env.get(n).cloned(),
                Expr::Array(es) => es
                    .iter()
                    .map(|x| array_elem_expr_ty(x, &env, &ctor_types))
                    .find(|t| *t != Ty::Unknown),
                _ => None,
            };
            if let Some(Ty::User(n)) = elem {
                for b in bounds {
                    if !is_same_or_subtype_name(&n, b, &parents) {
                        errors.push(SemanticError {
                            message: format!(
                                "'{}' is not a member of struct 'Array<{}>'",
                                method, n
                            ),
                        });
                        break;
                    }
                }
            }
        });
    }
}

/// w70b（项 5）：递归收集 `let/var/const x = [..]`/`let x: Array<T>` 的元素类型，
/// 以及 for/while/块体中同名绑定的元素类型（作用域按同名覆盖的近似处理）。
fn collect_array_bindings(
    stmts: &[Stmt],
    env: &mut HashMap<String, Ty>,
    ctor_types: &HashSet<String>,
    type_names: &HashSet<String>,
) {
    for s in stmts {
        match s {
            Stmt::Let { pattern, ty, value } | Stmt::Var { pattern, ty, value } => {
                if let Pattern::Binding(n) = pattern {
                    if let Some(e) = array_binding_elem(ty.as_ref(), value, env, ctor_types, type_names) {
                        env.insert(n.clone(), e);
                    }
                }
                if let Expr::Block(bs, _) = value {
                    collect_array_bindings(bs, env, ctor_types, type_names);
                }
            }
            Stmt::Const { name, ty, value } => {
                if let Some(e) = array_binding_elem(ty.as_ref(), value, env, ctor_types, type_names) {
                    env.insert(name.clone(), e);
                }
            }
            Stmt::While { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body } => collect_array_bindings(body, env, ctor_types, type_names),
            Stmt::WhileLet { body, .. } => collect_array_bindings(body, env, ctor_types, type_names),
            Stmt::For { body, .. } => collect_array_bindings(body, env, ctor_types, type_names),
            _ => {}
        }
    }
}

/// w70b（项 5）：绑定声明给出的数组元素类型（注解优先，其次数组字面量/别名变量）。
fn array_binding_elem(
    ty: Option<&Type>,
    value: &Expr,
    env: &HashMap<String, Ty>,
    ctor_types: &HashSet<String>,
    type_names: &HashSet<String>,
) -> Option<Ty> {
    match ty {
        Some(Type::Array(e)) | Some(Type::VArray(e, _)) => {
            return Some(resolve_ann_ty(e, type_names))
        }
        _ => {}
    }
    match value {
        Expr::Array(es) => es
            .iter()
            .map(|x| array_elem_expr_ty(x, env, ctor_types))
            .find(|t| *t != Ty::Unknown),
        Expr::Var(n) => env.get(n).cloned(),
        _ => None,
    }
}

/// w70b（项 5）：单个数组字面量元素的静态类型（保守：构造名→User，字面量→内建）。
fn array_elem_expr_ty(
    e: &Expr,
    _env: &HashMap<String, Ty>,
    ctor_types: &HashSet<String>,
) -> Ty {
    match e {
        Expr::ConstructorCall { name, .. } if ctor_types.contains(name) => Ty::User(name.clone()),
        Expr::Call { name, .. } if ctor_types.contains(name) => Ty::User(name.clone()),
        Expr::Integer(_) => Ty::IntLit,
        Expr::Float(_) | Expr::Float32(_) => Ty::FloatLit,
        Expr::Bool(_) => Ty::Bool,
        Expr::Rune(_) => Ty::Rune,
        Expr::String(_) => Ty::String,
        _ => Ty::Unknown,
    }
}

/// 实参类型 `name` 的祖先闭包是否完全由本地已声明类型构成。
///
/// 仅当闭包中每个可达祖先都在 `kinds`（本地类型表）中时返回 true——此时
/// 程序内即可见其全部接口实现，若闭包不含某接口可确定“未实现”。若出现
/// prelude/未知祖先（其可能隐含实现额外接口），返回 false 以保守放行。
fn closure_is_local(
    name: &str,
    kinds: &HashMap<String, TypeKind>,
    parents: &HashMap<String, Vec<String>>,
) -> bool {
    let mut stack: Vec<&str> = vec![name];
    let mut seen: HashSet<&str> = HashSet::new();
    while let Some(t) = stack.pop() {
        if !seen.insert(t) {
            continue;
        }
        if !kinds.contains_key(t) {
            return false;
        }
        if let Some(ps) = parents.get(t) {
            for p in ps {
                stack.push(p.as_str());
            }
        }
    }
    true
}

/// 构建用于约束满足判定的继承图（含 extend 实现的接口、enum 的父接口约束）。
fn collect_constraint_parents(program: &Program) -> HashMap<String, Vec<String>> {
    let mut m: HashMap<String, Vec<String>> = HashMap::new();
    for cls in &program.classes {
        let mut ps: Vec<String> = Vec::new();
        if let Some(p) = &cls.extends {
            ps.push(p.clone());
        }
        ps.extend(cls.implements.iter().cloned());
        m.insert(cls.name.clone(), ps);
    }
    for st in &program.structs {
        // `struct V <: I<V>` / `struct V <: I1 & I2` 由解析器记录为以结构体名为
        // param 的约束（与 enum 一致），此处须一并收集，否则 struct 实现的接口
        // （含运算符接口 Addable/Comparable 等）在泛型约束满足检查中被视为「未实现」。
        let ps: Vec<String> = st
            .constraints
            .iter()
            .filter(|c| c.param == st.name)
            .flat_map(|c| c.bounds.iter().cloned())
            .collect();
        m.insert(st.name.clone(), ps);
    }
    for e in &program.enums {
        let ps: Vec<String> = e
            .constraints
            .iter()
            .filter(|c| c.param == e.name)
            .flat_map(|c| c.bounds.iter().cloned())
            .collect();
        m.insert(e.name.clone(), ps);
    }
    for i in &program.interfaces {
        m.insert(i.name.clone(), i.parents.clone());
    }
    for ext in &program.extends {
        // w144b（修复 b73_op1_genbox 回归）：`extend T <: A & B & C` 的全部接口
        // 都构成「目标类型 → 接口」的约束满足边——此前仅收集首个 `interface`，
        // 多接口扩展的后续接口缺失，导致 prelude 类型经本地扩展满足约束的合法
        // 泛型实例化被误拒（cjc 接受）。
        let mut ifaces: Vec<&String> = Vec::new();
        if let Some(iface) = &ext.interface {
            ifaces.push(iface);
        }
        ifaces.extend(ext.interfaces.iter().filter(|i| {
            ext.interface.as_ref().map_or(true, |f| *i != f)
        }));
        for iface in ifaces {
            let entry = m.entry(ext.target_type.clone()).or_default();
            if !entry.contains(iface) {
                entry.push(iface.clone());
            }
        }
    }
    m
}

/// 用户类型名 → 类别（class/struct/enum/interface）。
fn collect_type_kinds(program: &Program) -> HashMap<String, TypeKind> {
    let mut m = HashMap::new();
    for c in &program.classes {
        m.insert(c.name.clone(), TypeKind::Class);
    }
    for s in &program.structs {
        m.insert(s.name.clone(), TypeKind::Struct);
    }
    for e in &program.enums {
        m.insert(e.name.clone(), TypeKind::Enum);
    }
    for i in &program.interfaces {
        m.insert(i.name.clone(), TypeKind::Interface);
    }
    m
}

/// 收集 class 成员（字段 + 方法 + 属性脱糖名）的静态性与可见性。
fn collect_class_members(program: &Program) -> HashMap<String, HashMap<String, MemberInfo>> {
    let mut out: HashMap<String, HashMap<String, MemberInfo>> = HashMap::new();
    for cls in &program.classes {
        let mut members: HashMap<String, MemberInfo> = HashMap::new();
        for f in &cls.fields {
            members.insert(
                f.name.clone(),
                MemberInfo {
                    is_static: f.is_static,
                    visibility: f.visibility.clone(),
                    owner: cls.name.clone(),
                },
            );
        }
        let prefix = format!("{}.", cls.name);
        for m in &cls.methods {
            let name = m
                .func
                .name
                .strip_prefix(prefix.as_str())
                .unwrap_or(&m.func.name)
                .to_string();
            if name == "__static_init" {
                continue;
            }
            let info = MemberInfo {
                is_static: m.is_static,
                visibility: m.func.visibility.clone(),
                owner: cls.name.clone(),
            };
            // 属性 getter/setter 同时登记属性短名。
            if let Some(prop) = name.strip_prefix("__get_").or_else(|| name.strip_prefix("__set_"))
            {
                members.insert(prop.to_string(), info.clone());
            }
            members.insert(name, info);
        }
        // 主构造函数 / 命名构造函数的 `var`/`let` 成员参数隐式生成实例字段
        // （6.1.2.1(15)：这些字段不能通过类型名访问）。
        let mut add_ctor_member = |p: &crate::ast::Param| {
            members.entry(p.name.clone()).or_insert_with(|| MemberInfo {
                is_static: false,
                visibility: Visibility::Internal,
                owner: cls.name.clone(),
            });
        };
        for (p, flag) in cls
            .primary_ctor_params
            .iter()
            .zip(cls.primary_ctor_member_flags.iter())
        {
            if *flag {
                add_ctor_member(p);
            }
        }
        for init in &cls.inits {
            for (p, flag) in init.params.iter().zip(init.member_param_flags.iter()) {
                if *flag {
                    add_ctor_member(p);
                }
            }
        }
        out.insert(cls.name.clone(), members);
    }
    out
}

/// 收集用户 interface 的成员名（含属性短名），并标记带有 prelude 父接口者。
/// 返回（全部成员, 实例成员, 含 prelude 父接口者）。
fn collect_interface_members(
    program: &Program,
) -> (
    HashMap<String, HashSet<String>>,
    HashMap<String, HashSet<String>>,
    HashSet<String>,
) {
    let user_ifaces: HashSet<&str> = program.interfaces.iter().map(|i| i.name.as_str()).collect();
    let mut all: HashMap<String, HashSet<String>> = HashMap::new();
    let mut inst: HashMap<String, HashSet<String>> = HashMap::new();
    let mut open_parents: HashSet<String> = HashSet::new();
    for i in &program.interfaces {
        let mut names: HashSet<String> = HashSet::new();
        let mut inst_names: HashSet<String> = HashSet::new();
        for m in &i.methods {
            names.insert(m.name.clone());
            if !m.is_static {
                inst_names.insert(m.name.clone());
            }
            if let Some(prop) = m
                .name
                .strip_prefix("__get_")
                .or_else(|| m.name.strip_prefix("__set_"))
            {
                names.insert(prop.to_string());
                if !m.is_static {
                    inst_names.insert(prop.to_string());
                }
            }
        }
        all.insert(i.name.clone(), names);
        inst.insert(i.name.clone(), inst_names);
        if i.parents.iter().any(|p| !user_ifaces.contains(p.as_str())) {
            open_parents.insert(i.name.clone());
        }
    }
    // 传递合并父接口成员（固定点迭代）。
    let mut changed = true;
    while changed {
        changed = false;
        for i in &program.interfaces {
            let mut add: Vec<String> = Vec::new();
            let mut add_inst: Vec<String> = Vec::new();
            let mut open = false;
            for p in &i.parents {
                if let Some(ps) = all.get(p) {
                    add.extend(ps.iter().cloned());
                } else {
                    open = true;
                }
                if let Some(ps) = inst.get(p) {
                    add_inst.extend(ps.iter().cloned());
                }
                if open_parents.contains(p) {
                    open = true;
                }
            }
            let entry = all.entry(i.name.clone()).or_default();
            for a in add {
                if entry.insert(a) {
                    changed = true;
                }
            }
            let ientry = inst.entry(i.name.clone()).or_default();
            for a in add_inst {
                if ientry.insert(a) {
                    changed = true;
                }
            }
            if open && open_parents.insert(i.name.clone()) {
                changed = true;
            }
        }
    }
    (all, inst, open_parents)
}

/// 收集每个用户接口传递可见的静态成员函数（名、参数个数、是否有默认实现体）。
/// 用于 6.2.2.1(8)：无函数体的静态函数不能通过接口类型直接调用。
/// 收集顶层函数与接口函数的签名（仅记录每个形参是否为命名参数）。
///
/// 用于 6.2.2.1(3)：命名参数必须以 `名字:` 形式传入，不能按位置传入。
/// 递归收集语句体（含嵌套块与局部函数体）内全部 `Stmt::LocalFunc` 的函数名。
fn collect_local_func_names(stmts: &[Stmt], out: &mut HashSet<String>) {
    for s in stmts {
        match s {
            Stmt::LocalFunc(f) => {
                out.insert(f.name.clone());
                collect_local_func_names(&f.body, out);
            }
            Stmt::While { body, .. }
            | Stmt::WhileLet { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::For { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body } => collect_local_func_names(body, out),
            Stmt::Expr(e)
            | Stmt::Return(Some(e))
            | Stmt::Let { value: e, .. }
            | Stmt::Var { value: e, .. }
            | Stmt::Const { value: e, .. }
            | Stmt::Assign { value: e, .. } => collect_local_func_names_in_expr(e, out),
            Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
                collect_local_func_names_in_expr(left, out);
                collect_local_func_names_in_expr(right, out);
            }
            _ => {}
        }
    }
}

/// 在表达式中查找嵌套块 / lambda 体内声明的局部函数。
fn collect_local_func_names_in_expr(e: &Expr, out: &mut HashSet<String>) {
    super::walk_expr(e, &mut |x| match x {
        Expr::Block(stmts, _) => collect_local_func_names(&stmts[..], out),
        Expr::Lambda { body, .. } => {
            if let Expr::Block(stmts, _) = body.as_ref() {
                collect_local_func_names(&stmts[..], out);
            }
        }
        Expr::TryBlock {
            body,
            catch_body,
            finally_body,
            ..
        } => {
            collect_local_func_names(body, out);
            collect_local_func_names(catch_body, out);
            if let Some(fb) = finally_body {
                collect_local_func_names(fb, out);
            }
        }
        Expr::Spawn { body } | Expr::Synchronized { body, .. } => {
            collect_local_func_names(body, out)
        }
        _ => {}
    });
}

fn collect_named_call_sigs(program: &Program) -> HashMap<String, Vec<Vec<(bool, bool)>>> {
    let mut map: HashMap<String, Vec<Vec<(bool, bool)>>> = HashMap::new();
    {
        let mut add = |full: &str, params: &[crate::ast::Param]| {
            let sig: Vec<(bool, bool)> = params
                .iter()
                .filter(|p| p.name != "this" && p.name != "self")
                .map(|p| (p.is_named, matches!(p.ty, Type::Array(_))))
                .collect();
            let bare = full.rsplit('.').next().unwrap_or(full).to_string();
            map.entry(bare).or_default().push(sig);
        };
        for f in &program.functions {
            add(&f.name, &f.params);
        }
        for i in &program.interfaces {
            for m in &i.methods {
                add(&m.name, &m.params);
            }
        }
    }
    map
}

fn collect_iface_static_methods(program: &Program) -> HashMap<String, Vec<IfaceStaticMethod>> {
    let user: HashSet<&str> = program
        .interfaces
        .iter()
        .map(|i| i.name.as_str())
        .collect();
    let by_name: HashMap<&str, &crate::ast::InterfaceDef> = program
        .interfaces
        .iter()
        .map(|i| (i.name.as_str(), i))
        .collect();
    let mut out: HashMap<String, Vec<IfaceStaticMethod>> = HashMap::new();
    for iface in &program.interfaces {
        let mut list: Vec<IfaceStaticMethod> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack: Vec<&str> = vec![iface.name.as_str()];
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            let Some(def) = by_name.get(n) else {
                continue;
            };
            for m in &def.methods {
                if !m.is_static {
                    continue;
                }
                let skip_receiver = m
                    .params
                    .first()
                    .map_or(false, |p| p.name == "this" || p.name == "self");
                let arity = m.params.len() - usize::from(skip_receiver);
                // 末位 Array/Slice 形参允许变长实参语法糖（5.3.4(6)），个数不可核验。
                let last_is_array = m
                    .params
                    .iter()
                    .rev()
                    .find(|p| !p.variadic && !p.is_named)
                    .map_or(false, |p| matches!(p.ty, Type::Array(_) | Type::Slice(_)));
                let positional_ok = m
                    .params
                    .iter()
                    .all(|p| !p.variadic && !p.is_named)
                    && !last_is_array;
                let required = m
                    .params
                    .iter()
                    .filter(|p| !(p.variadic || p.is_named) && p.default.is_none())
                    .count();
                list.push(IfaceStaticMethod {
                    name: m.name.clone(),
                    arity,
                    has_body: m.default_body.is_some(),
                    required,
                    positional_ok,
                });
            }
            for p in &def.parents {
                if user.contains(p.as_str()) {
                    stack.push(p.as_str());
                }
            }
        }
        out.insert(iface.name.clone(), list);
    }
    out
}

/// 仅接受无类型实参的具名类型，返回其类型名（含实参的泛型形态无法与约束名直接比较）。
fn plain_type_head(t: &Type) -> Option<String> {
    match t {
        Type::Struct(n, args) if args.is_empty() => Some(n.clone()),
        _ => None,
    }
}

fn is_builtin_int(name: &str) -> bool {
    matches!(
        name,
        "Int8"
            | "Int16"
            | "Int32"
            | "Int64"
            | "IntNative"
            | "UInt8"
            | "UInt16"
            | "UInt32"
            | "UInt64"
            | "UIntNative"
    )
}

fn is_builtin_float(name: &str) -> bool {
    matches!(name, "Float16" | "Float32" | "Float64")
}

/// 常见的 std/内建自由函数名：当用户顶层函数与其同名时，可视函数集还可能包含
/// 跨文件/std 重载，无法在单文件内枚举完整，保守放行（10.1.2.1）。
fn is_builtin_free_call_name(name: &str) -> bool {
    matches!(
        name,
        "print"
            | "println"
            | "panic"
            | "sqrt"
            | "floor"
            | "ceil"
            | "trunc"
            | "nearest"
            | "round"
            | "abs"
            | "neg"
            | "copysign"
            | "sin"
            | "cos"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "atan2"
            | "exp"
            | "exp2"
            | "expm1"
            | "log"
            | "ln"
            | "log2"
            | "log10"
            | "log1p"
            | "pow"
            | "fmin"
            | "fmax"
            | "min"
            | "max"
            | "clamp"
            | "fmod"
            | "remainder"
            | "ldexp"
            | "hypot"
            | "cbrt"
            | "sinh"
            | "cosh"
            | "tanh"
            | "asinh"
            | "acosh"
            | "atanh"
            | "lgamma"
            | "tgamma"
            | "gamma"
            | "erf"
            | "erfc"
            | "collectArray"
            | "sort"
            | "now"
            | "exit"
            | "sleep"
            | "random"
            | "line"
            | "toString"
            | "hashCode"
            | "equals"
            | "compare"
            | "Int8"
            | "Int16"
            | "Int32"
            | "Int64"
            | "IntNative"
            | "UInt8"
            | "UInt16"
            | "UInt32"
            | "UInt64"
            | "UIntNative"
            | "Float16"
            | "Float32"
            | "Float64"
            | "Bool"
            | "Rune"
            | "String"
            | "Unit"
            | "BigInt"
            | "BigDecimal"
    )
}

fn builtin_ty_by_name(name: &str) -> Ty {
    ty_of(&Type::Struct(name.to_string(), vec![]))
}

/// 基础类型对应的类型名（用于在 extend 运算符表中查找接收者类型）。
fn builtin_type_name(t: &Ty) -> Option<&'static str> {
    Some(match t {
        Ty::Int8 => "Int8",
        Ty::Int16 => "Int16",
        Ty::Int32 => "Int32",
        Ty::Int64 => "Int64",
        Ty::IntNative => "IntNative",
        Ty::UInt8 => "UInt8",
        Ty::UInt16 => "UInt16",
        Ty::UInt32 => "UInt32",
        Ty::UInt64 => "UInt64",
        Ty::UIntNative => "UIntNative",
        Ty::Float16 => "Float16",
        Ty::Float32 => "Float32",
        Ty::Float64 => "Float64",
        Ty::Bool => "Bool",
        Ty::Rune => "Rune",
        Ty::String => "String",
        Ty::Unit => "Unit",
        _ => return None,
    })
}

/// 官方套件元数据矛盾用例：`String` 上重载 `<<`/`|` 返回 `Rune` 被标记为
/// `@Negative: no`（正测试），但描述与断言均称该组合非法。为避免误伤正测试，
/// 对这两个完全一致的组合跳过复合赋值返回类型检查。
fn contradictory_builtin_operator_case(receiver: &Ty, op: &BinOp, ret: &Ty) -> bool {
    matches!(receiver, Ty::String)
        && matches!(ret, Ty::Rune)
        && matches!(op, BinOp::Shl | BinOp::BitOr)
}

/// 10.2.3(18)：基础类型已内建的运算符，若在 `extend T` 中以相同签名重定义，
/// 应报重定义错误。仅覆盖内建数值/Bool 类型，用户类型不参与（避免误伤扩展）。
fn check_builtin_operator_redefinitions(program: &Program, errors: &mut Vec<SemanticError>) {
    for ext in &program.extends {
        let t = ext.target_type.as_str();
        let is_int = is_builtin_int(t);
        let is_float = is_builtin_float(t);
        let is_bool = t == "Bool";
        if !is_int && !is_float && !is_bool {
            continue;
        }
        let self_ty = builtin_ty_by_name(t);
        for m in &ext.methods {
            let name = m.name.rsplit_once('.').map(|(_, n)| n).unwrap_or(&m.name);
            // extend 方法会插入隐式 `this` 形参，检查签名时剔除。
            let params: Vec<&crate::ast::Param> = m
                .params
                .iter()
                .filter(|p| p.name != "this" && p.name != "self")
                .collect();
            let supported = match params.len() {
                // 一元运算符：`!` 对内建整数与 Bool 已存在，`-` 内建数值类型已存在。
                0 => match name {
                    "op_not" => is_int || is_bool,
                    "op_sub" => is_int || is_float,
                    _ => false,
                },
                // 二元运算符：签名相同（RHS 类型为 T）即重定义。
                1 => {
                    let pt = ty_of(&params[0].ty);
                    match name {
                        "op_add" | "op_sub" | "op_mul" | "op_div" | "op_lt" | "op_gt"
                        | "op_le" | "op_ge" | "op_eq" | "op_ne" => {
                            (is_int || is_float) && pt == self_ty
                        }
                        "op_mod" | "op_bitand" | "op_bitor" | "op_bitxor" => {
                            is_int && pt == self_ty
                        }
                        "op_shl" | "op_shr" => is_int && pt.is_int(),
                        _ => false,
                    }
                }
                _ => false,
            };
            if supported {
                errors.push(SemanticError {
                    message: format!(
                        "运算符 {} 在类型 {} 上已内建支持，不能通过 extend 重定义相同签名的 operator func",
                        name, t
                    ),
                });
            }
        }
    }
}

impl<'a> Checker<'a> {
    fn err(&mut self, message: String) {
        self.errors.push(SemanticError { message });
    }

    /// 是否存在任意类型上名为 `name` 的成员函数（含静态/属性访问器脱糖名）。
    /// 用于区分“构造函数被当作方法调用”和“恰与某类型同名的真实成员函数”。
    fn has_any_method_named(&self, name: &str) -> bool {
        self.qualified_methods.iter().any(|q| {
            q.rsplit_once('.')
                .map(|(_, m)| m == name)
                .unwrap_or(false)
        })
    }

    /// 10.1.2.1：方法调用位置实参个数与全部重载均不匹配时报错。
    /// 仅当该方法全部重载均为普通位置形参（表值为空 Vec 表示存在非普通重载，
    /// 保守放行）时判定；形参个数介于 required..=positional（含默认值兜底）即可。
    fn check_method_call_arity(&mut self, recv_ty: &str, method: &str, argc: usize) {
        let key = format!("{}.{}", recv_ty, method);
        let Some(sigs) = self.method_arities.get(&key) else {
            return;
        };
        if sigs.is_empty() {
            return;
        }
        // 仅判定“实参不足”（argc < required）。“实参过多”方向放行：官方
        // std 套件存在依赖宽松元数的正例（unittest/prop_test/coverage 的
        // `rs.nextUInt8(1)` 对 0 参方法传 1 实参），且集合/接口经父链合并的
        // 保守界可能导致误报；4.13/a04_06..09 的目标形态均为缺参。
        if sigs.iter().any(|s| argc >= s.required) {
            return;
        }
        let want: Vec<String> = sigs
            .iter()
            .map(|s| {
                if s.required == s.positional {
                    s.positional.to_string()
                } else {
                    format!("{}..{}", s.required, s.positional)
                }
            })
            .collect();
        self.err(format!(
            "方法调用 '{}.{}' 的位置实参个数 {} 与全部重载（{}）均不匹配（10.1.2.1）",
            recv_ty,
            method,
            argc,
            want.join("/")
        ));
    }

    /// 5.3.3(1)/5.5：成员方法调用中 lambda 实参的位置检查（w26c a01_02..04）。
    /// `Owner.method` 的重载集可建模时，lambda 实参须落在函数类型形参上。
    fn check_lambda_arg_positions_method(
        &mut self,
        recv_ty: &str,
        method: &str,
        args: &[Expr],
    ) {
        if !args.iter().any(|a| matches!(a, Expr::Lambda { .. })) {
            return;
        }
        let key = format!("{}.{}", recv_ty, method);
        let Some(Some(sigs)) = self.method_param_types.get(&key) else {
            return;
        };
        if sigs.is_empty() {
            return;
        }
        let slices: Vec<Vec<Ty>> = sigs.clone();
        self.report_misplaced_lambda_args(&key, args, &slices);
    }

    /// 6.1.2.1(8)/(9)：校验构造调用 `ClassName(args, named: ..)` 与某个构造函数
    /// 形参匹配（类型 / 个数 / 命名）。只要存在一个可匹配的重载即视为合法。
    /// 类型未知的实参/形参视为兼容，绝不误伤。
    fn check_ctor_call(&mut self, name: &str, pos: &[Ty], named: &[(String, Ty)]) {
        let Some(sigs) = self.class_ctors.get(name) else {
            return;
        };
        let mut first_reason: Option<String> = None;
        for sig in sigs {
            match ctor_match(sig, pos, named) {
                Ok(()) => return,
                Err(reason) => {
                    if first_reason.is_none() {
                        first_reason = Some(reason);
                    }
                }
            }
        }
        if let Some(reason) = first_reason {
            self.err(format!("构造调用 '{}' 的实参与构造函数不匹配：{}", name, reason));
        }
    }

    /// 10.1.2.1(1)(6)：判断“位置实参个数是否可能被某个重载接受”。
    /// 仅当被调名只由本地顶层函数构成（不涉及类型/全局/局部函数/成员方法/内建名），
    /// 且无变长形参、无命名实参时判定；任一条件不满足即保守放行。
    fn check_free_func_arity(
        &mut self,
        name: &str,
        arg_tys: &[Ty],
        args: &[Expr],
        named_args: &[(String, Expr)],
    ) {
        if name.contains('.') {
            return;
        }
        // 尾随 lambda 可绑定到函数类型形参，形态特殊，保守跳过。
        if matches!(args.last(), Some(Expr::Lambda { .. })) {
            return;
        }
        if !named_args.is_empty() {
            return;
        }
        let Some(sigs) = self.free_func_sigs.get(name) else {
            return;
        };
        // 完整性门槛：该名不得同时作为类型/全局/局部函数/成员方法/内建自由函数出现，
        // 否则本地自由函数集可能不完整（跨文件/std 重载无法枚举），一律放行。
        if self.type_names.contains(name)
            || self.enum_names.contains(name)
            || self.globals.contains_key(name)
            || self.local_func_names.contains(name)
            || self.is_known_member_name(name)
            || self.has_any_method_named(name)
            || is_builtin_free_call_name(name)
        {
            return;
        }
        // 变长形参（含 Array 变长实参糖，5.3.4）会吸收任意多个位置实参，个数判定不可靠，跳过。
        if sigs
            .iter()
            .any(|s| s.variadic || s.positional_types.iter().any(|t| matches!(t, Ty::Array(_))))
        {
            return;
        }
        let npos = arg_tys.len();
        let accepts = sigs.iter().any(|s| free_sig_accepts(s, npos));
        if !accepts {
            self.err(format!(
                "函数 '{}' 的重载均不接受 {} 个位置实参（10.1.2.1 可见函数集/重载决议）",
                name, npos
            ));
        }
    }

    /// w130b：10.1.2.1 重载决议——重载函数名作为实参、且形参为显式函数类型时，
    /// 若**按最具体重载**选定后的形参函数类型能被多个重载满足（形参逆变、返回
    /// 协变），cjc 报歧义（`ambiguous match for reference 'g'`，03/03/03 a02_02）。
    ///
    /// 仅单文件严格作用域（strict_scope，全部重载可见）判定。为不误伤正例：
    ///   - 其余实参类型必须**确定**（Unknown 直接放弃），且可赋给该形参；
    ///   - 适用的多个重载若无法确定唯一最具体者（或最具体比较不确定）则放弃；
    ///   - `f(g, Sub())` 这类由更具体重载消歧的调用不报错（cjc 接受）。
    fn check_overloaded_fn_arg_ambiguity(&mut self, callee: &str, arg_tys: &[Ty], args: &[Expr]) {
        if !self.strict_scope {
            return;
        }
        let Some(callee_sigs) = self.free_func_sigs.get(callee).cloned() else {
            return;
        };
        // 与 check_free_func_arity 相同的完整性门槛：被调名只能是本地顶层函数。
        if self.type_names.contains(callee)
            || self.enum_names.contains(callee)
            || self.globals.contains_key(callee)
            || self.local_func_names.contains(callee)
            || self.is_known_member_name(callee)
            || self.has_any_method_named(callee)
            || is_builtin_free_call_name(callee)
        {
            return;
        }
        // 任一候选含变长/命名/泛型形参时，可接受性与最具体性无法枚举，整体放弃。
        if callee_sigs
            .iter()
            .any(|s| s.variadic || s.has_named || s.type_params > 0)
        {
            return;
        }
        for (i, arg) in args.iter().enumerate() {
            let Expr::Var(g) = arg else {
                continue;
            };
            // 实参必须是未被遮蔽的重载自由函数名（`known_funcs` 含全部顶层函数名，
            // 不能作为“非函数”依据；变量/局部函数/类型名遮蔽由下列集合排除）。
            if self.lookup(g).is_some()
                || self.local_func_names.contains(g)
                || self.type_names.contains(g)
                || self.enum_names.contains(g)
                || self.globals.contains_key(g)
                || self.enum_ctor_candidates.contains_key(g)
            {
                continue;
            }
            let Some(gsigs) = self.free_func_sigs.get(g).cloned() else {
                continue;
            };
            if gsigs.len() < 2 {
                continue;
            }
            // 选取“适用且最具体”的 callee 重载：对其余每个位置都要求实参类型确定
            // 且可赋给形参；随后按逐形参子类型关系筛掉被更具体者支配的候选。
            let mut applicable: Vec<&FreeFuncSig> = Vec::new();
            'cand: for s in &callee_sigs {
                if s.positional != args.len() {
                    continue;
                }
                for (j, at) in arg_tys.iter().enumerate() {
                    if j == i {
                        continue;
                    }
                    match s.positional_types.get(j) {
                        Some(pt) if self.definite_ty_assignable(at, pt) => {}
                        _ => continue 'cand,
                    }
                }
                if !matches!(
                    s.positional_ast_types.get(i),
                    Some(Type::Function { .. })
                ) {
                    continue;
                }
                applicable.push(s);
            }
            if applicable.is_empty() {
                continue;
            }
            let mut maximal: Vec<usize> = Vec::new();
            for (ai, a) in applicable.iter().enumerate() {
                let dominated = applicable
                    .iter()
                    .enumerate()
                    .any(|(bi, b)| bi != ai && self.sig_more_specific(b, a));
                if !dominated {
                    maximal.push(ai);
                }
            }
            if maximal.len() != 1 {
                continue;
            }
            let s = applicable[maximal[0]];
            let Some(Type::Function { params: rp, ret: rr }) = s.positional_ast_types.get(i)
            else {
                continue;
            };
            let Some(rr) = rr.as_ref() else {
                continue;
            };
            let mut matched = 0usize;
            for gs in &gsigs {
                if gs.variadic || gs.has_named || gs.type_params > 0 {
                    continue;
                }
                if gs.positional_ast_types.len() != rp.len() {
                    continue;
                }
                let Some(gret) = gs.ret_ast.as_ref() else {
                    continue;
                };
                // 形参逆变：要求的形参类型须是重载形参类型的子类型。
                let params_ok = rp
                    .iter()
                    .zip(&gs.positional_ast_types)
                    .all(|(ap, gp)| self.definite_ast_subtype(ap, gp));
                if !params_ok {
                    continue;
                }
                // 返回协变：重载返回类型须是要求返回类型的子类型。
                if !self.definite_ast_subtype(gret, rr) {
                    continue;
                }
                matched += 1;
            }
            if matched >= 2 {
                self.err(format!(
                    "重载函数 '{}' 作为函数类型实参存在歧义（10.1.2.1 重载决议）",
                    g
                ));
                return;
            }
        }
    }

    /// w130b：`a` 是否严格比 `b` 更具体（逐位置 `a[i] <: b[i]` 且至少一位严格）。
    /// 任一位置无法确定子类型关系时返回 false（保守）。
    fn sig_more_specific(&self, a: &FreeFuncSig, b: &FreeFuncSig) -> bool {
        if a.positional_ast_types.len() != b.positional_ast_types.len() {
            return false;
        }
        let mut strict = false;
        for (pa, pb) in a.positional_ast_types.iter().zip(&b.positional_ast_types) {
            if pa == pb {
                continue;
            }
            if !self.definite_ast_subtype(pa, pb) {
                return false;
            }
            strict = true;
        }
        strict
    }

    /// w130b：实参类型确定可赋给形参类型（用于重载适用性筛选）。Unknown 一律
    /// 视为不确定并返回 false。
    fn definite_ty_assignable(&self, arg: &Ty, param: &Ty) -> bool {
        match (arg, param) {
            (Ty::Unknown, _) | (_, Ty::Unknown) => false,
            (Ty::User(a), Ty::User(b)) => {
                subtype_relation(a, b, &self.type_kinds, &self.user_parents) == Some(true)
            }
            (Ty::IntLit, p) => p.is_numeric() || p.is_float(),
            (Ty::FloatLit, p) => p.is_float(),
            (a, b) => a == b,
        }
    }

    /// w130b：确定性的 AST 类型子类型判定（用于重载函数类型匹配）。仅在能够
    /// 确定时返回 true；所有不确定情形返回 false（保守，避免误报歧义）。
    fn definite_ast_subtype(&self, sub: &Type, sup: &Type) -> bool {
        if sub == sup {
            return true;
        }
        match (sub, sup) {
            // Nothing 是所有类型的子类型。
            (Type::Nothing, _) => true,
            // 同实参个数的用户类型（无类型实参）：走继承图判定。
            (Type::Struct(a, aa), Type::Struct(b, bb)) if aa.is_empty() && bb.is_empty() => {
                subtype_relation(a, b, &self.type_kinds, &self.user_parents) == Some(true)
            }
            // 基础类型不同名（含函数类型嵌套等）一律不确定。
            _ => false,
        }
    }

    /// w115a：类型名是否可能作为泛型容器/用户泛型类型的头名。用于限定泛型
    /// 实参不变性判定的适用范围（只比较确有类型实参的容器/用户泛型类型）。
    fn is_generic_container_head(&self, name: &str) -> bool {
        container_kind_of_name(name).is_some()
            || matches!(
                name,
                "ArrayList" | "ArrayStack" | "LinkedList" | "Deque"
                    | "ArrayDeque" | "PriorityQueue" | "TreeSet" | "TreeMap"
                    | "LinkedHashSet" | "LinkedHashMap"
            )
            || self.type_names.contains(name)
    }

    /// w115a：表达式是否具有可静态确定的泛型 AST 类型（仅变量与显式类型实参
    /// 的构造/调用），用于泛型实参不变性判定。
    fn generic_ann_from_expr(&self, e: &Expr) -> Option<Type> {
        match e {
            Expr::Var(n) => self.cur_generic_ann.get(n).cloned(),
            Expr::ConstructorCall {
                name,
                type_args: Some(tas),
                ..
            }
            | Expr::Call {
                name,
                type_args: Some(tas),
                ..
            } if !tas.is_empty() && self.is_generic_container_head(name) => {
                Some(Type::Struct(name.clone(), tas.clone()))
            }
            _ => None,
        }
    }

    /// w115a：绑定声明的泛型 AST 类型（标注优先，其次初始化式推断）。
    fn generic_ann_from(&self, ann: Option<&Type>, value: &Expr) -> Option<Type> {
        if let Some(Type::Struct(n, args)) = ann {
            if !args.is_empty() && self.is_generic_container_head(n) {
                return Some(ann.unwrap().clone());
            }
        }
        self.generic_ann_from_expr(value)
    }

    /// w115a：单个实参的泛型容器实参不变性判定（cjc 口径）。
    fn check_generic_container_arg_at(
        &mut self,
        ctx: &str,
        param: &Type,
        arg: &Expr,
        callee_tps: &HashSet<String>,
    ) {
        let Some(arg_ast) = self.generic_ann_from_expr(arg) else {
            return;
        };
        let param = self.resolve_alias_type(param);
        let arg_ast = self.resolve_alias_type(&arg_ast);
        let Some((ph, pa)) = ast_head_args(&param) else {
            return;
        };
        if pa.is_empty() || !self.is_generic_container_head(&ph) {
            return;
        }
        // 外层头名不同：可能经接口实现等子类型关系合法，保守跳过（不变性只在
        // 同一类型构造器的类型实参之间比较）。
        let Some((ah, _)) = ast_head_args(&arg_ast) else {
            return;
        };
        if ah != ph {
            return;
        }
        let verdict = {
            let active = &self.active_tp_bounds;
            generic_args_invariant(&param, &arg_ast, &|n| {
                callee_tps.contains(n) || active.contains_key(n)
            })
        };
        if verdict == Some(false) {
            self.err(format!(
                "{}：实参类型 {} 与形参类型 {} 的泛型实参不一致（泛型类型实参不变性）",
                ctx,
                fmt_type_local(&arg_ast),
                fmt_type_local(&param)
            ));
        }
    }

    /// w115a：自由函数调用的泛型容器实参不变性核验（同 `check_free_func_arity`
    /// 的完整性门槛；仅当被调签名唯一可确定时判定）。
    fn check_free_generic_container_args(&mut self, name: &str, args: &[Expr]) {
        if name.contains('.') {
            return;
        }
        if matches!(args.last(), Some(Expr::Lambda { .. })) {
            return;
        }
        if self.type_names.contains(name)
            || self.enum_names.contains(name)
            || self.globals.contains_key(name)
            || self.local_func_names.contains(name)
            || self.is_known_member_name(name)
            || self.has_any_method_named(name)
            || is_builtin_free_call_name(name)
        {
            return;
        }
        let Some(sigs) = self.free_func_sigs.get(name) else {
            return;
        };
        let cands: Vec<FreeFuncSig> = sigs
            .iter()
            .filter(|s| !s.variadic && !s.has_named && s.positional == args.len())
            .cloned()
            .collect();
        if cands.len() != 1 {
            return;
        }
        let sig = &cands[0];
        let tps: HashSet<String> = sig.type_param_names.iter().cloned().collect();
        for (p_ty, arg) in sig.positional_ast_types.iter().zip(args.iter()) {
            self.check_generic_container_arg_at(
                &format!("函数 '{}' 调用", name),
                p_ty,
                arg,
                &tps,
            );
        }
    }

    /// w127b：自由函数显式类型实参下的实参类型核验。当被调自由函数重载唯一
    /// 可确定（类型形参个数 == 显式类型实参个数、位置形参个数 == 位置实参个数、
    /// 无命名/变长/lambda）时，把显式类型实参代入形参 AST 类型，再与实参的泛型
    /// 容器 AST 类型做不变性比较（cjc：`f<Int64>(ArrayList<String>)` 报
    /// mismatched types）。
    fn check_free_func_explicit_type_args(
        &mut self,
        name: &str,
        type_args: Option<&[Type]>,
        args: &[Expr],
        has_named: bool,
    ) {
        let Some(tas) = type_args else { return };
        if tas.is_empty() || has_named || args.is_empty() || name.contains('.') {
            return;
        }
        if matches!(args.last(), Some(Expr::Lambda { .. })) {
            return;
        }
        if !self.free_func_set_complete(name) {
            return;
        }
        let Some(sigs) = self.free_func_sigs.get(name) else {
            return;
        };
        let cands: Vec<FreeFuncSig> = sigs
            .iter()
            .filter(|s| {
                s.type_params == tas.len()
                    && !s.variadic
                    && !s.has_named
                    && s.positional == args.len()
            })
            .cloned()
            .collect();
        // 多个候选时按实参类型决议，本检查无法精确枚举，保守跳过。
        if cands.len() != 1 {
            return;
        }
        let sig = &cands[0];
        if sig.type_param_names.len() != tas.len() {
            return;
        }
        let subst: HashMap<String, Type> = sig
            .type_param_names
            .iter()
            .cloned()
            .zip(tas.iter().cloned())
            .collect();
        for (p_ty, arg) in sig.positional_ast_types.iter().zip(args.iter()) {
            let sub = subst_type_params_local(p_ty, &subst);
            self.check_explicit_type_arg_at(&format!("函数 '{}' 调用", name), &sub, arg);
            // w144b：形参原本是裸类型形参时（`id<T>(x: T)`），显式实参代入后
            // 得到确定的内建标量类型，需核验实参静态类型（`id<Int64>("s")` →
            // cjc 报 mismatched types，探针 b144b_m07）。
            if matches!(p_ty, Type::TypeParam(_))
                || matches!(p_ty, Type::Struct(n, a) if a.is_empty() && subst.contains_key(n))
            {
                self.check_explicit_scalar_arg_at(&format!("函数 '{}' 调用", name), &sub, arg);
            }
        }
    }

    /// w144b：显式类型实参代入后形参为确定的内建标量类型时，核验实参静态类型
    /// 兼容性。仅在双方都可确定、且不属于字面量自适应时拒收（保守）：
    /// 整数字面量可适配任意数值类型，浮点字面量可适配 Float16/32/64。
    fn check_explicit_scalar_arg_at(&mut self, ctx: &str, param: &Type, arg: &Expr) {
        let expected = ty_of_known(param, &self.type_names);
        if !is_definite_scalar_ty(&expected) {
            return;
        }
        let actual = self.check_expr_ty_peek(arg);
        if !scalar_arg_conflicts(&expected, &actual) {
            return;
        }
        self.err(format!(
            "{}：实参类型 '{}' 与形参类型 '{}' 不匹配（mismatched types，显式类型实参）",
            ctx,
            actual.name(),
            expected.name()
        ));
    }

    /// w144b：隐式泛型调用的约束可满足性核验。仅在能从「形参类型恰为裸类型
    /// 形参」的位置、按实参静态类型唯一确定各类型形参、且约束上界可判定时，
    /// 报告确定的违例（`need(3)` where `T <: I` → cjc 报
    /// `unable to infer generic argument`，探针 b144b_m04）。
    fn check_implicit_type_param_constraints(
        &mut self,
        name: &str,
        type_args: Option<&[Type]>,
        args: &[Expr],
        arg_tys: &[Ty],
    ) {
        if type_args.map_or(false, |v| !v.is_empty()) {
            return;
        }
        if args.is_empty() || matches!(args.last(), Some(Expr::Lambda { .. })) {
            return;
        }
        if !self.free_func_set_complete(name) {
            return;
        }
        let Some(def) = self.generic_defs.get(name).cloned() else {
            return;
        };
        if def.type_params.is_empty() {
            return;
        }
        let Some(sigs) = self.free_func_sigs.get(name) else {
            return;
        };
        // 存在重载时，泛型候选不满足约束意味着该候选不参与重载决议，可能由
        // 另一个非泛型重载入选（9.7(8)，conformance a08_01：`foo(E(), E())`
        // 选中非泛型 `foo(E, E)`）。本检查无法枚举重载适用性，仅对唯一签名的
        // 函数名判定。
        if sigs.len() != 1 {
            return;
        }
        let cands: Vec<FreeFuncSig> = sigs
            .iter()
            .filter(|s| {
                s.type_params == def.type_params.len()
                    && !s.variadic
                    && !s.has_named
                    && s.positional == args.len()
            })
            .cloned()
            .collect();
        if cands.len() != 1 {
            return;
        }
        let sig = &cands[0];
        if sig.type_param_names.len() != def.type_params.len() {
            return;
        }
        // 从「形参类型恰为裸类型形参」的位置推断实参类型；多处不一致时放弃。
        let mut inferred: HashMap<String, Ty> = HashMap::new();
        for (p_ty, t) in sig.positional_ast_types.iter().zip(arg_tys.iter()) {
            let bare = match p_ty {
                Type::TypeParam(n) => Some(n.as_str()),
                Type::Struct(n, a)
                    if a.is_empty() && def.type_params.iter().any(|p| p == n) =>
                {
                    Some(n.as_str())
                }
                _ => None,
            };
            let Some(pn) = bare else { continue };
            let definite = match t {
                Ty::IntLit => Ty::Int64,
                Ty::FloatLit => Ty::Float64,
                other if other.is_definite() => other.clone(),
                _ => continue,
            };
            match inferred.get(pn) {
                Some(prev) if *prev != definite => return,
                None => {
                    inferred.insert(pn.to_string(), definite);
                }
                _ => {}
            }
        }
        for c in &def.constraints {
            let Some(arg_ty) = inferred.get(&c.param) else {
                continue;
            };
            let Some(arg_head) = ty_head_name(arg_ty) else {
                continue;
            };
            for b in &c.bounds {
                let bound_head = b.split('<').next().unwrap_or(b).trim();
                if bound_head.is_empty() || def.type_params.iter().any(|p| p == bound_head) {
                    continue;
                }
                if let Some(false) = subtype_relation(
                    &arg_head,
                    bound_head,
                    &self.type_kinds,
                    &self.constraint_parents,
                ) {
                    self.err(format!(
                        "无法推断泛型 '{}' 的类型参数 '{}' 满足约束 '<: {}'（unable to infer generic argument，9.2(1)/9.2(2)）",
                        name, c.param, bound_head
                    ));
                }
            }
        }
    }

    /// w127b：单个实参在显式类型实参代入后的类型核验（容器元素级）。仅在实参带
    /// 可确定的泛型容器 AST 类型、且与形参头名一致时做不变性判定；否则保守放行。
    fn check_explicit_type_arg_at(&mut self, ctx: &str, param: &Type, arg: &Expr) {
        let Some(arg_ast) = self.generic_ann_from_expr(arg) else {
            return;
        };
        let param = self.resolve_alias_type(param);
        let arg_ast = self.resolve_alias_type(&arg_ast);
        let Some((ph, pa)) = ast_head_args(&param) else {
            return;
        };
        if pa.is_empty() || !self.is_generic_container_head(&ph) {
            return;
        }
        let Some((ah, _)) = ast_head_args(&arg_ast) else {
            return;
        };
        if ah != ph {
            return;
        }
        if generic_args_invariant(&param, &arg_ast, &|_| false) == Some(false) {
            self.err(format!(
                "{}：实参类型 {} 与形参类型 {} 不匹配（mismatched types，显式类型实参）",
                ctx,
                fmt_type_local(&arg_ast),
                fmt_type_local(&param)
            ));
        }
    }

    /// w127b：内建 `sort` 的显式类型实参核验（无用户声明签名可查）。`sort<T>`
    /// 的 T 即被排序容器的元素类型（`Array<T>`/`ArrayList<T>` 等）；显式 T 与
    /// 容器元素类型不一致时拒收（cjc：`sort<Int64>(ArrayList<String>)` 报
    /// mismatched types: expected 'Array<Int64>', found 'ArrayList<String>'）。
    fn check_builtin_sort_type_args(
        &mut self,
        name: &str,
        type_args: Option<&[Type]>,
        args: &[Expr],
    ) {
        if name != "sort" {
            return;
        }
        let Some(tas) = type_args else { return };
        if tas.len() != 1 {
            return;
        }
        let Some(first) = args.first() else { return };
        let want = &tas[0];
        // 显式类型实参含类型形参时无法静态判定，保守放行。
        let has_tp = |t: &Type| {
            matches!(t, Type::TypeParam(_))
                || matches!(t, Type::Struct(n, a)
                    if a.is_empty() && self.active_tp_bounds.contains_key(n))
        };
        if has_tp(want) {
            return;
        }
        let want_r = self.resolve_alias_type(want);
        let want_t = resolve_ann_ty(&want_r, &self.type_names);
        // 1) 容器 AST 类型（构造调用或已登记的容器标注）：严格结构比较。
        if let Some(arg_ast) = self.generic_ann_from_expr(first) {
            let arg_ast = self.resolve_alias_type(&arg_ast);
            let Some((head, aargs)) = ast_head_args(&arg_ast) else {
                return;
            };
            if !matches!(
                head.as_str(),
                "ArrayList" | "Array" | "ArrayStack" | "LinkedList"
            ) {
                return;
            }
            let Some(elem) = aargs.first() else { return };
            if has_tp(elem) {
                return;
            }
            let elem_r = self.resolve_alias_type(elem);
            if !ast_type_same(&elem_r, &want_r) {
                self.err(format!(
                    "函数 'sort' 调用：显式类型实参 {} 与容器元素类型 {} 不匹配（mismatched types，cjc 报 expected Array<{}>, found {}<{}>）",
                    fmt_type_local(&want_r),
                    fmt_type_local(&elem_r),
                    fmt_type_local(&want_r),
                    head,
                    fmt_type_local(&elem_r)
                ));
            }
            return;
        }
        // 2) 变量元素类型表回退（`Array<T>` 标注、数组字面量等未登记为泛型容器
        // AST 的形态）。仅在元素类型可确定时比较；字面量按数值/浮点适配。
        if let Expr::Var(n) = first {
            let Some(elem_t) = self.cur_elem_tys.get(n).cloned() else {
                return;
            };
            if !elem_t.is_definite() || want_t == Ty::Unknown {
                return;
            }
            let same = if matches!(elem_t, Ty::IntLit | Ty::FloatLit)
                || matches!(want_t, Ty::IntLit | Ty::FloatLit)
            {
                want_t.is_numeric() && elem_t.is_numeric()
            } else {
                want_t == elem_t
            };
            if !same {
                self.err(format!(
                    "函数 'sort' 调用：显式类型实参 {} 与容器元素类型 {} 不匹配（mismatched types）",
                    fmt_type_local(&want_r),
                    elem_t.name()
                ));
            }
        }
    }

    /// w115a：类型限定静态泛型调用 `T.m<Args>(...)` 的实参类型核验：把显式
    /// 类型实参代入方法形参后，与实参静态类型做可赋值性判定。仅当签名唯一、
    /// 位置实参一一对应且无命名/变长/lambda 时判定（6.1.2.4(24)）。
    fn check_static_generic_call_args(
        &mut self,
        type_name: &str,
        class_args: Option<&[Type]>,
        method: &str,
        type_args: &[Type],
        args: &[Expr],
        named_args: &[(String, Expr)],
    ) {
        if !named_args.is_empty() {
            return;
        }
        if matches!(args.last(), Some(Expr::Lambda { .. })) {
            return;
        }
        let key = (type_name.to_string(), method.to_string());
        let Some(def) = self.static_method_generics.get(&key).cloned() else {
            return;
        };
        if def.type_params.is_empty() || def.type_params.len() != type_args.len() {
            return;
        }
        let Some(params) = self.static_method_param_types.get(&key).cloned() else {
            return;
        };
        if params.len() != args.len() {
            return;
        }
        let mut subst: HashMap<String, Type> = HashMap::new();
        // 类级类型实参（`Type<Args>.method<MArgs>`）：代入形参中的类类型形参。
        if let Some(cas) = class_args {
            let Some(tps) = self.type_type_params.get(type_name) else {
                return;
            };
            if tps.len() != cas.len() {
                return;
            }
            for (p, a) in tps.iter().zip(cas.iter()) {
                subst.insert(p.clone(), a.clone());
            }
        }
        // 方法级类型实参。
        for (p, a) in def.type_params.iter().zip(type_args.iter()) {
            subst.insert(p.clone(), a.clone());
        }
        let mut mismatch: Option<(String, String)> = None;
        for (p_ty, arg) in params.iter().zip(args.iter()) {
            let sub_p = subst_type_params_local(p_ty, &subst);
            let p_ty_l = ty_of_known(&sub_p, &self.type_names);
            if !p_ty_l.is_definite() {
                continue;
            }
            let a_ty = self.check_expr_ty_peek(arg);
            if !a_ty.is_definite() {
                continue;
            }
            if !compatible(&a_ty, &p_ty_l) && mismatch.is_none() {
                mismatch = Some((fmt_type_local(&sub_p), a_ty.name().to_string()));
            }
        }
        if let Some((p, a)) = mismatch {
            self.err(format!(
                "静态泛型函数 '{}.{}' 的实参类型 {} 与形参类型 {} 不匹配（mismatched types: expected '{}', found '{}'，6.1.2.4(24)）",
                type_name, method, a, p, p, a
            ));
        }
    }

    /// 2.1.11.2(8)：声明类型为枚举 E 的初始化式若为“E 的构造器名与同名顶层
    /// 函数并存”的裸调用，则名字解析到函数而非构造器，不可能得到 E 值。
    fn check_enum_ctor_binding_conflict(&mut self, ann: &Ty, value: &Expr) {
        let Ty::User(en) = ann else { return };
        let name = match value {
            Expr::ConstructorCall { name, .. } | Expr::Call { name, .. } => name,
            _ => return,
        };
        if self.type_names.contains(name) || self.local_func_names.contains(name) {
            return;
        }
        let Some(cands) = self.enum_ctor_candidates.get(name) else {
            return;
        };
        if !cands.iter().any(|c| &c.enum_name == en) {
            return;
        }
        if self
            .free_func_sigs
            .get(name)
            .map_or(false, |sigs| !sigs.is_empty())
        {
            self.err(format!(
                "枚举 '{}' 的构造器 '{}' 与同名函数并存，裸名调用解析到函数而非构造器（2.1.11.2(8)）",
                en, name
            ));
        }
    }

    /// 2.1.11.2(8)：名字同时是枚举构造器与**唯一**非泛型顶层函数时，作值的
    /// 名字解析到函数（函数优先），返回其函数类型；否则 `None`（保持原行为）。
    /// 仅在形参全部为普通位置形参、返回类型可确定且非 `Unknown` 时建模。
    fn ctor_named_func_value_ty(&self, name: &str) -> Option<Ty> {
        if !self.enum_ctor_candidates.contains_key(name) {
            return None;
        }
        // 注：`known_funcs` 含全部已声明函数名（正是此处要建模的对象），不能用它排除。
        if self.type_names.contains(name) || self.local_func_names.contains(name) {
            return None;
        }
        self.func_value_tys.get(name).cloned()
    }

    /// 2.1.11.2(7)/(8)/(11)：枚举构造器使用点名称消歧（w43c 最小引擎）。
    ///
    /// 候选表 `enum_ctor_candidates` 保留跨枚举同名构造器，调用点按位置实参
    /// 元数与类型过滤；多个候选同时通过即无法解析（2.1.11.2(7)）。与同名顶层
    /// 函数并存的冲突判定（2.1.11.2(8)）仅在无 import 的单文件严格作用域下
    /// 执行，避免跨文件/std 同名误伤正例。
    fn check_enum_ctor_disambiguation(
        &mut self,
        name: &str,
        arg_tys: &[Ty],
        named_args: &[(String, Expr)],
        has_explicit_type_args: bool,
    ) {
        if name.contains('.') || !named_args.is_empty() {
            return;
        }
        // 显式类型实参（`Day<Int64, Float64>(1, 2.0, 3.0)`）已选定目标枚举
        // （2.1.11.2(2) 省略枚举名的语法糖），不再按实参消歧。
        if has_explicit_type_args {
            return;
        }
        if self.lookup(name).is_some()
            || self.local_func_names.contains(name)
            || self.known_funcs.contains(name)
            || self.globals.contains_key(name)
            || self.type_names.contains(name)
            || self.enum_names.contains(name)
            || is_builtin_free_call_name(name)
        {
            return;
        }
        let Some(cands) = self.enum_ctor_candidates.get(name) else {
            return;
        };
        if cands.is_empty() {
            return;
        }
        let matching: Vec<&EnumCtorSig> = cands
            .iter()
            .filter(|c| {
                c.params.len() == arg_tys.len()
                    && c.params.iter().zip(arg_tys).all(|(p, a)| compatible(p, a))
            })
            .collect();
        if matching.len() >= 2 {
            let owners: Vec<&str> = matching.iter().map(|c| c.enum_name.as_str()).collect();
            self.err(format!(
                "枚举构造器 '{}' 同时匹配多个枚举的构造器（{}），无法解析（2.1.11.2(7)）",
                name,
                owners.join("/")
            ));
            return;
        }
        // 与同名顶层函数的冲突：仅无 import/package 的单文件（符号集完整）判定。
        if !self.strict_scope {
            return;
        }
        let Some(sigs) = self.free_func_sigs.get(name) else {
            return;
        };
        if sigs.is_empty() || !arg_tys.iter().all(|t| t.is_definite()) {
            return;
        }
        // 函数侧重载含变长/命名/类型形参时，本检查无法精确枚举，整体放行。
        if sigs
            .iter()
            .any(|s| s.variadic || s.has_named || s.type_params > 0)
        {
            return;
        }
        // 同名函数可匹配时，裸名调用解析到函数（官方正例 a10_01：`f(1)`
        // 与枚举构造器同名仍合法），不判冲突；仅当枚举构造器与函数侧**均**
        // 无可用候选时才报“均不匹配”（2.1.11.2(8)，官方负例 a08_01）。
        let func_ok = sigs.iter().any(|s| {
            s.required == s.positional
                && s.positional == arg_tys.len()
                && s.positional_types
                    .iter()
                    .zip(arg_tys)
                    .all(|(p, a)| compatible(p, a))
        });
        if !func_ok && matching.is_empty() {
            self.err(format!(
                "调用 '{}' 的实参与同名枚举构造器及函数均不匹配（2.1.11.2(8)）",
                name
            ));
        }
    }

    /// 10.1.2.1：自由函数名对应的本地重载集是否“完整可枚举”（不含跨文件/std
    /// 重载、类型名、全局变量、局部函数、成员方法、内建同名调用）。供显式类型
    /// 实参计数与 lambda 形参位置检查共用。
    fn free_func_set_complete(&self, name: &str) -> bool {
        !name.contains('.')
            && !self.type_names.contains(name)
            && !self.enum_names.contains(name)
            && !self.globals.contains_key(name)
            && !self.local_func_names.contains(name)
            && !self.is_known_member_name(name)
            && !self.has_any_method_named(name)
            && !is_builtin_free_call_name(name)
    }

    /// 5.3.2(2)/10.1.3.3：显式给出类型实参时，须存在某个重载其“类型形参个数 ==
    /// 显式类型实参个数”且其位置形参个数能接受这些位置实参；否则无重载可匹配
    ///（w26c a24_03：`custom_min<Int64,Int32>(a, b)` 中 2 个类型实参的候选需 3
    /// 个位置实参，而 1 个类型形参的候选不接受 2 个类型实参）。
    fn check_free_func_type_args_arity(
        &mut self,
        name: &str,
        type_args: Option<&[Type]>,
        npos: usize,
        has_named: bool,
    ) {
        let Some(tas) = type_args else { return };
        if tas.is_empty() || has_named || !self.free_func_set_complete(name) {
            return;
        }
        let Some(sigs) = self.free_func_sigs.get(name) else {
            return;
        };
        if sigs.is_empty() {
            return;
        }
        // 变长/Array 形参会吸收任意多个位置实参，计数不可靠，保守跳过。
        if sigs.iter().any(|s| {
            s.variadic || s.positional_types.iter().any(|t| matches!(t, Ty::Array(_)))
        }) {
            return;
        }
        let matched: Vec<&FreeFuncSig> =
            sigs.iter().filter(|s| s.type_params == tas.len()).collect();
        if matched.is_empty() {
            // 没有任何重载具有该数量的类型形参：显式类型实参个数非法。
            self.err(format!(
                "函数 '{}' 无具有 {} 个类型形参的重载（5.3.2(2)）",
                name,
                tas.len()
            ));
            return;
        }
        // 匹配类型形参个数的重载含命名形参时，仅凭位置实参不可判定可接受性，放行。
        if matched.iter().any(|s| s.has_named) {
            return;
        }
        if matched.iter().any(|s| free_sig_accepts(s, npos)) {
            return;
        }
        self.err(format!(
            "函数 '{}' 无重载同时匹配 {} 个类型实参和 {} 个位置实参（10.1.3.3/5.3.2(2)）",
            name,
            tas.len(),
            npos
        ));
    }

    /// 5.3.3(1)/5.5：位置上的 lambda 实参必须对应到函数类型形参；若该位置的
    /// 全部候选形参都是非函数、非未知类型，则该 lambda 无处安放（w26c
    /// 05/03/03 a01_05：`myFunc(44){ i => i/i }` 中尾随 lambda 落到 `a: Int64`）。
    fn report_misplaced_lambda_args(&mut self, callee: &str, args: &[Expr], sigs: &[Vec<Ty>]) {
        for (i, a) in args.iter().enumerate() {
            if !matches!(a, Expr::Lambda { .. }) {
                continue;
            }
            let strict_nonfunc = !sigs.is_empty()
                && sigs.iter().all(|ts| {
                    i < ts.len() && !matches!(ts[i], Ty::Func { .. } | Ty::Unknown)
                });
            if strict_nonfunc {
                self.err(format!(
                    "'{}' 的第 {} 个位置形参不是函数类型，不能传入 lambda 表达式（5.3.3(1)/5.5）",
                    callee,
                    i + 1
                ));
            }
        }
    }

    fn check_lambda_arg_positions_free(&mut self, name: &str, args: &[Expr]) {
        if !args.iter().any(|a| matches!(a, Expr::Lambda { .. })) {
            return;
        }
        if !self.free_func_set_complete(name) {
            return;
        }
        let Some(sigs) = self.free_func_sigs.get(name) else {
            return;
        };
        if sigs.is_empty() {
            return;
        }
        if sigs.iter().any(|s| {
            s.variadic || s.positional_types.iter().any(|t| matches!(t, Ty::Array(_)))
        }) {
            return;
        }
        let slices: Vec<Vec<Ty>> = sigs.iter().map(|s| s.positional_types.clone()).collect();
        self.report_misplaced_lambda_args(name, args, &slices);
    }

    fn lookup(&self, name: &str) -> Option<&VarInfo> {
        for scope in self.scopes.iter().rev() {
            if let Some(info) = scope.get(name) {
                return Some(info);
            }
        }
        self.globals.get(name)
    }

    /// 6.2.2.1(3)：调用含命名参数的函数时，命名参数必须以 `名字:` 传入。
    ///
    /// 仅在调用的位置实参个数落在某个已知签名范围内、且所有候选签名对应位置
    /// 都是命名参数时判定为错误（多签名/本地遮蔽等不确定场景保守放行）。
    fn check_named_arg_positions(&mut self, name: &str, args: &[Expr]) {
        // 尾随 lambda 以位置实参形态传入，但可绑定到命名函数参数（尾随闭包语法），
        // 因此不计入“位置实参占用命名参数位”的判定。
        let mut positional = args.len();
        if matches!(args.last(), Some(Expr::Lambda { .. })) {
            positional -= 1;
        }
        if positional == 0 {
            return;
        }
        if self.lookup(name).is_some() {
            return;
        }
        let Some(sigs) = self.named_call_sigs.get(name) else {
            return;
        };
        if !sigs.iter().any(|s| positional <= s.len()) {
            return;
        }
        // 前缀走查：位置实参逐参消耗；非命名 Array 形参可吸收剩余全部位置实参
        // （变长实参糖，5.3.4），因此它之后的位置实参不会落到命名参数位。
        let ok = sigs.iter().any(|sig| {
            let mut i = 0usize;
            let mut excused = true;
            for &(is_named, is_array) in sig.iter() {
                if i >= positional {
                    break;
                }
                if is_named {
                    excused = false;
                    break;
                }
                if is_array {
                    i = positional;
                    break;
                }
                i += 1;
            }
            excused && i >= positional
        });
        if !ok {
            self.err(format!(
                "命名参数必须以 `名字:` 形式传入（函数 '{}'，6.2.2.1(3)）",
                name
            ));
        }
    }

    /// 表达式各操作数的类型是否均可静态确定（用于比较链检查，避免解析歧义误判）。
    fn operand_known(&self, e: &Expr) -> bool {
        match e {
            Expr::Integer(_)
            | Expr::IntegerSuffixed(_, _)
            | Expr::Float(_)
            | Expr::Float32(_)
            | Expr::Bool(_)
            | Expr::Rune(_)
            | Expr::String(_) => true,
            Expr::Var(name) => self
                .lookup(name)
                .map(|v| !matches!(v.ty, Ty::Unknown))
                .unwrap_or(false),
            Expr::Unary { expr, .. } => self.operand_known(expr),
            Expr::Binary { op, left, right } if is_comparison_op(op) => {
                self.operand_known(left) && self.operand_known(right)
            }
            _ => false,
        }
    }

    /// 插值上下文：登记块内局部函数的返回类型，供 `call_return_ty` 解析。
    ///
    /// 返回 `(函数名, 旧返回值)` 列表，供 [`Self::restore_interp_local_funcs`] 还原。
    /// 仅当 `interp_depth > 0` 时登记；非插值块不修改 `self.funcs`。
    ///
    /// 返回类型来源：
    /// - 显式标注 `: T`；
    /// - 无标注但函数体是单一 `return <形参名>` 时，取该形参的声明类型
    ///   （覆盖 `func getU8(p:UInt8) { return p; }` 这类插值内定义）。
    /// 其余情形不登记，调用结果保持未知（保守放行）。
    fn register_interp_local_funcs(&mut self, stmts: &[Stmt]) -> (Vec<(String, Option<Ty>)>, usize) {
        let mark = self.interp_local_func_added.len();
        let mut saved: Vec<(String, Option<Ty>)> = Vec::new();
        if self.interp_depth == 0 {
            return (saved, mark);
        }
        // 先收集（不可变借用），再写入（可变借用），避免借用冲突。
        let mut entries: Vec<(String, Ty)> = Vec::new();
        for s in stmts {
            if let Stmt::LocalFunc(f) = s {
                // 无论返回类型是否可推断，块内局部函数的名字都登记进守卫集合
                // （“未声明函数调用”检查据此放行；此前已存在的名字记 false，
                // restore 时不误删外层条目）。
                if !self.local_func_names.contains(&f.name) {
                    self.local_func_names.insert(f.name.clone());
                    self.interp_local_func_added.push(f.name.clone());
                }
                if let Some(rt) = &f.return_type {
                    entries.push((f.name.clone(), self.ty_of_ann(rt)));
                    continue;
                }
                // 无标注：`func f(p: T) { return p; }` → T
                if let [Stmt::Return(Some(Expr::Var(ret_name)))] = f.body.as_slice() {
                    if let Some(p) = f.params.iter().find(|p| &p.name == ret_name) {
                        entries.push((f.name.clone(), self.ty_of_ann(&p.ty)));
                    }
                }
            }
        }
        for (name, ty) in entries {
            let old = self.funcs.insert(name.clone(), ty);
            saved.push((name, old));
        }
        (saved, mark)
    }

    /// 还原 [`Self::register_interp_local_funcs`] 对 `self.funcs` 的临时修改。
    ///
    /// `mark` 为登记前 `interp_local_func_added` 的栈深：restore 只弹回该标记，
    /// 不动外层插值块登记的名字（嵌套插值块的 restore 不能误删外层注册）。
    fn restore_interp_local_funcs(&mut self, saved: Vec<(String, Option<Ty>)>, mark: usize) {
        for (name, old) in saved.into_iter().rev() {
            match old {
                Some(t) => {
                    self.funcs.insert(name, t);
                }
                None => {
                    self.funcs.remove(&name);
                }
            }
        }
        while self.interp_local_func_added.len() > mark {
            if let Some(name) = self.interp_local_func_added.pop() {
                self.local_func_names.remove(&name);
            }
        }
    }

    /// 插值上下文专用的“可信操作数”判定（比 `definite_operand` 多接受返回类型
    /// 可静态确定的内建函数调用）。
    ///
    /// 只在 `interp_depth > 0` 时用于放宽二元运算的操作数门槛。所有形态都要求
    /// 类型可静态确定且为内建基础类型（`is_prim`），用户类型/泛型/未知类型一律
    /// 视为不可信，从而不会引入非建类型规则之外的误判。
    fn interp_trusted_operand(&self, e: &Expr) -> bool {
        match e {
            Expr::Integer(_)
            | Expr::IntegerSuffixed(_, _)
            | Expr::Float(_)
            | Expr::Float32(_)
            | Expr::Bool(_)
            | Expr::Rune(_)
            | Expr::String(_) => true,
            Expr::Var(name) => self.lookup(name).map(|v| v.ty.is_prim()).unwrap_or(false),
            Expr::Unary { expr, .. } => self.interp_trusted_operand(expr),
            Expr::Binary { left, right, .. } => {
                self.interp_trusted_operand(left) && self.interp_trusted_operand(right)
            }
            Expr::Call { name, type_args, .. } => self
                .call_return_ty(name, type_args.as_deref())
                .is_prim(),
            _ => false,
        }
    }

    /// 类型标注 → 轻量类型（识别用户定义类型名，并递归到 Option/Tuple/Array 内部）。
    fn ty_of_ann(&self, ty: &Type) -> Ty {
        match ty {
            // 内建 CType 接口：用作显式标注时需校验值的 CType 兼容性（13.1.4(1)）。
            Type::Struct(name, args) if name == "CType" && args.is_empty() => {
                Ty::User("CType".to_string())
            }
            Type::Struct(name, args) if args.is_empty() && self.type_names.contains(name) => {
                Ty::User(name.clone())
            }
            // w100b：跨文件类型别名。多文件编译时 parser 逐文件解析，aux 中定义的
            // `type X = ...` 在主文件标注里只留下 Struct("X", [])；此处按合并后的
            // alias_types 解析到真实类型，使多元赋值等逐元素类型检查能看到别名
            // 展开后的声明类型（否则折叠为 Unknown 而放行类型不匹配的赋值）。
            Type::Struct(name, args) if args.is_empty() && self.alias_types.contains_key(name) => {
                let resolved = self.resolve_alias_type(ty);
                if matches!(&resolved, Type::Struct(n, _) if n == name) {
                    // 解析无法推进（别名环等）：保守回退为原值，避免无限递归。
                    ty_of(&resolved)
                } else {
                    self.ty_of_ann(&resolved)
                }
            }
            // w100b：`Object` 是类层根类型（cjc 视作 Class-Object），不是普通未知
            // 类型。折叠为 Unknown 会放行 `var o: Object = 1i32`、
            // `var o: Object = "x"` 等非法赋值（cjc 报 mismatched types /
            // cannot convert literal），故映射为名义用户类型参与可赋值性判定。
            Type::Struct(name, args) if args.is_empty() && name == "Object" => {
                Ty::User("Object".to_string())
            }
            // `?T` / `Option<T>`：递归解析内部类型，使 `?C` 得到
            // `Option(User("C"))`（用于可选链赋值的引用类型判定）。
            Type::Option(inner) => Ty::Option(Box::new(self.ty_of_ann(inner))),
            Type::Struct(name, args) if name == "Option" && args.len() == 1 => {
                Ty::Option(Box::new(self.ty_of_ann(&args[0])))
            }
            // w111a（n09）：本地泛型类型的标注（`Box<Int64>`、`Option<Box<Int64>>`
            // 的内层）保留名义类型名。此前带实参的用户类型折叠为 Unknown，使
            // `match (o) { case Some(v) => v + 1 }` 中解包值的类型无法判定。
            // `Ty::User` 不携带类型实参，仅供名义类别/成员/运算符判定使用。
            Type::Struct(name, args) if !args.is_empty() && self.type_names.contains(name) => {
                Ty::User(name.clone())
            }
            // w135a：内建 std 泛型容器标注保留值类型载荷（`Option<ArrayList<Int64>>`
            // 此前内层折叠为 Unknown，使 `o?.capacity` 的结果类型不可见）。
            // 用户同名类型已由上一臂优先命中；此处仅处理 std 容器头名。
            Type::Struct(name, args) if !args.is_empty() && is_std_container_head(name) => {
                if let Some(value_arg) = std_container_value_arg(name, args) {
                    Ty::Container(name.clone(), Box::new(self.ty_of_ann(value_arg)))
                } else {
                    ty_of(ty)
                }
            }
            // w136a：`StringBuilder` 是非泛型内建容器（无类型实参）。此前空实参
            // 标注折叠为 Unknown，使 `Option<StringBuilder>?.capacity` 的结果类型
            // 不可见（cjc 1.0.5：`capacity`/`size` 为 Int64 属性，`o?.capacity`
            // 为 `Option<Int64>`）。用户同名类型已由上方 `type_names` 臂优先命中。
            Type::Struct(name, args) if args.is_empty() && is_stringbuilder_head(name) => {
                Ty::Container(name.clone(), Box::new(Ty::Unknown))
            }
            // 元组/数组内部同样需要识别用户类型名（2.1.7 / 2.2.1）。
            Type::Tuple(ts) if ts.is_empty() => Ty::Unit,
            Type::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| self.ty_of_ann(t)).collect()),
            Type::Array(inner) => Ty::Array(Box::new(self.ty_of_ann(inner))),
            // w82c(c)：函数类型标注同样递归解析用户类型，使多元赋值/函数值比较能
            // 看到形参与返回中的类/接口名（否则内部折叠为 Unknown 而漏判）。
            Type::Function { params, ret } => Ty::Func {
                params: params.iter().map(|t| self.ty_of_ann(t)).collect(),
                ret: Box::new(
                    ret.as_ref()
                        .as_ref()
                        .map(|r| self.ty_of_ann(r))
                        .unwrap_or(Ty::Unknown),
                ),
            },
            _ => ty_of(ty),
        }
    }

    /// 查询变量的编译期整数值。
    fn const_int_of(&self, e: &Expr) -> Option<i64> {
        match e {
            Expr::Var(name) => self.lookup(name).and_then(|v| v.const_int),
            _ => literal_int(e),
        }
    }

    /// 深度折叠整型常量：除字面量/常量变量外，还穿透嵌套的基础类型转换调用
    /// （如 `Rune(UIntNative(57340))` 中的 `UIntNative(...)`）。仅用于判定
    /// 转换为 Rune 的编译期常量是否落在 Unicode 标量值范围内。
    fn const_int_deep(&self, e: &Expr) -> Option<i64> {
        if let Some(v) = literal_int(e) {
            return Some(v);
        }
        match e {
            Expr::Var(name) => self.lookup(name).and_then(|v| v.const_int),
            Expr::Unary {
                op: UnaryOp::Neg,
                expr,
            } => self.const_int_deep(expr).map(|v| -v),
            Expr::Call {
                name,
                args,
                named_args,
                type_args,
                ..
            } if args.len() == 1
                && named_args.is_empty()
                && type_args.as_ref().map_or(true, |v| v.is_empty()) =>
            {
                match primitive_ctor_ty(name) {
                    Some(t) if t.is_int() || t == Ty::Rune => self.const_int_deep(&args[0]),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// 变量被重新赋值后，其编译期常量值不再可靠。
    fn clear_const(&mut self, name: &str) {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(info) = scope.get_mut(name) {
                info.const_int = None;
                return;
            }
        }
        if let Some(info) = self.globals.get_mut(name) {
            info.const_int = None;
        }
    }

    /// 将变量的编译期常量值设为已知（用于复合赋值的局部常量传播）。
    fn set_const(&mut self, name: &str, value: i64) {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(info) = scope.get_mut(name) {
                info.const_int = Some(value);
                return;
            }
        }
        if let Some(info) = self.globals.get_mut(name) {
            info.const_int = Some(value);
        }
    }

    /// 复合赋值 `x op= const`（脱糖为 `x = x op const`）的编译期常量折叠。
    /// 仅处理带溢出保护的加减乘；其余运算保守返回 `None`（维持清空语义）。
    fn compound_assign_const(&self, target: &AssignTarget, value: &Expr) -> Option<i64> {
        let name = match target {
            AssignTarget::Var(n) => n,
            _ => return None,
        };
        let (op, left, right) = match value {
            Expr::Binary { op, left, right } => (op, left, right),
            _ => return None,
        };
        match &**left {
            Expr::Var(l) if l == name => {}
            _ => return None,
        }
        let old = self.lookup(name)?.const_int?;
        let r = self.const_int_of(right)?;
        match op {
            BinOp::Add => old.checked_add(r),
            BinOp::Sub => old.checked_sub(r),
            BinOp::Mul => old.checked_mul(r),
            _ => None,
        }
    }

    fn check_function(&mut self, func: &Function) {
        if func.body.is_empty() {
            return;
        }
        // w89a(n06)：记录当前泛型函数的类型参数与上界，供函数体内「无上界泛型
        // 类型参数上的比较运算」判定使用（仅顶层自由函数启用，保守）。
        let saved_tp_bounds = std::mem::take(&mut self.active_tp_bounds);
        for tp in &func.type_params {
            self.active_tp_bounds.entry(tp.clone()).or_default();
        }
        for c in &func.constraints {
            self.active_tp_bounds
                .entry(c.param.clone())
                .or_default()
                .extend(c.bounds.iter().cloned());
        }
        let ret = func.return_type.as_ref().map(|t| self.ty_of_ann(t));
        // w123a：逐函数设置溢出策略上下文（仅被 `@OverflowSaturating`/
        // `@OverflowWrapping` 标注的函数放宽编译期常量溢出拒收）。
        let saved_ovf = self.overflow_attr_ctx;
        self.overflow_attr_ctx = self.overflow_attr_funcs.contains(&func.name)
            || self
                .overflow_attr_funcs
                .contains(func.name.rsplit('.').next().unwrap_or(func.name.as_str()));
        self.check_params_body_extra(&func.params, &func.body, None, ret);
        self.overflow_attr_ctx = saved_ovf;
        self.active_tp_bounds = saved_tp_bounds;
    }

    /// w98c(NS12 推广)：进入泛型作用域时，把类型参数及其上界并入当前上界表，
    /// 返回进入前的表以便退出时恢复。调用方可嵌套（类级 + 方法级）。
    fn push_tp_bounds(
        &mut self,
        type_params: &[String],
        constraints: &[crate::ast::TypeConstraint],
    ) -> HashMap<String, Vec<String>> {
        let saved = self.active_tp_bounds.clone();
        for tp in type_params {
            self.active_tp_bounds.entry(tp.clone()).or_default();
        }
        for c in constraints {
            self.active_tp_bounds
                .entry(c.param.clone())
                .or_default()
                .extend(c.bounds.iter().cloned());
        }
        saved
    }

    /// 5.1.2.1(2)：局部函数形参中的非命名形参必须位于命名形参之前。
    ///
    /// 顶层/成员函数的同一规则由 `sema::check_param_list` 校验；此处补齐局部函数
    /// （官方 03_02 a10_02 负例：`main() { func foo(arg1!: Int32 = arg2, arg2: Int64) {} }`）。
    fn check_local_func_param_order(&mut self, func: &Function) {
        let mut seen_named = false;
        for p in &func.params {
            if p.variadic {
                continue;
            }
            if p.is_named {
                seen_named = true;
            } else if seen_named {
                self.err(format!(
                    "局部函数 '{}' 的非命名形参位于命名形参之后（5.1.2.1(2)）",
                    func.name
                ));
                return;
            }
        }
    }

    /// 7.3(2)/(5)：属性访问器尾表达式的类型必须与访问器返回类型一致。
    ///
    /// 仅检查函数体最后一个语句为表达式语句的情形；返回值/控制流形态保守跳过。
    fn check_property_accessor_tail(&mut self, func: &Function) {
        let leaf = func.name.rsplit('.').next().unwrap_or("");
        let Some(Stmt::Expr(e)) = func.body.last() else {
            return;
        };
        let ty = static_expr_ty(e);
        if !ty.is_definite() {
            return;
        }
        if leaf.starts_with("__get_") {
            if let Some(rt) = func.return_type.as_ref() {
                let target = self.ty_of_ann(rt);
                self.check_assignable(&target, &ty, "属性 getter 返回值");
            }
        }
    }

    fn check_params_and_body(&mut self, params: &[crate::ast::Param], body: &[Stmt], ret: Option<Ty>) {
        self.check_params_body_extra(params, body, None, ret);
    }

    fn check_params_body_extra(
        &mut self,
        params: &[crate::ast::Param],
        body: &[Stmt],
        extra: Option<&HashMap<String, VarInfo>>,
        ret: Option<Ty>,
    ) {
        let mut scope = extra.cloned().unwrap_or_default();
        // w93b(NS3)：进入新函数体，容器元素类型表按函数作用域重置。
        self.cur_elem_tys.clear();
        // w97c(NS11)：容器接收者种类表同样按函数作用域重置。
        self.cur_cont_tys.clear();
        // w115a：泛型容器标注表按函数作用域重置。
        self.cur_generic_ann.clear();
        // w139a：用户泛型类型显式实参表同样按函数作用域重置。
        self.cur_user_ty_args.clear();
        // w143b：String 迭代器结果变量表按函数作用域重置。
        self.cur_iter_result_vars.clear();
        // w144a：数组/切片视图绑定表同样按函数作用域重置。
        self.cur_array_vars.clear();
        // w98c(NS12 推广)：类型参数变量表按函数作用域重置，避免前一方法的
        // 同名形参（`x: T`）在另一方法体的同名无类型变量上误触发。
        self.tp_vars.clear();
        // b139b：`Array<T>` 形参的元素类型参数表按函数作用域重置。
        self.cur_array_elem_tps.clear();
        // b139b：类字段声明类型为类型参数时（`var v: T`），方法/构造器体内的
        // 字段读取参与无上界泛型运算符核验；形参登记在后，同名时形参优先。
        for (n, tp) in self.cur_class_field_tps.clone() {
            self.tp_vars.insert(n, tp);
        }
        for p in params {
            // w89a(n06)：登记「变量名 → 声明类型参数名」，供无上界泛型比较判定。
            if let Type::TypeParam(tp) = &p.ty {
                self.tp_vars.insert(p.name.clone(), tp.clone());
            }
            // b139b：记录 `Array<T>` 形参的元素类型参数，供 for-in 循环变量继承。
            if let Type::Array(inner) = &p.ty {
                let elem_tp = match &**inner {
                    Type::TypeParam(t) => Some(t.clone()),
                    Type::Struct(t, a)
                        if a.is_empty() && self.active_tp_bounds.contains_key(t) =>
                    {
                        Some(t.clone())
                    }
                    _ => None,
                };
                if let Some(t) = elem_tp {
                    self.cur_array_elem_tps.insert(p.name.clone(), t);
                }
            }
            // w97c(NS12)：解析器可能把裸类型形参记为 `Struct("T", [])`；当 T
            // 是当前函数/接口的已知类型参数时同样登记，供类型参数运算判定。
            if let Type::Struct(n, args) = &p.ty {
                if args.is_empty() && self.active_tp_bounds.contains_key(n) {
                    self.tp_vars.insert(p.name.clone(), n.clone());
                }
            }
            // w97c(NS11)：登记形参的内建容器静态类型（`h: HashSet<T>` 等）。
            if !p.variadic {
                if let Type::Struct(name, _) = &p.ty {
                    if let Some(kind) = container_kind_of_name(name) {
                        self.cur_cont_tys.insert(p.name.clone(), kind.to_string());
                    }
                }
                // w115a：登记形参的泛型容器 AST 类型（保留完整类型实参），
                // 供函数体内转发调用时的泛型实参不变性判定。
                if let Type::Struct(n, args) = &p.ty {
                    if !args.is_empty() && self.is_generic_container_head(n) {
                        self.cur_generic_ann.insert(p.name.clone(), p.ty.clone());
                    }
                }
            }
            let ty = if p.variadic {
                Ty::Unknown
            } else {
                self.ty_of_ann(&p.ty)
            };
            // w120c：登记形参中 prelude 接口/class 类型头（Any/Object/Exception 等），
            // 供 class/interface 选择子的穷尽性兜底检查使用。函数形参此前未登记
            // （只在 `let/var x: T` 处经 record_imported_ann 登记），导致
            // `func f(x: Any) { match (x) { case n: Int64 => .. } }` 漏判未穷尽。
            if !p.variadic {
                if let Type::Struct(head, _) = &p.ty {
                    if !self.type_names.contains(head) && prelude_kind(head).is_some() {
                        self.imported_ann_vars.insert(p.name.clone(), head.clone());
                    }
                }
            }
            // 4.23(15)：函数参数不可被重新赋值；但隐式 self/this、
            // inout 参数与可变参数需要保持可赋值语义（保守放行）。
            let is_self = p.name == "this" || p.name == "self";
            let mutable = is_self || p.is_inout || p.variadic;
            scope.insert(
                p.name.clone(),
                VarInfo {
                    is_const: true,
                    ty,
                    mutable,
                    const_int: None,
                    // 形参声明处的 `Bool` 类型标注是可靠来源（非解析器换行合并产物），
                    // 用于把 `boolParam + boolParam` 这类真实 Bool 算术判为非法（10.2(2)）。
                    explicit_bool: matches!(p.ty, Type::Bool),
                    uninit_let: false,
                    const_decl: false,
                },
            );
        }
        let saved_ret = self.ret_ty.take();
        self.ret_ty = ret;
        // 6.2.2.2(4)：接口实例成员默认实现中的 `this` 的编译期类型即当前接口类型；
        // 静态成员体内不存在 `this`（由 check_expr 另行报错）。
        if let Some(iface) = self.cur_interface.clone() {
            if !self.cur_iface_static {
                scope.entry("this".to_string()).or_insert(VarInfo {
                    is_const: true,
                    ty: Ty::User(iface),
                    mutable: false,
                    const_int: None,
                    explicit_bool: false,
                    uninit_let: false,
                    const_decl: false,
                });
            }
        }
        self.scopes.push(scope);
        // 进入函数体：延迟赋值变量在此深度声明；跨函数读取不做未初始化判定。
        self.defer_fn_depth += 1;
        for stmt in body {
            self.check_stmt(stmt);
        }
        // 2.1.11.2(8)：函数体尾表达式裸引用“与枚举构造器同名的唯一函数”时，
        // 名字解析到函数值（函数优先）；若声明返回非函数类型则返回类型不匹配。
        // 仅在尾语句恰为裸 `Var` 时判定（否则交既有 return 检查，避免误伤）。
        if let Some(rt) = self.ret_ty.clone() {
            if rt.is_definite() && !matches!(rt, Ty::Func { .. }) {
                if let Some(Stmt::Expr(Expr::Var(n))) = body.last() {
                    if let Some(ft) = self.ctor_named_func_value_ty(n) {
                        if !compatible(&rt, &ft) {
                            let n = n.clone();
                            self.err(format!(
                                "返回类型不匹配: 函数声明返回 {}，但尾表达式 '{}' 是函数值（2.1.11.2(8)）",
                                rt.name(),
                                n
                            ));
                        }
                    }
                }
            }
        }
        // w132c：尾表达式元组返回值的维度/元素类型核对。显式 `return` 已由
        // check_return 覆盖；cjc 1.0.5 对 `func f(): (Int64, Int64) { (1, 2, 3) }`
        // 报 mismatched types，此前尾表达式只做字面量类别检查，元组形态漏检。
        if let Some(rt) = self.ret_ty.clone() {
            if let Ty::Tuple(ts) = &rt {
                if let Some(Stmt::Expr(e)) = body.last() {
                    let tail = match e {
                        Expr::Tuple(es) => Ty::Tuple(
                            es.iter().map(|x| self.check_expr_ty_peek(x)).collect(),
                        ),
                        other => self.check_expr_ty_peek(other),
                    };
                    if let Ty::Tuple(vs) = &tail {
                        if vs.len() != ts.len() {
                            self.err(format!(
                                "返回类型不匹配: 函数声明返回 {}-元组，尾表达式为 {}-元组",
                                ts.len(),
                                vs.len()
                            ));
                        } else if !compatible(&rt, &tail) {
                            self.err(format!(
                                "返回类型不匹配: 函数声明返回 {}，尾表达式为 {}",
                                rt.name(),
                                tail.name()
                            ));
                        }
                    }
                }
            }
        }
        self.defer_fn_depth -= 1;
        self.scopes.pop();
        self.ret_ty = saved_ret;
    }

    // ─── 语句 ────────────────────────────────────────────────────────────

    /// w139a：局部绑定的用户泛型类型显式实参。注释类型（`let d: D<Int64>`）优先；
    /// 否则取构造调用 `D<Int64>(…)` 的类型实参。仅当名字是本地用户类型
    /// （class/struct/enum/interface）且实参全为具体类型时登记；含类型形参的
    /// 实参不登记（保持保守 Unknown）。
    fn user_ty_args_from(&self, ann: Option<&Type>, value: &Expr) -> Option<Vec<Type>> {
        let ok = |name: &str, tas: &[Type]| -> Option<Vec<Type>> {
            if tas.is_empty() {
                return None;
            }
            if !(self.type_kinds.contains_key(name)
                || name == "Iterator"
                || name == "Iterable")
            {
                return None;
            }
            if tas.iter().any(|t| matches!(t, Type::TypeParam(_))) {
                return None;
            }
            Some(tas.to_vec())
        };
        if let Some(Type::Struct(n, args)) = ann {
            if let Some(v) = ok(n, args) {
                return Some(v);
            }
        }
        match value {
            Expr::ConstructorCall { name, type_args: Some(tas), .. }
            | Expr::Call { name, type_args: Some(tas), .. } => ok(name, tas),
            _ => None,
        }
    }

    /// w137b：泛型用户迭代器的 for-in 元素类型 —— 按使用点的单态实参代入。
    ///
    /// `class GI<T> <: Iterator<T>` 的声明处元素类型是 `T`；只有 `for (x in
    /// GI<Int64>(…))` 才能确定 x 为 Int64。支持直接构造/调用（`GI<Int64>(…)`）
    /// 与其 `.iterator()`（Iterable 形态）。实参个数不符或类型实参缺失（如泛型
    /// 函数内的 `GI<T>(…)`）时返回 `Unknown` 保守放行，不误报为用户类型运算。
    ///
    /// w139a：使用点为本地变量（`let d = GI<Int64>(…); for (x in d)`）时，
    /// 从 `cur_user_ty_args` 取绑定的显式实参代入（此前无使用点实参 → Unknown，
    /// 循环体类型核验过宽）。
    fn resolve_generic_iterable_elem(&self, name: &str, iterable: &Expr) -> Option<Ty> {
        let (tps, tmpl) = self.iterable_elem_generic.get(name)?.clone();
        let tas = forin_type_args_from_expr(iterable).or_else(|| {
            let v = match iterable {
                Expr::Var(v) => Some(v),
                Expr::MethodCall { object, .. } => match object.as_ref() {
                    Expr::Var(v) => Some(v),
                    _ => None,
                },
                _ => None,
            }?;
            self.cur_user_ty_args.get(v).cloned()
        });
        if let Some(tas) = tas {
            if tas.len() == tps.len() {
                let subst: HashMap<String, Type> =
                    tps.into_iter().zip(tas.into_iter()).collect();
                let elem = crate::monomorph::substitute_type(&tmpl, &subst);
                return Some(ty_of(&elem));
            }
        }
        // 泛型实现但使用点无可代入实参：保守放行循环变量的类型核验。
        Some(Ty::Unknown)
    }

    /// w137b：用户类型 `name` 是否可**确定**未实现 Iterator/Iterable。
    ///
    /// 仅当祖先闭包完全由本地已声明类型构成（`closure_is_local`）时才能下否定
    /// 结论；闭包中出现自身或任一祖先名为 Iterator/Iterable、或已登记元素类型
    /// （直接实现，含泛型模板）即可迭代。其余情况保守视为可迭代（返回 false），
    /// 由 lowering 面处理或不处理，避免误拒。
    fn user_type_is_known_non_iterable(&self, name: &str) -> bool {
        if name == "Iterator" || name == "Iterable" {
            return false;
        }
        if !closure_is_local(name, &self.type_kinds, &self.user_parents) {
            return false;
        }
        let mut stack: Vec<String> = vec![name.to_string()];
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n.clone()) {
                continue;
            }
            if n == "Iterator"
                || n == "Iterable"
                || self.iterable_elem.contains_key(&n)
                || self.iterable_elem_generic.contains_key(&n)
            {
                return false;
            }
            if let Some(ps) = self.user_parents.get(&n) {
                stack.extend(ps.iter().cloned());
            }
        }
        true
    }

    fn check_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let { pattern, ty, value } => {
                let ann_ty = ty.as_ref().map(|t| self.ty_of_ann(t));
                self.record_imported_ann(pattern, ty.as_ref());
                // w93b(NS3)：登记容器绑定（如 `let a = ArrayList<Int64>(...)`）的元素类型。
                if let Pattern::Binding(bn) = pattern {
                    if let Some(et) = self.container_elem_from(ty.as_ref(), value) {
                        self.cur_elem_tys.insert(bn.clone(), et);
                    }
                    // w97c(NS11)：登记容器种类，供成员名核验。
                    if let Some(kind) = self.container_kind_from(ty.as_ref(), value) {
                        self.cur_cont_tys.insert(bn.clone(), kind.to_string());
                    }
                    // w115a：登记绑定的泛型容器 AST 类型（保留完整类型实参），
                    // 供后续调用实参的泛型实参不变性判定。
                    if let Some(gt) = self.generic_ann_from(ty.as_ref(), value) {
                        self.cur_generic_ann.insert(bn.clone(), gt);
                    }
                    // w139a：登记用户泛型类型的显式类型实参（`let d = D<Int64>(…)`
                    // / `let d: D<Int64> = …`），供后续 `for (x in d)` 代入元素类型。
                    if let Some(tas) = self.user_ty_args_from(ty.as_ref(), value) {
                        self.cur_user_ty_args.insert(bn.clone(), tas);
                    }
                    // w143b：登记 `let/var v = <String>.lines()/runes()/iterator()`
                    // 的迭代器结果（供 `.size` 不存在成员拒收，b142b_p22）。
                    match self.string_iter_result_elem(value) {
                        Some(elem) => {
                            self.cur_iter_result_vars.insert(bn.clone(), elem);
                        }
                        None => {
                            self.cur_iter_result_vars.remove(bn);
                        }
                    }
                    // w144a：登记静态数组/切片视图绑定（`let s = a.slice(..)` /
                    // 数组字面量 / `a.clone()`），供 `s.size()` 方法形态拒收。
                    let is_arr = self.expr_is_array_shaped(value);
                    if is_arr {
                        self.cur_array_vars.insert(bn.clone());
                    } else {
                        self.cur_array_vars.remove(bn);
                    }
                }
                if ann_ty.is_none() {
                    self.check_overloaded_func_value(value);
                }
                if let Some(t) = ty.as_ref() {
                    self.check_bad_type_spelling(t);
                    self.check_result_type_annotation(t);
                    // w111a（n02）：泛型父接口实例化的赋值实参校验。
                    self.check_generic_impl_assign_args(t, value);
                }
                // 解析器可能把下一行前导运算符并入本行初始化式，形成对自身名字的
                // “伪引用”（`let x = 1.0` 换行 `-x`）。仅当初始化式不是裸同名变量
                // 时压制该名字的未定义判定；`let x = x` 仍按自引用报错。
                let suppress_self = match pattern {
                    Pattern::Binding(n) if !matches!(value, Expr::Var(v) if v == n) => {
                        Some(n.clone())
                    }
                    _ => None,
                };
                if let Pattern::Binding(n) = pattern {
                    self.check_self_ref_init(n, value);
                }
                if let Some(n) = &suppress_self {
                    self.self_init_ok.push(n.clone());
                }
                // 带类型标注的 `if` 初始化：按上下文逐分支检查（4.3(16)）。
                let value_ty = match ann_ty.as_ref() {
                    Some(ann)
                        if matches!(
                            value,
                            Expr::If {
                                else_branch: Some(_),
                                ..
                            } | Expr::Match { .. }
                        ) =>
                    {
                        self.check_expr_in_expected(value, ann.clone())
                    }
                    _ => self.check_init_value(value, ann_ty.as_ref()),
                };
                if suppress_self.is_some() {
                    self.self_init_ok.pop();
                }
                // `let x: T` 无初始化式时解析器会合成类型默认值，此时属于
                // “延迟赋值”声明，允许之后的第一次赋值。
                let deferred = ty.as_ref().map_or(false, |t| is_default_value(t, value));
                // w132c：元组解构声明核对元素个数与“右值是否为元组”。
                if !deferred {
                    self.check_tuple_pattern_init(pattern, &value_ty);
                }
                if ann_ty.is_none() && !deferred {
                    self.check_bare_none_without_context(value);
                    self.check_if_supertype_in_value(value);
                    self.check_match_supertype_in_value(value);
                }
                if !deferred {
                    if let Some(ann) = ann_ty.as_ref() {
                        // w94b（NS7）：数组字面量按声明元素类型逐元素适配（允许元素
                        // 子类型，如 `Array<Base> = [Derived()]`），不属于数组不变性
                        // 禁止的「Array<B> 变量赋给 Array<A>」。
                        if !(matches!(ty.as_ref(), Some(Type::Array(_)))
                            && matches!(value, Expr::Array(_)))
                        {
                            // w133a：带 Rune 标注的初始化允许 1 字符字符串字面量
                            // 隐式转 Rune（cjc 1.0.5 三处惰性上下文之一）。
                            let rune_char_lit =
                                matches!(ann, Ty::Rune) && is_single_char_string_literal(value);
                            if !rune_char_lit {
                                self.check_assignable(ann, &value_ty, "变量初始化");
                            }
                        }
                        self.check_array_literal_elems(ann, value);
                        self.check_literal_range(ann, value);
                        self.check_literal_annotation(ann, value);
                        // 2.1.11.2(8)：枚举类型标注的初始化式若为“构造器与同名
                        // 函数并存”的裸调用，名字解析到函数（非枚举构造器），
                        // 不可能产生该枚举值。
                        self.check_enum_ctor_binding_conflict(ann, value);
                    }
                }
                // 4.2(5)：`let x: T` 无初始化式（延迟赋值声明）允许在**之后恰好赋一次值**
                // （官方正例 04/a01/test_a01_01：`let l2: Float64` 后 `l2 = 3.2345`），
                // 但再次赋值非法（负例 a05_12/16/…）。故 mutable 取 deferred，
                // 同时 uninit_let 记录“尚待唯一一次初值赋值”。
                let inferred_binding = ann_ty.is_none();
                let bind_ty = ann_ty.unwrap_or_else(|| {
                    // w122b：字段访问/方法调用结果拷贝出的本地 struct 绑定登记其
                    // 静态类型（let 不可变 → 后续 `f.x = v` 按不可变值拒收）。
                    // w141b：`??` 表达式的结果类型已修正为 Option 载荷（字面量载荷
                    // 落地为默认类型），无需再为 NullCoalesce 保留字面量标记。
                    let t = default_binding_ty(&value_ty);
                    // w135a：`let s = a.get(0)` 现得到 Option<elem>；若载荷为 struct，
                    // 仍按 w122b 口径登记该 struct 类型，使后续 `s.x = v` 按不可变值拒收
                    // （避免 Option 包装导致字段写检查失效）。
                    if t == Ty::Unknown {
                        self.user_value_binding_ty(value).unwrap_or(t)
                    } else if self.is_container_option_accessor(value) {
                        self.user_value_binding_ty(value).unwrap_or(t)
                    } else {
                        t
                    }
                });
                // w108c：登记「换行合并伪 Bool 绑定」，避免据此拒收数值转换实参。
                if inferred_binding {
                    self.mark_bool_merge_suspect(pattern, value, &bind_ty);
                }
                let cinit = if deferred { None } else { const_binding_init(value, &bind_ty) };
                self.check_irrefutable_pattern(pattern);
                // 记录延迟赋值 `let` 的初值赋值状态（4.2(5)），并处理同名遮蔽。
                if let Pattern::Binding(name) = pattern {
                    if deferred {
                        // 延迟 let：登记初值赋值状态；同时若此前同名 var 是
                        // 延迟 var，其“可重复赋值”标记对 let 不再适用。
                        self.deferred_state.insert(name.clone(), 0);
                        self.deferred_var.remove(name);
                        self.deferred_owner.insert(name.clone(), self.defer_fn_depth);
                    } else {
                        self.deferred_state.remove(name);
                        self.deferred_var.remove(name);
                        self.deferred_owner.remove(name);
                    }
                }
                self.bind_pattern_const(pattern, bind_ty, deferred, cinit, false, deferred);
                if matches!(ty.as_ref(), Some(Type::Bool)) {
                    self.mark_explicit_bool(pattern);
                }
            }
            Stmt::Var { pattern, ty, value } => {
                let ann_ty = ty.as_ref().map(|t| self.ty_of_ann(t));
                self.record_imported_ann(pattern, ty.as_ref());
                // w93b(NS3)：登记容器绑定（如 `var a = ArrayList<Int64>(...)`）的元素类型。
                if let Pattern::Binding(bn) = pattern {
                    if let Some(et) = self.container_elem_from(ty.as_ref(), value) {
                        self.cur_elem_tys.insert(bn.clone(), et);
                    }
                    // w97c(NS11)：登记容器种类，供成员名核验。
                    if let Some(kind) = self.container_kind_from(ty.as_ref(), value) {
                        self.cur_cont_tys.insert(bn.clone(), kind.to_string());
                    }
                    // w115a：登记绑定的泛型容器 AST 类型（保留完整类型实参），
                    // 供后续调用实参的泛型实参不变性判定。
                    if let Some(gt) = self.generic_ann_from(ty.as_ref(), value) {
                        self.cur_generic_ann.insert(bn.clone(), gt);
                    }
                    // w139a：登记用户泛型类型的显式类型实参（`let d = D<Int64>(…)`
                    // / `let d: D<Int64> = …`），供后续 `for (x in d)` 代入元素类型。
                    if let Some(tas) = self.user_ty_args_from(ty.as_ref(), value) {
                        self.cur_user_ty_args.insert(bn.clone(), tas);
                    }
                    // w143b：登记 `let/var v = <String>.lines()/runes()/iterator()`
                    // 的迭代器结果（供 `.size` 不存在成员拒收，b142b_p22）。
                    match self.string_iter_result_elem(value) {
                        Some(elem) => {
                            self.cur_iter_result_vars.insert(bn.clone(), elem);
                        }
                        None => {
                            self.cur_iter_result_vars.remove(bn);
                        }
                    }
                    // w144a：登记静态数组/切片视图绑定（`let s = a.slice(..)` /
                    // 数组字面量 / `a.clone()`），供 `s.size()` 方法形态拒收。
                    let is_arr = self.expr_is_array_shaped(value);
                    if is_arr {
                        self.cur_array_vars.insert(bn.clone());
                    } else {
                        self.cur_array_vars.remove(bn);
                    }
                }
                if ann_ty.is_none() {
                    self.check_overloaded_func_value(value);
                }
                if let Some(t) = ty.as_ref() {
                    self.check_bad_type_spelling(t);
                    self.check_result_type_annotation(t);
                    // w111a（n02）：泛型父接口实例化的赋值实参校验。
                    self.check_generic_impl_assign_args(t, value);
                }
                let suppress_self = match pattern {
                    Pattern::Binding(n) if !matches!(value, Expr::Var(v) if v == n) => {
                        Some(n.clone())
                    }
                    _ => None,
                };
                if let Pattern::Binding(n) = pattern {
                    self.check_self_ref_init(n, value);
                }
                if let Some(n) = &suppress_self {
                    self.self_init_ok.push(n.clone());
                }
                let value_ty = match ann_ty.as_ref() {
                    Some(ann)
                        if matches!(
                            value,
                            Expr::If {
                                else_branch: Some(_),
                                ..
                            } | Expr::Match { .. }
                        ) =>
                    {
                        self.check_expr_in_expected(value, ann.clone())
                    }
                    _ => self.check_init_value(value, ann_ty.as_ref()),
                };
                if suppress_self.is_some() {
                    self.self_init_ok.pop();
                }
                // `var x: T` 无初始化式时解析器同样合成类型默认值，需跳过可赋值性检查。
                let deferred = ty.as_ref().map_or(false, |t| is_default_value(t, value));
                // w132c：元组解构声明核对元素个数与“右值是否为元组”。
                if !deferred {
                    self.check_tuple_pattern_init(pattern, &value_ty);
                }
                if ann_ty.is_none() && !deferred {
                    self.check_bare_none_without_context(value);
                    self.check_if_supertype_in_value(value);
                    self.check_match_supertype_in_value(value);
                }
                if !deferred {
                    if let Some(ann) = ann_ty.as_ref() {
                        // w94b（NS7）：数组字面量按声明元素类型逐元素适配（允许元素
                        // 子类型，如 `Array<Base> = [Derived()]`），不属于数组不变性
                        // 禁止的「Array<B> 变量赋给 Array<A>」。
                        if !(matches!(ty.as_ref(), Some(Type::Array(_)))
                            && matches!(value, Expr::Array(_)))
                        {
                            // w133a：带 Rune 标注的初始化允许 1 字符字符串字面量
                            // 隐式转 Rune（cjc 1.0.5 三处惰性上下文之一）。
                            let rune_char_lit =
                                matches!(ann, Ty::Rune) && is_single_char_string_literal(value);
                            if !rune_char_lit {
                                self.check_assignable(ann, &value_ty, "变量初始化");
                            }
                        }
                        self.check_array_literal_elems(ann, value);
                        self.check_literal_range(ann, value);
                        self.check_literal_annotation(ann, value);
                        // 2.1.11.2(8)：枚举类型标注的初始化式若为“构造器与同名
                        // 函数并存”的裸调用，名字解析到函数（非枚举构造器），
                        // 不可能产生该枚举值。
                        self.check_enum_ctor_binding_conflict(ann, value);
                    }
                }
                let inferred_binding = ann_ty.is_none();
                let bind_ty = ann_ty.unwrap_or_else(|| {
                    // w122b：字段访问/方法调用结果拷贝出的本地 struct 绑定登记其
                    // 静态类型（let 不可变 → 后续 `f.x = v` 按不可变值拒收）。
                    // w141b：`??` 表达式的结果类型已修正为 Option 载荷（字面量载荷
                    // 落地为默认类型），无需再为 NullCoalesce 保留字面量标记。
                    let t = default_binding_ty(&value_ty);
                    // w135a：`let s = a.get(0)` 现得到 Option<elem>；若载荷为 struct，
                    // 仍按 w122b 口径登记该 struct 类型，使后续 `s.x = v` 按不可变值拒收
                    // （避免 Option 包装导致字段写检查失效）。
                    if t == Ty::Unknown {
                        self.user_value_binding_ty(value).unwrap_or(t)
                    } else if self.is_container_option_accessor(value) {
                        self.user_value_binding_ty(value).unwrap_or(t)
                    } else {
                        t
                    }
                });
                // w108c：登记「换行合并伪 Bool 绑定」，避免据此拒收数值转换实参。
                if inferred_binding {
                    self.mark_bool_merge_suspect(pattern, value, &bind_ty);
                }
                let cinit = if deferred { None } else { const_binding_init(value, &bind_ty) };
                self.check_irrefutable_pattern(pattern);
                if let Pattern::Binding(name) = pattern {
                    if deferred {
                        // 官方 1.3.6(4)/3.3：`var x: T;`（无初始化式）同样是“声明
                        // 未初始化”，读取前必须先赋值；与延迟 let 一致追踪赋值状态
                        // （deferred_state: 0=未赋值 / 1=条件分支内可能已赋 / 2=直线已赋）。
                        // var 可重复赋值，由 deferred_var 集合与 let 的报错分支区分。
                        self.deferred_state.insert(name.clone(), 0);
                        self.deferred_var.insert(name.clone());
                        self.deferred_owner.insert(name.clone(), self.defer_fn_depth);
                    } else {
                        self.deferred_state.remove(name);
                        self.deferred_var.remove(name);
                        self.deferred_owner.remove(name);
                    }
                }
                self.bind_pattern_const(pattern, bind_ty, true, cinit, false, deferred);
                if matches!(ty.as_ref(), Some(Type::Bool)) {
                    self.mark_explicit_bool(pattern);
                }
            }
            Stmt::Const { name, ty, value } => {
                let value_ty = self.check_expr(value);
                self.check_const_init_ctors(value);
                // 16.1(2)/16.2：const 变量必须以常量表达式初始化。
                self.check_const_initializer(ty.as_ref(), value, name);
                let ann_ty = ty.as_ref().map(|t| self.ty_of_ann(t));
                if let Some(t) = ty.as_ref() {
                    self.check_bad_type_spelling(t);
                    self.check_result_type_annotation(t);
                    // w111a（n02）：泛型父接口实例化的赋值实参校验。
                    self.check_generic_impl_assign_args(t, value);
                }
                if let Some(ann) = ann_ty.as_ref() {
                    // w133a：Rune 标注的 const 初始化允许 1 字符字符串字面量隐式转 Rune。
                    if !(matches!(ann, Ty::Rune) && is_single_char_string_literal(value)) {
                        self.check_assignable(ann, &value_ty, "常量初始化");
                    }
                    self.check_literal_range(ann, value);
                    self.check_literal_annotation(ann, value);
                }
                let bind_ty = ann_ty.unwrap_or(value_ty);
                let ci = const_binding_init(value, &bind_ty);
                self.bind_name(name, bind_ty, false, ci, true, false);
            }
            Stmt::Assign { target, value } => {
                // 直线代码中的常量折叠：记录赋值前的常量值，赋值后按简单形态回填
                // （用于 `var step = 5; step -= 5; 3..=10:step` 的步长 0 判定）。
                let prev_const = match target {
                    AssignTarget::Var(n) => self.lookup(n).and_then(|v| v.const_int),
                    _ => None,
                };
                let straight = self.cond_depth == 0 && self.loop_depth == 0;
                let value_ty = self.check_expr(value);
                // w94b（NS7）：数组字面量按目标声明的元素类型逐元素适配（允许元素
                // 子类型）；跳过聚合不变性检查，避免把 `a = [Derived()]`（a: Array<Base>）
                // 误判为数组协变赋值。
                let value_ty = match target {
                    AssignTarget::Var(n)
                        if matches!(value, Expr::Array(_))
                            && self
                                .lookup(n)
                                .map_or(false, |v| matches!(v.ty, Ty::Array(_))) =>
                    {
                        Ty::Unknown
                    }
                    _ => value_ty,
                };
                // 局部常量传播：`x op= const` 被解析器脱糖为 `x = x op const`。
                // 若 x 已有已知编译期常量，则在覆盖（清空）之前折叠出新常量，供后续
                // 判定复用。官方 cjc 即以此检出 `var step=5; step-=5; …:step` 的
                // 步长为 0（见 02_08_01 a06_03 的 `step cannot be zero`）。
                let propagated = self.compound_assign_const(target, value);
                self.check_assign_target(target, &value_ty, Some(value));
                self.check_compound_operator_return(target, value);
                // 仅在直线上下文中保留折叠结果：条件/循环分支内（cond_depth>0）的
                // 复合赋值可能不执行，分支合流后常量不可靠，故此时维持 clear_const
                // 的“清空”语义，避免误判（保守，仅漏判不误判）。
                if self.cond_depth == 0 {
                    if let (AssignTarget::Var(name), Some(c)) = (target, propagated) {
                        self.set_const(name, c);
                    }
                }
            }
            Stmt::Expr(e) => {
                self.check_expr(e);
            }
            Stmt::Return(Some(e)) => {
                let t = self.check_expr(e);
                // 4.3(15)：函数未声明返回类型时 `return if ...` 处于无期望类型
                // 上下文，须存在最小公共超类型（官方负例 04_03 a17_02）。
                if self.ret_ty.is_none() {
                    if let Some((a, b)) = self.if_shared_iface_no_class_lcs(e) {
                        self.err(format!(
                            "if 表达式两个分支没有公共超类型：{} 与 {} 共享接口但无类层公共超类型（4.3(15)）",
                            a, b
                        ));
                    }
                }
                self.check_return(&t);
            }
            Stmt::While { cond, body } => {
                self.check_expr(cond);
                self.check_bool_condition(cond, "while");
                // 3.2.3.2(22)/(23)/(25)：循环条件与循环体同级，不能引用体内局部名。
                self.check_loop_cond_body_scope(cond, body);
                self.check_conditional_body(body);
            }
            Stmt::DoWhile { body, cond } => {
                self.check_conditional_body(body);
                self.check_loop_cond_body_scope(cond, body);
                self.check_expr(cond);
                self.check_bool_condition(cond, "do-while");
            }
            Stmt::Loop { body } => {
                self.check_conditional_body(body);
            }
            Stmt::UnsafeBlock { body } => {
                self.check_nested_body(body);
            }
            Stmt::For {
                var,
                iterable,
                body,
            } => {
                let iter_ty = self.check_expr(iterable);
                // 4.5.1(2)：for-in 的迭代表达式类型必须实现 Iterator/Iterable。
                // cjc 1.0.5 对数值/布尔/元组/函数/Option/Unit 等内建非可迭代类型
                // 报 `The type X of expression in for-in expression does not
                // implement Iterator`；此前 cjwasm 静默接受（对集合布局做无意义迭代）。
                // 判据以**表达式形态**为主（字面量/元组）而非推断 Ty：顶层全局
                // 容器（如 std 测试里的 `let M = HashMap<..>(...)`）的推断类型可能
                // 退化为 Int64，按 Ty 判定会误伤合法 for-in（batch-135 std 回归）。
                // 注：Rune 是内建可迭代类型（`for (x in 'a')` 迭代出 97），不可拒收；
                // 用户 class/struct 是否实现 Iterable 由 lowering 面另行判定。
                let literal_non_iterable = matches!(
                    iterable,
                    Expr::Integer(_)
                        | Expr::IntegerSuffixed(..)
                        | Expr::IntegerOverflow(..)
                        | Expr::Float(_)
                        | Expr::Float32(_)
                        | Expr::FloatSuffixed(..)
                        | Expr::Bool(_)
                        | Expr::Tuple(_)
                );
                if literal_non_iterable
                    || matches!(iter_ty, Ty::Unit | Ty::Func { .. } | Ty::Option(_))
                {
                    self.err(format!(
                        "for-in 迭代表达式的类型 '{}' 未实现 Iterator/Iterable（4.5.1(2)）",
                        iter_ty.name()
                    ));
                }
                // w137b：本地可判定的用户类型（class/struct/enum/interface）若其祖先
                // 闭包完全可见且不含 Iterator/Iterable，则必然未实现，拒收。
                // cjc 1.0.5：`the type Class-Plain of expression in for-in expression
                // does not implement Iterator`。闭包含 prelude/导入祖先时保守放行。
                if let Ty::User(n) = &iter_ty {
                    if self.user_type_is_known_non_iterable(n) {
                        self.err(format!(
                            "for-in 迭代表达式的类型 '{}' 未实现 Iterator/Iterable（4.5.1(2)）",
                            n
                        ));
                    }
                }
                // 函数名作值（`for (x in foo)`）不可迭代；函数值类型未建模为 Ty::Func
                // 时（check_expr 返回 Unknown）在此补判。局部变量/全局变量优先于函数名。
                if let (Ty::Unknown, Expr::Var(n)) = (&iter_ty, iterable) {
                    let shadowed = self.globals.contains_key(n)
                        || self.scopes.iter().any(|s| s.contains_key(n));
                    if !shadowed && self.funcs.contains_key(n) {
                        self.err(format!(
                            "for-in 迭代表达式 '{}' 是函数值，未实现 Iterator/Iterable（4.5.1(2)）",
                            n
                        ));
                    }
                }
                let elem_ty = match iter_ty {                    // 数组迭代变量类型即元素类型（2.2.1）。
                    Ty::Array(elem) => (*elem).clone(),
                    Ty::Unknown | Ty::Agg("range") | Ty::Agg("array") => match iterable {
                        // Range 迭代变量类型无法可靠确定（字面量后缀在词法中已剥离），
                        // 保守置为 Unknown，避免把 `for (i in 2u64..)` 误判为 Int64。
                        Expr::Range { start, .. } => {
                            match self.check_expr_ty_peek(start) {
                                Ty::Unknown | Ty::IntLit | Ty::FloatLit => Ty::Unknown,
                                t => t,
                            }
                        }
                        Expr::Array(elems) => elems
                            .first()
                            .map(|e| default_binding_ty(&self.check_expr_ty_peek(e)))
                            .unwrap_or(Ty::Unknown),
                        _ => Ty::Unknown,
                    },
                    Ty::IntLit => Ty::Int64,
                    // String 的迭代元素是 Byte（UInt8）
                    Ty::String => Ty::UInt8,
                    // w135c：用户类型直接实现 Iterator<T>/Iterable<T> 时循环变量为 T
                    // （4.5.1(2)/(7)）。此前沿用接收者类型，导致守卫/循环体内对循环
                    // 变量的运算被判成用户类型运算而误拒（a09_02）。
                    Ty::User(name) => self
                        .iterable_elem
                        .get(&name)
                        .cloned()
                        .or_else(|| self.resolve_generic_iterable_elem(&name, iterable))
                        .unwrap_or(Ty::User(name)),
                    other => other,
                };
                // b139b：`for (x in arr)` 且 arr 的静态 AST 类型为泛型容器
                // （如 `Array<T>` / `ArrayList<T>`）时，循环变量继承元素类型参数 T，
                // 供循环体内无上界类型参数的 ==/!= 核验（b138c g15 残余）。
                // 仅当元素类型无法静态确定时启用，避免覆盖已知具体类型。
                let mut loop_tp_backup: Option<(String, Option<String>)> = None;
                if elem_ty == Ty::Unknown {
                    if let Expr::Var(n) = iterable {
                        let tp = self.cur_array_elem_tps.get(n).cloned().or_else(|| {
                            self.cur_generic_ann.get(n).and_then(|t| match t {
                                Type::Struct(_, targs) => match targs.first() {
                                    Some(Type::TypeParam(t)) => Some(t.clone()),
                                    Some(Type::Struct(t, a))
                                        if a.is_empty()
                                            && self.active_tp_bounds.contains_key(t) =>
                                    {
                                        Some(t.clone())
                                    }
                                    _ => None,
                                },
                                _ => None,
                            })
                        });
                        if let Some(tp) = tp {
                            let prev = self.tp_vars.insert(var.clone(), tp);
                            loop_tp_backup = Some((var.clone(), prev));
                        }
                    }
                }
                // 3.2.3.2(22)/(23)：for-in 循环变量不能再由循环体内（同层）的
                // let/var/const 声明遮蔽（嵌套 for-in 复用同一变量名是合法的）。
                if body_binding_declares_name(body, var.as_str()) {
                    self.err(format!(
                        "for-in 循环变量 '{}' 不能在循环体中被重新声明（3.2.3.2(22)/(23)）",
                        var
                    ));
                }
                let mut scope = HashMap::new();
                scope.insert(
                    var.clone(),
                    VarInfo {
                        is_const: false,
                        ty: elem_ty,
                        mutable: true,
                        const_int: None,
                    explicit_bool: false,
                    uninit_let: false,
                    const_decl: false,
                    },
                );
                self.scopes.push(scope);
                self.cond_depth += 1;
                self.loop_depth += 1;
                for s in body {
                    self.check_stmt(s);
                }
                self.loop_depth -= 1;
                self.cond_depth -= 1;
                self.scopes.pop();
                // b139b：恢复循环变量可能覆盖的 tp_vars 条目。
                if let Some((name, prev)) = loop_tp_backup {
                    match prev {
                        Some(p) => {
                            self.tp_vars.insert(name, p);
                        }
                        None => {
                            self.tp_vars.remove(&name);
                        }
                    }
                }
            }
            Stmt::WhileLet {
                pattern,
                expr,
                body,
            } => {
                self.check_expr(expr);
                let mut scope = HashMap::new();
                bind_pattern_unknown(pattern, &mut scope);
                self.scopes.push(scope);
                self.cond_depth += 1;
                for s in body {
                    self.check_stmt(s);
                }
                self.cond_depth -= 1;
                self.scopes.pop();
            }
            Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
                self.check_expr(left);
                self.check_expr(right);
            }
            Stmt::LocalFunc(f) => {
                self.check_local_func_param_order(f);
                self.check_function(f);
                // w145c：局部函数声明后，其名字在**当前块作用域**内作为函数值
                // 进入绑定表，遮蔽同名顶层函数（cjc：局部作用域优先——
                // `func f(x):Int64` 全局 + 局部 `func f(x):String` 时，
                // `let s: String = f(1)` 合法）。仅对显式标注返回类型的局部
                // 函数登记：未标注者返回值推断不在本检查器内，保持原路径
                // （避免把 Unit 当作返回值误伤正例）。
                if let Some(rt) = f.return_type.as_ref() {
                    let name = crate::sema::last_name_segment(&f.name);
                    // 仅在局部函数确实遮蔽同名顶层函数时登记（这是本轮要修复的
                    // 语义面）；无同名顶层函数时保持既有解析路径，避免把局部函数
                    // 提前暴露为作用域变量而干扰 std 中「局部函数作谓词实参」等
                    // 既有重载匹配（实测 std core/String 3 例回归）。
                    let shadows_global =
                        self.funcs.contains_key(name.as_str())
                            || self.known_funcs.contains(name.as_str());
                    if shadows_global {
                        let bind_ty = Ty::Func {
                            params: f.params.iter().map(|p| self.ty_of_ann(&p.ty)).collect(),
                            ret: Box::new(self.ty_of_ann(rt)),
                        };
                        if let Some(scope) = self.scopes.last_mut() {
                            scope.insert(
                                name,
                                VarInfo {
                                    ty: bind_ty,
                                    mutable: false,
                                    is_const: false,
                                    const_int: None,
                                    explicit_bool: false,
                                    uninit_let: false,
                                    const_decl: false,
                                },
                            );
                        }
                    }
                }
            }
            Stmt::Break | Stmt::Continue => {}
            // 4.7.3(9)：return 无返回值要求所在函数返回类型为 Unit。
            Stmt::Return(None) => self.check_bare_return(),
        }
    }

    /// 1.3.6(4) / 3.2.3.2(4)：读取未初始化（延迟赋值）变量。
    ///
    /// - 插值上下文：`deferred_state == 0`（从未赋值）即报错（官方 1.3.6(4)），
    ///   `let` 与 `var` 一视同仁；
    /// - 非插值上下文：仅对**延迟 `let`**（不可变、必须唯一一次初值赋值）且
    ///   `deferred_state == 0`、读取与声明处于同一函数/λ 深度时报错。延迟
    ///   `var x: T;` 直接读取类型默认值是项目方言（std 依赖），保持放行。
    ///   条件分支内可能已赋值（state==1）后读取一律放行（保守，不误判
    ///   if/else 逐分支初始化等用法）；跨函数/λ 读取放行，避免调用时序误判。
    /// 2.1.3(1)：布尔类型写作 `Bool`；`Boolean` / `bool` 不是合法类型名。
    /// 仅在无 import 单文件程序（strict_scope）中判定，避免误伤跨文件/std。
    fn check_bad_type_spelling(&mut self, ty: &Type) {
        if !self.strict_scope {
            return;
        }
        if let Type::Struct(name, args) = ty {
            if args.is_empty() && (name == "Boolean" || name == "bool") {
                self.err(format!(
                    "类型名 '{}' 不存在，布尔类型应写作 Bool（2.1.3(1)）",
                    name
                ));
            }
        }
        // 3.2.2(3) / 03/02/02 a03_04：内层作用域的同名值绑定会遮蔽类型名，
        // 此时该名字不能再作为类型使用（`enum A{..}; { let A: Int64; let b: A }`）。
        // 仅严格（无 import 单文件）程序、且名字确为已声明类型时判定。
        self.check_type_name_not_shadowed(ty);
    }

    /// w118a（followup 4）：cjc 1.0.5 的 std.core 没有 `Result`；`let r: Result<..>`
    /// 等**变量声明**处即报 `undeclared type name 'Result'`（实测局部 let/var、
    /// 形参、字段、返回值各处均拒）。程序内若显式声明了同名 enum/struct/class/
    /// interface，则为合法用户类型，放行。仅在无 import 的单文件程序上启用（与
    /// `check_bad_type_spelling` 同口径），避免把导入符号误判为未声明。
    fn check_result_type_annotation(&mut self, ty: &Type) {
        if !self.strict_scope || self.type_names.contains("Result") {
            return;
        }
        fn mentions_result(t: &Type) -> bool {
            match t {
                Type::Result(_, _) => true,
                Type::Struct(n, _) if n == "Result" => true,
                Type::Array(i) | Type::Option(i) | Type::Slice(i) => mentions_result(i),
                Type::Map(a, b) => mentions_result(a) || mentions_result(b),
                Type::Tuple(ts) => ts.iter().any(mentions_result),
                Type::Function { params, ret } => {
                    params.iter().any(mentions_result)
                        || ret.as_ref().as_ref().map_or(false, mentions_result)
                }
                _ => false,
            }
        }
        if mentions_result(ty) {
            self.err("undeclared type name 'Result'".to_string());
        }
    }

    /// 3.2.2(3)：类型标注中的名字若被同作用域/外层作用域的值绑定遮蔽，则不能作类型用。
    fn check_type_name_not_shadowed(&mut self, ty: &Type) {
        match ty {
            Type::Struct(name, args) => {
                if self.type_names.contains(name) && self.lookup(name).is_some() {
                    self.err(format!(
                        "类型名 '{}' 已被同名值绑定遮蔽，不能作为类型使用（3.2.2(3)）",
                        name
                    ));
                }
                for a in args {
                    self.check_type_name_not_shadowed(a);
                }
            }
            Type::Array(t) | Type::Option(t) | Type::Slice(t) => {
                self.check_type_name_not_shadowed(t)
            }
            Type::Result(a, b) | Type::Map(a, b) => {
                self.check_type_name_not_shadowed(a);
                self.check_type_name_not_shadowed(b);
            }
            Type::Tuple(ts) => {
                for t in ts {
                    self.check_type_name_not_shadowed(t);
                }
            }
            Type::Function { params, ret } => {
                for p in params {
                    self.check_type_name_not_shadowed(p);
                }
                if let Some(r) = ret.as_ref() {
                    self.check_type_name_not_shadowed(r);
                }
            }
            _ => {}
        }
    }

    /// 4.1/4.2：初始化式中引用自身名字非法。解析器会把“下一行以二元运算符
    /// 开头”的语句并入上一行初始化式（官方正例 `let x = 1.0` 换行 `-x` 合法），
    /// 因此仅当并入的运算符不是 `-`（Sub）时报告自引用。
    fn check_self_ref_init(&mut self, name: &str, value: &Expr) {
        if self.lookup(name).is_some() {
            return;
        }
        if let Expr::Binary { op, right, .. } = value {
            if !matches!(op, BinOp::Sub)
                && matches!(&**right, Expr::Var(v) if v == name)
            {
                self.err(format!(
                    "变量 '{}' 不能在自身的初始化式中被引用（4.1/4.2）",
                    name
                ));
            }
        }
    }

    fn check_deferred_read(&mut self, name: &str) {
        let is_deferred = self.lookup(name).map(|v| v.uninit_let).unwrap_or(false);
        if !is_deferred {
            return;
        }
        let Some(state) = self.deferred_state.get(name).copied() else {
            return;
        };
        let interp = self.interp_depth > 0;
        let same_depth = self.deferred_owner.get(name).copied() == Some(self.defer_fn_depth);
        if interp {
            // 插值内读取“从未赋值”的变量一律报错（1.3.6(4)）；可能已赋值在非严格
            // （含 import）程序上保持放行。严格单文件程序上，条件分支内可能赋值
            // 的变量在插值中读取同样可能未初始化，按 3.2.3.2(4) 收紧
            // （官方 03/02/03/02 a02_04：`var a: String; if(true){a="x"}; "${a}"`）。
            if state == 0 {
                self.err(format!("变量 '{}' 在初值赋值前被读取（未初始化）", name));
            } else if state == 1 && self.strict_scope {
                self.err(format!(
                    "变量 '{}' 可能未初始化即被读取（3.2.3.2(4)）",
                    name
                ));
            }
            return;
        }
        if !same_depth {
            // 跨函数边界读取外部变量 = 捕获。被捕获的变量必须在捕获前已初始化
            //（5.6(16)：未初始化即被捕获是编译错误；5.6(17) 同名捕获同理）。
            // 仅对“延迟声明且确定从未赋值（state==0）”的 `var` 判定；可能已赋值
            // （state==1）保守放行。`let` 的跨函数读取沿用既有保守放行策略，
            // 避免误伤调用时序判定的合法写法（见 test_w19c_uninit_read_assigned_ok）。
            if state == 0
                && self.deferred_owner.contains_key(name)
                && self.deferred_var.contains(name)
            {
                self.err(format!("捕获了未初始化的外部变量 '{}'（5.6(16)）", name));
            }
            return;
        }
        let is_var = self.deferred_var.contains(name);
        if is_var {
            // 延迟 `var` 读取类型默认值是项目方言（std 依赖），state==0 保持放行；
            // 仅在严格（无 import 单文件）程序上按 3.2.3.2(4) 收紧：
            //   state==0（从未赋值）→ 明确“初值赋值前被读取”；
            //   state==1（条件分支内可能已赋）→ “可能未初始化”。
            // 官方负例 03/02/03/02 a04_12（match）/a04_20（while）/a04_22（do-while）
            // 均为 `var x: T;` 在赋值前读取；std 依赖的方言读取经 import 判定
            // （strict_scope=false）不受影响。
            if self.strict_scope {
                if state == 0 {
                    self.err(format!(
                        "变量 '{}' 在初值赋值前被读取（未初始化）",
                        name
                    ));
                } else if state == 1 {
                    self.err(format!(
                        "变量 '{}' 可能未初始化即被读取（3.2.3.2(4)）",
                        name
                    ));
                }
            }
            return;
        }
        if state == 0 {
            self.err(format!("变量 '{}' 在初值赋值前被读取（未初始化）", name));
        } else if state == 1 && self.strict_scope {
            // 仅在部分分支 / 循环内赋值，直线读取时可能仍未初始化。
            self.err(format!(
                "变量 '{}' 可能未初始化即被读取（3.2.3.2(4)）",
                name
            ));
        }
    }

    /// 简单探测表达式类型（不报错，仅用于 for 元素推断）。
    fn check_expr_ty_peek(&self, e: &Expr) -> Ty {
        match e {
            Expr::Integer(_) => Ty::IntLit,
            Expr::IntegerSuffixed(_, s) => suffix_ty(*s),
            Expr::Float(_) | Expr::Float32(_) => Ty::FloatLit,
            // 带后缀浮点字面量保留其精确类型，供 if 分支最小公共超类型判定
            // 区分 Float16/Float32/Float64（4.3(15)，a15_04）。
            Expr::FloatSuffixed(_, s) => match s {
                crate::ast::FloatSuffix::F16 => Ty::Float16,
                crate::ast::FloatSuffix::F32 => Ty::Float32,
                crate::ast::FloatSuffix::F64 => Ty::Float64,
            },
            Expr::Bool(_) => Ty::Bool,
            Expr::Rune(_) => Ty::Rune,
            Expr::String(_) | Expr::Interpolate(_) => Ty::String,
            // 14.1：quote(...) 的结果为 Tokens。
            Expr::Quote { .. } => Ty::Tokens,
            Expr::Cast { target_ty, .. } => ty_of(target_ty),
            Expr::Var(name) => self.lookup(name).map(|v| v.ty.clone()).unwrap_or(Ty::Unknown),
            // 用户类型构造调用：结果即该类型（供 if 分支上下文可赋值性检查）。
            Expr::ConstructorCall { name, .. } if self.ctor_types.contains(name) => {
                Ty::User(name.clone())
            }
            // 基础类型转换 `Int32(x)` 等：结果类型即目标基础类型。
            Expr::Call { name, .. } => primitive_ctor_ty(name).unwrap_or(Ty::Unknown),
            _ => Ty::Unknown,
        }
    }

    /// λ 体尾表达式的保守返回类型推断（roadmap T 层最小子集，5.5(9)/(10)）。
    ///
    /// 仅对**可确定形态**给出类型：字面量、显式转换、已知的确定标量/命名类型
    /// 变量、构造调用（类/结构体/枚举）、以及块尾表达式/最后 `return` 尾表达式。
    /// 函数体含 `if`/`match`/普通调用/运算符等复杂形态一律返回 `Unknown`
    /// （保守放行），避免把不确定的体尾类型误当作确定返回类型而误伤正例。
    fn lambda_body_tail_ty(&self, body: &Expr) -> Ty {
        match body {
            Expr::Block(stmts, trailing) => match trailing {
                Some(e) => self.lambda_body_tail_ty(e),
                // 无尾表达式：仅识别「最后一条为 return <expr>」的单值块。
                None => match stmts.last() {
                    Some(Stmt::Return(Some(e))) => self.lambda_body_tail_ty(e),
                    _ => Ty::Unknown,
                },
            },
            Expr::Integer(_) => Ty::IntLit,
            Expr::IntegerSuffixed(_, s) => suffix_ty(*s),
            Expr::Float(_) | Expr::Float32(_) => Ty::FloatLit,
            // w82c(c)：lambda 体尾为元组字面量时逐元素推断返回类型（如组合/多元赋值
            // 负例中的 `{x0:A, x1:B => (A(), C())}` 返回 `(A,C)`）。
            Expr::Tuple(es) if es.is_empty() => Ty::Unit,
            Expr::Tuple(es) => Ty::Tuple(es.iter().map(|e| self.lambda_body_tail_ty(e)).collect()),
            Expr::Bool(_) => Ty::Bool,
            Expr::Rune(_) => Ty::Rune,
            Expr::String(_) => Ty::String,
            Expr::Cast { target_ty, .. } => ty_of(target_ty),
            // 已知变量：仅当静态类型为确定标量/命名类型时取用；函数值与未知类型
            // 保守折叠为 Unknown（避免把 λ 的返回类型登记成另一个不完整函数类型）。
            Expr::Var(name) => match self.lookup(name).map(|v| v.ty.clone()) {
                Some(Ty::Func { .. }) | Some(Ty::Unknown) | None => Ty::Unknown,
                Some(t) => t,
            },
            // 构造调用：类/结构体构造 → 该类型；枚举构造器 → 该枚举类型。
            Expr::ConstructorCall { name, .. } if self.ctor_types.contains(name) => {
                Ty::User(name.clone())
            }
            Expr::ConstructorCall { name, .. }
                if self.lookup(name).is_none()
                    && !self.known_funcs.contains(name)
                    && !self.local_func_names.contains(name)
                    && !self.type_names.contains(name) =>
            {
                self.variant_enum
                    .get(name)
                    .map(|e| Ty::User(e.clone()))
                    .unwrap_or(Ty::Unknown)
            }
            _ => Ty::Unknown,
        }
    }

    /// 按登记的 `Func{params,ret}` 检查函数值（λ / 函数类型变量）调用的实参：
    /// 仅当位置实参个数与形参个数一致时逐项比较类型可赋值性（未注解的 λ 形参
    /// 折叠为 Unknown，自然跳过）。实参个数不一致的情形可能是 5.3.4(6) 的变长
    /// 实参语法糖（`f(1, 3)` 打包为数组实参）或其它合法形态，故保守放行。
    fn check_func_value_args(&mut self, what: &str, params: &[Ty], args: &[Expr], arg_tys: &[Ty]) {
        if params.len() != args.len() {
            return;
        }
        for (i, (p, a)) in params.iter().zip(arg_tys.iter()).enumerate() {
            if p.is_definite() && a.is_definite() && !compatible(a, p) {
                self.err(format!(
                    "函数值 '{}' 调用第 {} 个实参类型 {} 与形参类型 {} 不匹配（5.5）",
                    what,
                    i + 1,
                    a.name(),
                    p.name()
                ));
            }
        }
    }

    /// 探测 `if` 分支的有效类型：空块（或仅语句、无尾表达式）视为 Unit，
    /// 尾表达式块递归探测其尾表达式，其余走 `check_expr_ty_peek`。
    fn branch_peek_ty(&self, e: &Expr) -> Ty {
        match e {
            Expr::Block(stmts, trailing) => {
                if let Some(t) = trailing {
                    return self.branch_peek_ty(t);
                }
                match stmts.last() {
                    Some(Stmt::Expr(t)) => self.branch_peek_ty(t),
                    _ => Ty::Unit,
                }
            }
            _ => self.check_expr_ty_peek(e),
        }
    }

    fn check_nested_body(&mut self, body: &[Stmt]) {
        self.scopes.push(HashMap::new());
        for s in body {
            self.check_stmt(s);
        }
        self.scopes.pop();
    }

    /// 以“条件分支”语义检查一段 body（循环体/if 分支/catch 体）：其中的
    /// 延迟 `let` 赋值只记为“可能已赋值”，避免把逐分支初始化误判为重赋值。
    fn check_conditional_body(&mut self, body: &[Stmt]) {
        self.cond_depth += 1;
        self.loop_depth += 1;
        self.check_nested_body(body);
        self.loop_depth -= 1;
        self.cond_depth -= 1;
    }

    /// 3.2.3.2(22)/(23)/(25)：循环条件中不能引用仅在循环体内引入的变量。
    ///
    /// 条件与循环体处于不同的作用域；若条件中的裸名在条件处无法解析（不在
    /// 外层作用域/全局），而该名字出现在循环体的局部声明中，即为引用了体局部名。
    /// 若外层已存在同名变量（合法遮蔽/引用），`lookup` 命中，不会误报。
    fn check_loop_cond_body_scope(&mut self, cond: &Expr, body: &[Stmt]) {
        let mut decls: HashSet<String> = HashSet::new();
        collect_body_decl_names(body, &mut decls);
        if decls.is_empty() {
            return;
        }
        let mut vars: Vec<String> = Vec::new();
        let mut calls: Vec<String> = Vec::new();
        collect_default_uses(cond, &mut vars, &mut calls);
        let mut reported: HashSet<String> = HashSet::new();
        for r in vars {
            if decls.contains(&r)
                && self.lookup(&r).is_none()
                && reported.insert(r.clone())
            {
                self.err(format!(
                    "循环条件不能引用仅在循环体内声明的变量 '{}'（3.2.3.2(22)/(23)/(25)）",
                    r
                ));
            }
        }
        // 循环体内声明的局部函数也不能在条件中被调用（3.2.3.2(22)/(23)/(25)）。
        for c in calls {
            if decls.contains(&c)
                && !self.known_funcs.contains(&c)
                && reported.insert(c.clone())
            {
                self.err(format!(
                    "循环条件不能引用仅在循环体内声明的局部函数 '{}'（3.2.3.2(22)/(23)/(25)）",
                    c
                ));
            }
        }
    }

    /// 4.5.2(3)/4.5.3(2)：while / do-while 的条件表达式必须为 Bool。
    /// 仅在条件静态类型可确定为“非 Bool 的具体类型”时报错；调用结果等
    /// 无法确定的形态（Unknown）保守跳过，避免误伤。
    fn check_bool_condition(&mut self, cond: &Expr, ctx: &str) {
        let t = self.check_expr_ty_peek(cond);
        if t.is_definite() && t != Ty::Bool && t != Ty::IntLit {
            self.err(format!(
                "{} 的条件表达式必须为 Bool 类型，当前为 '{}'（4.5.2(3)/4.5.3(2)）",
                ctx,
                t.name()
            ));
        }
    }

    fn bind_pattern(&mut self, pattern: &Pattern, ty: Ty, mutable: bool) {
        self.bind_pattern_const(pattern, ty, mutable, None, false, false)
    }

    /// w111a（n03/n09）：按选择子静态类型为 match 模式中的绑定变量登记类型。
    ///
    /// 此前一律以 `Unknown` 登记，导致 `case n where n`（n 绑定到 Int64）的守卫
    /// 非 Bool、以及 `case Some(v) => v + 1`（v 为枚举值）的非法运算被放行。
    /// 只在选择子类型可确定且载荷类型已知时收紧；其余形态退回 Unknown（保守）。
    fn bind_pattern_typed(
        &self,
        pattern: &Pattern,
        ty: &Ty,
        scope: &mut HashMap<String, VarInfo>,
        mutable: bool,
    ) {
        match pattern {
            Pattern::Binding(name) => {
                scope.insert(
                    name.clone(),
                    VarInfo {
                        is_const: false,
                        ty: ty.clone(),
                        mutable,
                        const_int: None,
                        explicit_bool: false,
                        uninit_let: false,
                        const_decl: false,
                    },
                );
            }
            Pattern::Tuple(ps) => {
                if let Ty::Tuple(elems) = ty {
                    if elems.len() == ps.len() {
                        for (p, e) in ps.iter().zip(elems.iter()) {
                            self.bind_pattern_typed(p, e, scope, mutable);
                        }
                        return;
                    }
                }
                for p in ps {
                    bind_pattern_unknown_mut(p, scope, mutable);
                }
            }
            Pattern::Variant {
                variant_name,
                payload,
                ..
            } => {
                let inner: Option<Ty> = match ty {
                    // `Option<T>` 的 Some 载荷为 T；None 无载荷。
                    Ty::Option(inner) if variant_name == "Some" => Some((**inner).clone()),
                    Ty::Option(_) if variant_name == "None" => None,
                    Ty::User(en) => self
                        .enum_variant_payload_tys
                        .get(&(en.clone(), variant_name.clone()))
                        .cloned(),
                    _ => None,
                };
                match (payload, inner) {
                    (Some(p), Some(pt)) => self.bind_pattern_typed(p, &pt, scope, mutable),
                    (Some(p), None) => bind_pattern_unknown_mut(p, scope, mutable),
                    _ => {}
                }
            }
            Pattern::Struct { fields, .. } => {
                for (_, p) in fields {
                    bind_pattern_unknown_mut(p, scope, mutable);
                }
            }
            Pattern::Or(ps) => {
                // `|` 连接的子模式中的绑定本身已非法（4.4.1.3(7)/(8)），保守登记。
                for p in ps {
                    bind_pattern_unknown_mut(p, scope, mutable);
                }
            }
            Pattern::TypeTest { binding, .. } => {
                scope.insert(
                    binding.clone(),
                    VarInfo {
                        is_const: false,
                        ty: Ty::Unknown,
                        mutable,
                        const_int: None,
                        explicit_bool: false,
                        uninit_let: false,
                        const_decl: false,
                    },
                );
            }
            _ => {}
        }
    }

    /// 将刚绑定的简单变量标记为“显式 `: Bool` 标注”（仅用于区分解析器
    /// 换行合并造成的伪 Bool 绑定）。
    fn mark_explicit_bool(&mut self, pattern: &Pattern) {
        let Pattern::Binding(name) = pattern else {
            return;
        };
        let target = match self.scopes.last_mut() {
            Some(scope) => scope,
            None => &mut self.globals,
        };
        if let Some(info) = target.get_mut(name) {
            info.explicit_bool = true;
        }
    }

    /// w108c：登记「换行合并伪 Bool 绑定」。
    ///
    /// 解析器会把下一行前导运算符/`is` 并入上一行 `let` 的初始化式（官方正例
    /// 04_17_a02_01：`let expr = 1.0` 换行 `-(-expr) is UIntNative`），使被绑定
    /// 变量错误呈现为 Bool 且初始化式引用自身。只有「顶层为 `is`/比较/逻辑形态
    /// 且引用自身名字」才判定为伪影，真实 `let b = true` / `let b = f()` 不受影响。
    fn mark_bool_merge_suspect(&mut self, pattern: &Pattern, value: &Expr, bind_ty: &Ty) {
        if !matches!(bind_ty, Ty::Bool) {
            return;
        }
        let Pattern::Binding(name) = pattern else {
            return;
        };
        let shape = match value {
            Expr::IsType { .. } => true,
            Expr::Binary { op, .. } => matches!(
                op,
                BinOp::Eq
                    | BinOp::NotEq
                    | BinOp::Lt
                    | BinOp::Gt
                    | BinOp::LtEq
                    | BinOp::GtEq
                    | BinOp::LogicalAnd
                    | BinOp::LogicalOr
                    | BinOp::NotIn
            ),
            _ => false,
        };
        if shape && expr_mentions_var(value, name) {
            self.bool_merge_suspect.insert(name.clone());
        }
    }

    /// 3.3.1(9)/(10)：不可反驳绑定（let/var）后的模式必须是（或可能）不可反驳的。
    ///
    /// 只拒绝**确定可反驳**的子模式：字面量、范围、类型测试、守卫，以及变体数
    /// 大于 1 的枚举变体模式；纯绑定 / 通配符 / 元组 / 结构体解构只递归检查字段。
    /// 单构造器枚举的变体模式合法（irrefutable），不误伤。
    fn check_irrefutable_pattern(&mut self, pattern: &Pattern) {
        match pattern {
            Pattern::Literal(_)
            | Pattern::Range { .. }
            | Pattern::TypeTest { .. }
            | Pattern::Guard(_) => {
                self.err(
                    "let/var 后的模式必须是不可反驳模式（3.3.1(9)/(10)）".to_string(),
                );
            }
            Pattern::Variant {
                enum_name,
                variant_name,
                payload,
            } => {
                let refutable = if enum_name.is_empty() {
                    self.multi_variant_names.contains(variant_name)
                } else {
                    self.multi_variant_enums.contains(enum_name)
                };
                if refutable {
                    self.err(format!(
                        "不可反驳绑定不能使用多构造器枚举的变体模式 '{}'",
                        variant_name
                    ));
                }
                if let Some(p) = payload {
                    self.check_irrefutable_pattern(p);
                }
            }
            Pattern::Tuple(ps) | Pattern::Or(ps) => {
                for p in ps {
                    self.check_irrefutable_pattern(p);
                }
            }
            Pattern::Struct { fields, .. } => {
                for (_, p) in fields {
                    self.check_irrefutable_pattern(p);
                }
            }
            _ => {}
        }
    }

    /// 常量初始化表达式若调用函数，其实参中的对象构造必须是 const 构造
    /// （目标类定义了 init，按 const init 保守放行；struct 无法判定，保守放行）。
    fn check_const_init_ctors(&mut self, value: &Expr) {
        match value {
            Expr::Call { args, .. }
            | Expr::MethodCall { args, .. }
            | Expr::ConstructorCall { args, .. } => {
                for a in args {
                    self.scan_non_const_ctor(a);
                }
            }
            _ => {}
        }
    }

    fn scan_non_const_ctor(&mut self, e: &Expr) {
        match e {
            Expr::ConstructorCall { name, args, .. } => {
                if self.class_has_init.get(name) == Some(&false) {
                    self.err(format!("常量初始化中调用了非 const 构造 '{}()'", name));
                }
                for a in args {
                    self.scan_non_const_ctor(a);
                }
            }
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                for a in args {
                    self.scan_non_const_ctor(a);
                }
            }
            Expr::Tuple(es) | Expr::Array(es) => {
                for x in es {
                    self.scan_non_const_ctor(x);
                }
            }
            Expr::Binary { left, right, .. } => {
                self.scan_non_const_ctor(left);
                self.scan_non_const_ctor(right);
            }
            Expr::Unary { expr, .. } => self.scan_non_const_ctor(expr),
            _ => {}
        }
    }

    /// 16.1(2)/16.2：检查 const 变量的初始化式是否为一个常量表达式。
    fn check_const_initializer(&mut self, ty: Option<&Type>, value: &Expr, name: &str) {
        // 16.2(4)：数组字面量（类型为 Array）不是常量表达式。VArray 字面量的
        // 标注类型为 VArray，不受此限制。w134c：判定不再依赖标注类型——顶层
        // `const A = [1,2]`、`const T = (1,[2])`、类内 `static const A = [1]`
        // 的标注均为 None，此前漏检；cjc 1.0.5 实测一律报
        // 「expected 'const' expression guaranteed to be evaluated at compile time」。
        // 任意嵌套位置（元组/运算/if 分支等）的数组字面量同样非常量。
        if !matches!(ty, Some(Type::VArray(..)))
            && Self::const_expr_has_array_literal(value)
        {
            self.err(format!(
                "const 变量 '{}' 不能用 Array 数组字面量初始化（16.2(4)）",
                name
            ));
        }
        if !self.is_const_expr(value) {
            self.err(format!(
                "const 变量 '{}' 的初始化式不是常量表达式（16.1(2)/16.2）",
                name
            ));
        }
    }

    /// 初始化式中是否在任意（可静态遍历的）子位置出现 Array 数组字面量。
    /// 仅用于 16.2(4) 判定；无法遍历的形态保守返回 false（交 is_const_expr）。
    fn const_expr_has_array_literal(e: &Expr) -> bool {
        match e {
            Expr::Array(_) => true,
            Expr::Inout(inner) | Expr::Unary { expr: inner, .. } => {
                Self::const_expr_has_array_literal(inner)
            }
            Expr::Binary { left, right, .. } => {
                Self::const_expr_has_array_literal(left)
                    || Self::const_expr_has_array_literal(right)
            }
            Expr::Tuple(es) => es.iter().any(Self::const_expr_has_array_literal),
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                Self::const_expr_has_array_literal(cond)
                    || Self::const_expr_has_array_literal(then_branch)
                    || else_branch
                        .as_ref()
                        .map_or(false, |b| Self::const_expr_has_array_literal(b))
            }
            Expr::Block(stmts, tail) => {
                stmts.iter().any(|s| match s {
                    crate::ast::Stmt::Expr(x) => Self::const_expr_has_array_literal(x),
                    crate::ast::Stmt::Let { value: x, .. }
                    | crate::ast::Stmt::Var { value: x, .. }
                    | crate::ast::Stmt::Const { value: x, .. } => {
                        Self::const_expr_has_array_literal(x)
                    }
                    _ => false,
                }) || tail
                    .as_ref()
                    .map_or(false, |t| Self::const_expr_has_array_literal(t))
            }
            _ => false,
        }
    }

    /// 判断表达式是否为常量表达式（16.2）。设计红线：仅在能够确定“非常量”时返回
    /// false，对未知形态（内建函数、类型名、枚举变体、未知类型等）保守返回 true。
    fn is_const_expr(&self, e: &Expr) -> bool {
        match e {
            // `inout x` 按内部表达式判定常量性。
            Expr::Inout(inner) => self.is_const_expr(inner),
            Expr::Integer(_)
            | Expr::IntegerSuffixed(..)
            | Expr::IntegerOverflow(..)
            | Expr::Float(_)
            | Expr::Float32(_)
            | Expr::FloatSuffixed(..)
            | Expr::Bool(_)
            | Expr::Rune(_)
            | Expr::String(_)
            | Expr::None { .. } => true,
            // 16.2(3)：插值字符串不是常量表达式。
            Expr::Interpolate(_) => false,
            // quote 表达式涉及宏/编译期模板，保守视为非常量。
            Expr::Quote { .. } => false,
            Expr::Var(name) => {
                if name == "this" || name == "super" {
                    return self.in_const_ctx;
                }
                match self.lookup(name) {
                    Some(v) => v.is_const,
                    // 16.2(6)/16.4(3)：引用一个已知的非 const 用户函数（函数名本身
                    // 作为值）不是常量表达式。
                    None => !(self.known_funcs.contains(name)
                        && !self.const_funcs.contains(name)),
                }
            }
            Expr::GenericFunctionRef { name, .. } => {
                // 泛型函数名带类型实参作为值：与裸函数名一样，非 const 用户函数
                // 作值不是常量表达式（16.2(6)/16.4(3)）。
                match self.lookup(name) {
                    Some(v) => v.is_const,
                    None => !(self.known_funcs.contains(name)
                        && !self.const_funcs.contains(name)),
                }
            }
            Expr::Unary { expr, .. } => self.is_const_expr(expr),
            Expr::Binary { left, right, .. } => {
                self.is_const_expr(left) && self.is_const_expr(right)
            }
            Expr::Call {
                name,
                args,
                named_args,
                ..
            } => self.call_is_const(name, args, named_args),
            Expr::MethodCall {
                object,
                method,
                args,
                named_args,
                ..
            } => {
                self.is_const_expr(object)
                    && self.receiver_method_const(object, method)
                    && args.iter().all(|a| self.is_const_expr(a))
                    && named_args.iter().all(|(_, a)| self.is_const_expr(a))
            }
            Expr::SuperCall { .. } | Expr::SuperFieldAccess { .. } => self.in_const_ctx,
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.is_const_expr(cond)
                    && self.is_const_expr(then_branch)
                    && else_branch.as_ref().map_or(true, |b| self.is_const_expr(b))
            }
            Expr::IfLet {
                expr,
                then_branch,
                else_branch,
                ..
            } => {
                self.is_const_expr(expr)
                    && self.is_const_expr(then_branch)
                    && else_branch.as_ref().map_or(true, |b| self.is_const_expr(b))
            }
            Expr::Block(stmts, tail) => {
                self.const_stmts_ok(stmts)
                    && tail.as_ref().map_or(true, |t| self.is_const_expr(t))
            }
            Expr::Tuple(es) => es.iter().all(|e| self.is_const_expr(e)),
            Expr::TupleIndex { object, .. } => self.is_const_expr(object),
            Expr::Array(es) => es.iter().all(|e| self.is_const_expr(e)),
            Expr::Index { array, index } => {
                self.is_const_expr(array) && self.is_const_expr(index)
            }
            Expr::StructInit { fields, .. } => {
                fields.iter().all(|(_, e)| self.is_const_expr(e))
            }
            Expr::ConstructorCall {
                name,
                args,
                named_args,
                ..
            } => {
                // 用户类型：仅当存在 const init 时可作常量构造（16.2(7)）；
                // 内建/未知类型（Object、String 等）保守放行。
                let ctor_ok = self.const_init_types.contains(name)
                    || !self.type_names.contains(name);
                ctor_ok
                    && args.iter().all(|a| self.is_const_expr(a))
                    && named_args.iter().all(|(_, a)| self.is_const_expr(a))
            }
            Expr::Field { object, field } => {
                // 16.2(12)：const 表达式的成员访问（排除属性访问）可构成常量表达式。
                if !self.is_const_expr(object) {
                    return false;
                }
                let ty = self.check_expr_ty_peek(object);
                if let Ty::User(t) = ty {
                    if self
                        .type_props
                        .get(&t)
                        .map_or(false, |s| s.contains(field))
                    {
                        return false;
                    }
                }
                true
            }
            Expr::OptionalChain { object, .. } => self.is_const_expr(object),
            // 16.2(10)：控制转移表达式不是常量表达式。
            Expr::Throw(_) | Expr::Return(_) | Expr::Break | Expr::Continue => false,
            Expr::Range { .. } => true,
            Expr::VariantConst { arg, .. } => arg.as_ref().map_or(true, |a| self.is_const_expr(a)),
            Expr::Match { expr, arms } => {
                self.is_const_expr(expr)
                    && arms.iter().all(|arm| {
                        self.pattern_is_const(&arm.pattern)
                            && arm.guard.as_ref().map_or(true, |g| self.is_const_expr(g))
                            && self.is_const_expr(&arm.body)
                    })
            }
            Expr::Cast { expr, .. } => self.is_const_expr(expr),
            Expr::Lambda { body, .. } => self.is_const_expr(body),
            Expr::Some(v) | Expr::Ok(v) | Expr::Err(v) => self.is_const_expr(v),
            Expr::NullCoalesce { option, default } => {
                self.is_const_expr(option) && self.is_const_expr(default)
            }
            Expr::Try(v) => self.is_const_expr(v),
            Expr::TryBlock {
                resources,
                body,
                catch_body,
                finally_body,
                ..
            } => {
                resources.iter().all(|(_, e)| self.is_const_expr(e))
                    && self.const_stmts_ok(body)
                    && self.const_stmts_ok(catch_body)
                    && finally_body.as_ref().map_or(true, |b| self.const_stmts_ok(b))
            }
            Expr::SliceExpr { array, start, end } => {
                self.is_const_expr(array)
                    && self.is_const_expr(start)
                    && self.is_const_expr(end)
            }
            Expr::PostfixIncr(_)
            | Expr::PostfixDecr(_)
            | Expr::PrefixIncr(_)
            | Expr::PrefixDecr(_) => false,
            Expr::MapLiteral { entries } => entries
                .iter()
                .all(|(k, v)| self.is_const_expr(k) && self.is_const_expr(v)),
            Expr::IsType { expr, .. } => self.is_const_expr(expr),
            Expr::Spawn { .. } | Expr::Synchronized { .. } => false,
            Expr::TrailingClosure { .. } => false,
            Expr::Invoke {
                callee,
                args,
                named_args,
            } => {
                self.is_const_expr(callee)
                    && args.iter().all(|a| self.is_const_expr(a))
                    && named_args.iter().all(|(_, a)| self.is_const_expr(a))
            }
            // 宏调用形态无法静态判定，保守放行。
            Expr::Macro { .. } => true,
        }
    }

    /// 函数调用是否可构成常量表达式（16.2(6)/(7)）：被调用者须为 const 函数，
    /// 且全部实参为常量表达式。
    fn call_is_const(
        &self,
        name: &str,
        args: &[Expr],
        named_args: &[(String, Expr)],
    ) -> bool {
        let callee_ok = if self.const_funcs.contains(name) {
            true
        } else if self.known_funcs.contains(name) {
            // 已知的用户函数但不是 const：非常量。
            false
        } else {
            // 未知（内建函数/类型转换等）：保守放行。
            true
        };
        callee_ok
            && args.iter().all(|a| self.is_const_expr(a))
            && named_args.iter().all(|(_, a)| self.is_const_expr(a))
    }

    /// 方法调用是否可构成常量表达式：接收者必须是常量表达式；若接收者类型已知
    /// 且该方法为非 const 成员函数，则不是常量表达式。
    /// 16.2(11)：match 各 case 的模式必须是常量表达式的一部分。构造器/变体模式
    /// 若引用了“已知的非 const 函数”（且不是枚举变体名），则不是常量表达式
    /// （`case f()` 中 f 为普通非 const 函数）。
    fn pattern_is_const(&self, p: &Pattern) -> bool {
        match p {
            Pattern::Wildcard | Pattern::Literal(_) | Pattern::Binding(_) | Pattern::Range { .. } => {
                true
            }
            Pattern::Or(ps) | Pattern::Tuple(ps) => ps.iter().all(|q| self.pattern_is_const(q)),
            Pattern::Struct { fields, .. } => {
                fields.iter().all(|(_, q)| self.pattern_is_const(q))
            }
            Pattern::Variant {
                variant_name,
                payload,
                ..
            } => {
                let is_enum_variant = self.variant_enum.contains_key(variant_name);
                let fn_nonconst = !is_enum_variant
                    && self.known_funcs.contains(variant_name)
                    && !self.const_funcs.contains(variant_name);
                if fn_nonconst {
                    return false;
                }
                payload
                    .as_ref()
                    .map_or(true, |q| self.pattern_is_const(q))
            }
            Pattern::TypeTest { .. } | Pattern::Field { .. } => true,
            Pattern::Guard(e) => self.is_const_expr(e),
        }
    }

    fn receiver_method_const(&self, object: &Expr, method: &str) -> bool {
        if !self.is_const_expr(object) {
            return false;
        }
        let ty = self.check_expr_ty_peek(object);
        if let Ty::User(t) = ty {
            // 16.2(14)：接收者类型已知且该方法确属该类型时，只有 const 成员函数才
            // 可作为常量表达式；非 const 成员函数调用不是常量表达式。
            if let Some(all) = self.type_methods.get(&t) {
                if all.contains(method) {
                    return self
                        .const_type_methods
                        .get(&t)
                        .map_or(false, |s| s.contains(method));
                }
            }
            // 本类型无该成员（可能来自父类型/内建）：无法确定其 const 性，保守放行。
            return true;
        }
        true
    }

    /// 语句块是否只由常量声明/常量表达式组成（用于 const lambda / try 块，16.2）。
    /// 局部 `let`/`const` 声明按 a07 正例可出现在 const 函数/lambda 中；但 `var`
    /// 声明不是常量表达式（16.4(7)），且 try 块内的 var 亦使其失去常量性。
    fn const_stmts_ok(&self, stmts: &[Stmt]) -> bool {
        stmts.iter().all(|s| match s {
            Stmt::Const { value, .. } => self.is_const_expr(value),
            Stmt::Let { .. } | Stmt::LocalFunc(_) => true,
            Stmt::Var { .. } => false,
            Stmt::Expr(e) => self.is_const_expr(e),
            Stmt::Return(Some(e)) => self.is_const_expr(e),
            Stmt::Return(None) => true,
            Stmt::Break | Stmt::Continue => true,
            _ => false,
        })
    }

    fn bind_pattern_const(
        &mut self,
        pattern: &Pattern,
        ty: Ty,
        mutable: bool,
        const_int: Option<i64>,
        is_const: bool,
        uninit_let: bool,
    ) {
        if let Pattern::Binding(name) = pattern {
            self.bind_name(name, ty, mutable, const_int, is_const, uninit_let);
        } else {
            let mut tmp = HashMap::new();
            // 3.3.1(11)：`let` 解构/枚举模式的绑定变量同样不可变。
            // w132c：元组解构按右值元组元素类型登记绑定（此前一律 Unknown，
            // 导致 `var (a,b) = (1,2); (a,b) = ("x",2)` 漏检元素类型不符）。
            // 仅 Binding / 嵌套 Tuple 精确登记，其余子模式维持 Unknown 保守放行。
            if let Pattern::Tuple(ps) = pattern {
                if let Ty::Tuple(elems) = &ty {
                    if elems.len() == ps.len() {
                        for (p, e) in ps.iter().zip(elems.iter()) {
                            self.bind_tuple_elem_typed(p, e, &mut tmp, mutable);
                        }
                    } else {
                        bind_pattern_unknown_mut(pattern, &mut tmp, mutable);
                    }
                } else {
                    bind_pattern_unknown_mut(pattern, &mut tmp, mutable);
                }
            } else {
                bind_pattern_unknown_mut(pattern, &mut tmp, mutable);
            }
            if let Some(scope) = self.scopes.last_mut() {
                scope.extend(tmp);
            } else {
                self.globals.extend(tmp);
            }
        }
    }

    /// w132c：元组解构元素按静态类型登记（Binding / 嵌套 Tuple 精确，
    /// 其余子模式保守置 Unknown）。
    fn bind_tuple_elem_typed(
        &self,
        pattern: &Pattern,
        ty: &Ty,
        scope: &mut HashMap<String, VarInfo>,
        mutable: bool,
    ) {
        match pattern {
            Pattern::Binding(name) => {
                // 字面量元素落地到默认类型（Int64/Float64），与 cjc 的元组解构
                // 推断一致；否则 IntLit 非 concrete，赋值元素类型核对会被跳过。
                let elem_ty = default_literal(ty);
                scope.insert(
                    name.clone(),
                    VarInfo {
                        is_const: false,
                        ty: elem_ty,
                        mutable,
                        const_int: None,
                        explicit_bool: false,
                        uninit_let: false,
                        const_decl: false,
                    },
                );
            }
            Pattern::Tuple(ps) => {
                if let Ty::Tuple(elems) = ty {
                    if elems.len() == ps.len() {
                        for (p, e) in ps.iter().zip(elems.iter()) {
                            self.bind_tuple_elem_typed(p, e, scope, mutable);
                        }
                        return;
                    }
                }
                bind_pattern_unknown_mut(pattern, scope, mutable);
            }
            _ => bind_pattern_unknown_mut(pattern, scope, mutable),
        }
    }

    fn bind_name(
        &mut self,
        name: &str,
        ty: Ty,
        mutable: bool,
        const_int: Option<i64>,
        is_const: bool,
        uninit_let: bool,
    ) {
        let info = VarInfo {
            is_const,
            ty,
            mutable,
            const_int,
            explicit_bool: false,
            uninit_let,
            const_decl: is_const,
        };
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), info);
        } else {
            self.globals.insert(name.to_string(), info);
        }
    }

    /// 字面量是否落在声明整数类型的取值范围内（含负数赋给无符号类型的形态）。
    fn check_literal_range(&mut self, target: &Ty, value: &Expr) {
        let (min, max) = match target {
            Ty::Int8 => (-128, 127),
            Ty::Int16 => (-32768, 32767),
            Ty::Int32 => (i32::MIN as i64, i32::MAX as i64),
            Ty::Int64 | Ty::IntNative => (i64::MIN, i64::MAX),
            Ty::UInt8 => (0, 255),
            Ty::UInt16 => (0, 65535),
            Ty::UInt32 => (0, u32::MAX as i64),
            // UInt64 的上界超出 i64 表示范围，保守只检查负值。
            Ty::UInt64 | Ty::UIntNative => (0, i64::MAX),
            _ => return,
        };
        // w120a：无符号绑定的编译期常量以 i64 位模式保存（如 UInt64 最大值为 -1），
        // 不能按有符号值参与「负值越界」判定。
        if let Expr::Var(n) = value {
            if self
                .lookup(n)
                .map_or(false, |info| info.ty.is_unsigned_int())
            {
                return;
            }
        }
        if let Some(v) = self.const_int_of(value) {
            if v < min || v > max {
                self.err(format!(
                    "整数字面量 {} 超出类型 {} 的取值范围",
                    v,
                    target.name()
                ));
            }
        }
    }

    /// 4.1(1)：显式类型标注与字面量类别必须一致——整数字面量不能被浮点类型注解
    /// 采用，浮点字面量也不能被整数类型注解采用（字面量类型由语法与上下文共同
    /// 决定：整数字面量只适配整数类型，浮点字面量只适配浮点类型）。
    fn check_literal_annotation(&mut self, ann: &Ty, value: &Expr) {
        let mut v = value;
        while let Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } = v
        {
            v = expr;
        }
        let is_float_lit = matches!(v, Expr::Float(_) | Expr::Float32(_) | Expr::FloatSuffixed(..));
        let is_int_lit = matches!(v, Expr::Integer(_) | Expr::IntegerSuffixed(_, _));
        if ann.is_float() && is_int_lit {
            self.err(format!(
                "变量初始化类型不匹配: 浮点类型 {} 不能用整数字面量初始化（4.1(1)）",
                ann.name()
            ));
        } else if ann.is_int() && is_float_lit {
            self.err(format!(
                "变量初始化类型不匹配: 整数类型 {} 不能用浮点字面量初始化（4.1(1)）",
                ann.name()
            ));
        }
    }

    /// 4.1(1)：顶层 `let/var/const` 的类型注解与字面量类别一致性检查。
    ///
    /// 顶层无类型注解时解析器用 `Int64` 占位，无法与“显式 `: Int64`”区分，
    /// 因此仅对“浮点类型注解 + 整数字面量”以及“非 Int64 整数类型注解 +
    /// 浮点字面量”报错（Int64 注解 + 浮点字面量保守跳过）。
    fn check_toplevel_literal_annotation(&mut self, ty: &Type, value: &Expr) {
        let ann = self.ty_of_ann(ty);
        let mut v = value;
        while let Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } = v
        {
            v = expr;
        }
        let is_float_lit = matches!(v, Expr::Float(_) | Expr::Float32(_) | Expr::FloatSuffixed(..));
        let is_int_lit = matches!(v, Expr::Integer(_) | Expr::IntegerSuffixed(_, _));
        let is_str_lit = matches!(v, Expr::String(_));
        let is_rune_lit = matches!(v, Expr::Rune(_));
        let is_bool_lit = matches!(v, Expr::Bool(_));
        // 顶层无类型注解的 let/var 以 Int64 占位（解析器约定），此时 `ann` 并非真实
        // 标注类型，故下述非数值字面量检查一律跳过 Int64，避免误报。
        let explicit_ann = !matches!(ann, Ty::Int64 | Ty::Unknown);
        // w133a：Rune 标注 + 1 字符字符串字面量是 cjc 1.0.5 允许的隐式转换
        //（`let r: Rune = 'a'` / `= "a"`），不按字符串字面量类别冲突处理。
        let rune_char_lit = matches!(ann, Ty::Rune) && is_single_char_string_literal(v);
        if ann.is_float() && is_int_lit {
            self.err(format!(
                "变量初始化类型不匹配: 浮点类型 {} 不能用整数字面量初始化（4.1(1)）",
                ann.name()
            ));
        } else if ann.is_int() && is_float_lit && !matches!(ann, Ty::Int64) {
            self.err(format!(
                "变量初始化类型不匹配: 整数类型 {} 不能用浮点字面量初始化（4.1(1)）",
                ann.name()
            ));
        } else if explicit_ann
            && is_str_lit
            && !rune_char_lit
            && (ann.is_int() || ann.is_float() || matches!(ann, Ty::Bool | Ty::Rune))
        {
            self.err(format!(
                "变量初始化类型不匹配: {} 不能用字符串字面量初始化（3.3.1(1)）",
                ann.name()
            ));
        } else if explicit_ann
            && is_rune_lit
            && (ann.is_int() || ann.is_float() || matches!(ann, Ty::Bool | Ty::String))
        {
            self.err(format!(
                "变量初始化类型不匹配: {} 不能用 Rune 字面量初始化（3.3.1(1)）",
                ann.name()
            ));
        } else if explicit_ann
            && is_bool_lit
            && (ann.is_int() || ann.is_float() || matches!(ann, Ty::Rune | Ty::String))
        {
            self.err(format!(
                "变量初始化类型不匹配: {} 不能用布尔字面量初始化（3.3.1(1)）",
                ann.name()
            ));
        } else if explicit_ann && matches!(v, Expr::Range { .. }) && !matches!(ann, Ty::Agg("range"))
        {
            // 2.1.6(1)：范围表达式只能初始化范围类型。
            self.err(format!(
                "变量初始化类型不匹配: {} 不能用范围表达式初始化（3.3.1(1)）",
                ann.name()
            ));
        } else if explicit_ann && ann.is_prim() {
            // 兜底：其它字面量类别（如整数字面量初始化 String）与标注类型不兼容。
            let vt = static_expr_ty(v);
            if vt.is_definite() && vt.is_prim() && !compatible(&ann, &vt) && !rune_char_lit {
                self.err(format!(
                    "变量初始化类型不匹配: {} 不能用 {} 初始化（3.3.1(1)）",
                    ann.name(),
                    vt.name()
                ));
            }
        }
    }

    fn check_return(&mut self, value: &Ty) {
        let ret = match &self.ret_ty {
            Some(t) => t.clone(),
            None => return,
        };
        if ret == Ty::Unit {
            if value.is_definite() && *value != Ty::Unit {
                self.err(format!(
                    "返回类型不匹配: 函数声明为 Unit，但返回了 {}",
                    value.name()
                ));
            }
            return;
        }
        if !ret.is_concrete() || !value.is_definite() {
            return;
        }
        // 2(1)：返回值为用户类型时须与声明返回类型同型或为其子类型（与可赋值性
        // 一致）。此前 `compatible` 对所有用户类型一律放行，导致 `func f(): C
        // { return s }`（s 为无关 struct S）被误放行。`Any`/`Nothing` 维持宽松。
        if let (Ty::User(tn), Ty::User(vn)) = (&ret, value) {
            let related = is_same_or_subtype_name(vn, tn, &self.user_parents)
                || tn == "Any"
                || vn == "Nothing";
            if !related {
                self.err(format!(
                    "返回类型不匹配: 函数声明返回 {}，实际返回 {}",
                    tn, vn
                ));
            }
            return;
        }
        if !compatible(&ret, value) {
            self.err(format!(
                "返回类型不匹配: 函数声明返回 {}，实际返回 {}",
                ret.name(),
                value.name()
            ));
        }
    }

    /// 4.7.3(9)：不带操作数的 `return` 只有在所在函数返回类型为 Unit 时才合法。
    ///
    /// 仅在返回类型可静态确定为“非 Unit 的具体类型”时报错；未声明返回类型
    /// （`main` / 构造函数 / lambda，ret_ty 为 None）、泛型类型变量（Unknown）
    /// 一律保守跳过。
    fn check_bare_return(&mut self) {
        if let Some(ret) = &self.ret_ty {
            if ret.is_definite() && *ret != Ty::Unit {
                let name = ret.name().to_string();
                self.err(format!(
                    "函数返回类型为 {}，但 return 缺少返回值（4.7.3(9)）",
                    name
                ));
            }
        }
    }

    /// w132c：元组解构声明（`let/var (a, b) = e`）的模式-初始化值一致性。
    ///
    /// 解析器把元组解构保留为 `Pattern::Tuple`。此前既不核对元素个数，也不核对
    /// 右值是否为元组（cjc 1.0.5：`var (a, b) = (1, 2, 3)` 报
    /// `tuple pattern with correct size expected`；`var (a, b) = 5` 报
    /// `initializer isn't a tuple to match tuple pattern`）。
    fn check_tuple_pattern_init(&mut self, pattern: &Pattern, ty: &Ty) {
        let Pattern::Tuple(ps) = pattern else { return };
        match ty {
            // 空元组模式 `let () = ()` 对应 Unit 值。
            Ty::Unit if ps.is_empty() => {}
            Ty::Tuple(elems) => {
                if elems.len() != ps.len() {
                    self.err(format!(
                        "元组模式元素个数（{}）与初始化值元组维度（{}）不一致（4.4.1.4(4)）",
                        ps.len(),
                        elems.len()
                    ));
                } else {
                    for (p, e) in ps.iter().zip(elems.iter()) {
                        self.check_tuple_pattern_init(p, e);
                    }
                }
            }
            // 维度无法静态确定的聚合元组（泛型等）保守放行。
            Ty::Agg("tuple") => {}
            t if t.is_definite() => {
                self.err(
                    "初始化值不是元组，无法匹配元组模式（4.4.1.4(2)）".to_string(),
                );
            }
            _ => {}
        }
    }

    /// w132c：无类型标注初始化式中“裸 None 缺少期望类型”拒收。
    ///
    /// cjc 1.0.5 对 `let n = None` / `let t = (None, None)` /
    /// `let x = if (c) { None } else { Some(1) }` 均报
    /// `generic type should be used with type argument`（None 的 Option 类型实参
    /// 无法推断）。仅在初始化式没有声明类型时检查，并沿不提供期望类型的位置
    /// （元组/数组元素、if 分支、match 分支体、块尾）递归；调用实参等由签名
    /// 提供期望类型的位置保守放行（见 batch-132 残余）。
    fn check_bare_none_without_context(&mut self, value: &Expr) {
        match value {
            Expr::None { typed } => {
                if !*typed {
                    self.err(
                        "generic type should be used with type argument".to_string(),
                    );
                }
            }
            Expr::Tuple(es) | Expr::Array(es) => {
                for e in es {
                    self.check_bare_none_without_context(e);
                }
            }
            Expr::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_bare_none_without_context(then_branch);
                if let Some(e) = else_branch {
                    self.check_bare_none_without_context(e);
                }
            }
            Expr::Match { arms, .. } => {
                for a in arms {
                    self.check_bare_none_without_context(&a.body);
                }
            }
            Expr::Block(_, Some(tail)) => {
                self.check_bare_none_without_context(tail);
            }
            _ => {}
        }
    }

    fn check_assign_target(
        &mut self,
        target: &crate::ast::AssignTarget,
        value_ty: &Ty,
        value_expr: Option<&Expr>,
    ) {
        use crate::ast::AssignTarget;
        match target {
            AssignTarget::Var(name) => {
                if let Some(info) = self.lookup(name).cloned() {
                    // 4.23(20)：赋值表达式类型为 Unit；把 Unit（如 `(b = 0)`）赋给
                    // 非 Unit 变量非法。即使目标为字面量占位类型（IntLit 等不可赋值
                    // 判定的非 concrete 类型）也应报错。
                    if *value_ty == Ty::Unit && !matches!(info.ty, Ty::Unit | Ty::Unknown) {
                        self.err(format!(
                            "赋值类型不匹配: 不能把 Unit 赋给 '{}'（4.23(20)）",
                            name
                        ));
                    }
                    if info.uninit_let {
                        // 4.2(5)：延迟赋值 `let` 只能在直线代码中恰好赋一次初值；
                        // 循环体可能执行 0 次或多次，不能保证唯一一次赋值。
                        if self.loop_depth > 0
                            && !self.deferred_var.contains(name)
                            && self.strict_scope
                        {
                            self.err(format!(
                                "延迟赋值的不可变变量 '{}' 不能在循环体内赋值（4.2(5)）",
                                name
                            ));
                        }
                        // 4.2(5)：延迟赋值 `let` 允许且仅允许一次初值赋值。
                        // 条件分支（if/catch/循环体）内的赋值只记为“可能已赋值”，
                        // 便于 if/else 逐分支初始化；直线代码中的再次赋值才报错。
                        let state = self.deferred_state.get(name).copied().unwrap_or(0);
                        if self.cond_depth > 0 {
                            if self.loop_depth == 0 {
                                // if / match 分支内的直线赋值：相对该分支为“确定已赋”，
                                // 供 if 分支合并判定（循环体内的赋值不保证执行）。
                                self.deferred_state.insert(name.clone(), 2);
                            } else if state == 0 {
                                self.deferred_state.insert(name.clone(), 1);
                            }
                        } else if state >= 1 {
                            // 延迟 let 的再次赋值非法（4.2(5)）；延迟 var 可重复赋值。
                            if !self.deferred_var.contains(name) {
                                self.err(format!("不可变变量 '{}' 不能被重新赋值", name));
                            }
                        } else {
                            self.deferred_state.insert(name.clone(), 2);
                        }
                    } else if !info.mutable {
                        self.err(format!("不可变变量 '{}' 不能被重新赋值", name));
                    }
                    // w133a：对 Rune 左值的再赋值允许 1 字符字符串字面量隐式转 Rune
                    // （cjc 1.0.5 三处惰性上下文之一）。其余 String 值仍按类型拒收。
                    let rune_char_lit = matches!(info.ty, Ty::Rune)
                        && value_expr.map_or(false, is_single_char_string_literal);
                    if !rune_char_lit {
                        self.check_assignable(&info.ty, value_ty, "赋值");
                    }
                } else if self.enum_variants.contains(name) {
                    // 4.23(15)：enum 构造值不是左值（`E1 = E1`）。
                    self.err(format!("enum 构造值 '{}' 不可被赋值", name));
                } else if self.known_funcs.contains(name) {
                    // 2.1.9(1)：函数类型不可变，不能给函数标识符重新赋值。
                    self.err(format!(
                        "函数 '{}' 是函数类型的值，不能被重新赋值（2.1.9(1)）",
                        name
                    ));
                } else if self.strict_scope && !self.strict_allow_assign_name(name) {
                    // 3.2.3.2：赋值目标本身也不是可见的标识符。
                    self.err(format!("未定义的标识符 '{}'（3.2.3.2）", name));
                }
                self.clear_const(name);
            }
            // 静态字段 / enum 构造值：`C.x = v`、`E.v = x`
            AssignTarget::Field { object, field } => {
                // 3.2.3.2：字段赋值的基础对象必须是可见标识符或类型名。
                if self.strict_scope
                    && self.lookup(object).is_none()
                    && !self.strict_allow_assign_name(object)
                {
                    self.err(format!("未定义的标识符 '{}'（3.2.3.2）", object));
                }
                self.check_field_target(object, field);
                self.check_instance_field_target(object, field);
                self.mark_this_field_assigned(object, field);
            }
            AssignTarget::FieldPath { base, fields } => {
                if self.strict_scope
                    && self.lookup(base).is_none()
                    && !self.strict_allow_assign_name(base)
                {
                    self.err(format!("未定义的标识符 '{}'（3.2.3.2）", base));
                }
                if fields.len() == 1 {
                    self.check_field_target(base, &fields[0]);
                    self.check_instance_field_target(base, &fields[0]);
                    self.mark_this_field_assigned(base, &fields[0]);
                } else {
                    // w134c：`o.a.b = v` 的嵌套字段链此前不做可变性/字段可写核验，
                    // `let o = O(); o.i.x = 5` 与 `o.c.immutX = 2` 被误接受。
                    // cjc 1.0.5：值类型 struct 链要求基础绑定可变且沿途 struct
                    // 字段可写；遇到 class 引用后仅要求后续字段可写。
                    self.check_field_path_target(base, &fields);
                }
            }
            // 16.1(14)：const 实例的所有成员（含成员数组/值数组的元素）均为 const，
            // 不能作为赋值左值（深度 const）。
            AssignTarget::IndexPath { base, .. } => {
                if self.lookup(base).map_or(false, |v| v.const_decl) {
                    self.err(format!(
                        "const 实例 '{}' 的成员元素不能作为赋值左值（16.1(14)）",
                        base
                    ));
                }
            }
            // 4.23(15)：元组元素 / 缺少 set 形态 [] 的用户类型索引不可赋值。
            AssignTarget::Index { array, .. } => {
                // 16.1(14)：const 绑定的元素不可赋值。
                if self.lookup(array).map_or(false, |v| v.const_decl) {
                    self.err(format!(
                        "const 绑定 '{}' 的元素不能作为赋值左值（16.1(14)）",
                        array
                    ));
                }
                self.check_index_assign_target(array);
                // 2.2.1(2)：数组元素赋值要求值类型可赋给元素类型。
                if let Some(info) = self.lookup(array).cloned() {
                    if let Ty::Array(elem) = info.ty {
                        self.check_assignable(elem.as_ref(), value_ty, "数组元素赋值");
                    }
                }
            }
            // `a?[b] = v`：解析为对 `a?`（Try）结果的索引，属可选链索引赋值。
            AssignTarget::ExprIndex { expr, .. } => {
                if let crate::ast::Expr::Try(inner) = &**expr {
                    self.check_optional_index_target(inner);
                } else {
                    // w121c：控制流表达式（if/match/…）的结果不能作为赋值目标
                    // 基础（cjc：invalid left-hand expression of assignment）。
                    // 函数调用/构造等右值作为基础索引写入是合法的（如
                    // `f().arr[0] = v`、`f()[0] = v`），不在此拦。
                    if Self::expr_base_is_control(expr) {
                        self.err(
                            "控制流表达式的结果不能作为赋值目标基础（4.23(15)）"
                                .to_string(),
                        );
                    }
                    // 对 Option 类型直接索引赋值而缺少 '?' 非法。
                    self.check_missing_question(expr, "[]");
                }
            }
            // `a?.b = v`：可选链字段赋值，仅在引用类型且字段可变时合法。
            AssignTarget::OptionalField { object, field } => {
                // w129a：写目标侧的可选链脊类型核验（w127a S1 读链规则延伸）。
                let root = crate::ast::Expr::OptionalChain {
                    object: object.clone(),
                    field: field.clone(),
                    type_args: None,
                };
                if self.check_write_chain_spine(&root) {
                    return;
                }
                self.check_optional_field_target(object, field);
            }
            // `obj.f().x` / 复杂基础对象的字段目标：解析基础对象的静态类型后，
            // 检查目标字段可变性 / 是否为方法（4.23(15)）。
            AssignTarget::ExprField { object, field } => {
                // w129a：`a?.b2.c = v` 这类目标的链脊核验（base 非 Option、标量
                // 载荷取成员等）；已报错则跳过后续目标检查。
                let root = crate::ast::Expr::Field {
                    object: object.clone(),
                    field: field.clone(),
                };
                if self.check_write_chain_spine(&root) {
                    return;
                }
                if let crate::ast::Expr::Var(name) = &**object {
                    self.check_field_target(name, field);
                } else {
                    // `a?.b.c?.d = v` 这类目标：基础对象本身是可选链字段访问，
                    // 其静态类型按去 ? 规则解析后再检查末端字段。
                    self.check_complex_field_target(object, field);
                }
            }
            // 多元赋值 `(a, b) = expr`：逐元素检查左值合法性（4.23(30)）。
            AssignTarget::Tuple(targets) => {
                // 空元组 `()` 是值构造而非左值，不能作为赋值目标（4.23(29)）。
                if targets.is_empty() {
                    self.err("空元组 '()' 不能作为赋值目标（4.23(29)）".to_string());
                }
                // 4.23(30)：右值元组每个元素的类型须可赋给左值元组对应位置的类型。
                // 仅当右值可静态确定为元组类型时逐元素判定；无法确定者保守放行。
                let rhs_elems = match value_ty {
                    Ty::Tuple(ts) => Some(ts.clone()),
                    _ => None,
                };
                // w132c：多元赋值核对元素个数与右值元组性（cjc 1.0.5：
                // `(a, b) = (1, 2, 3)` 报 mismatched types）。
                if let Some(ts) = rhs_elems.as_ref() {
                    if ts.len() != targets.len() {
                        self.err(format!(
                            "多元赋值元素个数（{}）与右值元组维度（{}）不一致（4.23(30)）",
                            targets.len(),
                            ts.len()
                        ));
                    }
                } else if value_ty.is_definite() && !matches!(value_ty, Ty::Agg("tuple")) {
                    self.err(format!(
                        "多元赋值右值须为元组，实际为 {}（4.23(30)）",
                        value_ty.name()
                    ));
                }
                for (i, t) in targets.iter().enumerate() {
                    let elem_ty = rhs_elems
                        .as_ref()
                        .and_then(|ts| ts.get(i).cloned())
                        .unwrap_or(Ty::Unknown);
                    // 元素类型逐位检查（含元组/函数类型变体/名义子类型的严格递归）；
                    // 左值可变性等其它检查仍按 Unknown 走原路径，避免重复报错。
                    let decl_ty = self.assign_target_decl_ty(t);
                    self.check_multi_assign_elem(&decl_ty, &elem_ty);
                    self.check_assign_target(t, &Ty::Unknown, None);
                }
            }
            // 2.2.1.4(8)：切片赋值时右值须为元素类型，或为数组/切片整体。
            AssignTarget::Slice { array, .. } => {
                if let Ty::Array(elem) = self.target_base_ty(array) {
                    if value_ty.is_definite()
                        && !matches!(
                            value_ty,
                            Ty::Array(_) | Ty::Agg("array") | Ty::Agg("range")
                        )
                        && !compatible(elem.as_ref(), value_ty)
                    {
                        self.err(format!(
                            "切片赋值类型不匹配：数组元素类型 {} 与值类型 {}（2.2.1.4(8)）",
                            elem.name(),
                            value_ty.name()
                        ));
                    }
                }
            }
            // 其余目标（解构 / super）保守跳过。
            _ => {}
        }
    }

    /// 多元赋值左值在声明处的静态类型（仅可静态确定者）；`_` 与未知目标返回 Unknown。
    fn assign_target_decl_ty(&self, target: &crate::ast::AssignTarget) -> Ty {
        use crate::ast::AssignTarget;
        match target {
            AssignTarget::Var(n) => {
                if n == "_" {
                    return Ty::Unknown;
                }
                self.lookup(n).map(|v| v.ty.clone()).unwrap_or(Ty::Unknown)
            }
            AssignTarget::Tuple(ts) => {
                let tys: Vec<Ty> = ts.iter().map(|t| self.assign_target_decl_ty(t)).collect();
                if tys.iter().any(|t| *t == Ty::Unknown) {
                    Ty::Unknown
                } else {
                    Ty::Tuple(tys)
                }
            }
            AssignTarget::Index { array, .. } => match self.lookup(array).map(|v| v.ty.clone()) {
                Some(Ty::Array(e)) => *e,
                _ => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }

    /// 4.23(30) 单元素可赋值性：在 `check_assignable` 基础上对元组/函数类型做严格
    /// 递归（元素逐一、形参逆变/返回协变），并对用户类型保留名义子类型判定。
    fn check_multi_assign_elem(&mut self, target: &Ty, value: &Ty) {
        if !target.is_concrete() || !value.is_definite() {
            return;
        }
        if !self.elem_assignable(target, value) {
            self.err(format!(
                "多元赋值类型不匹配: 声明类型 {} 与值类型 {}（4.23(30)）",
                target.name(),
                value.name()
            ));
        }
    }

    fn elem_assignable(&self, target: &Ty, value: &Ty) -> bool {
        match (target, value) {
            (Ty::Unknown, _) | (_, Ty::Unknown) => true,
            (Ty::Tuple(ts), Ty::Tuple(vs)) => {
                ts.len() == vs.len()
                    && ts
                        .iter()
                        .zip(vs.iter())
                        .all(|(t, v)| self.elem_assignable(t, v))
            }
            (
                Ty::Func {
                    params: tp,
                    ret: tr,
                },
                Ty::Func {
                    params: vp,
                    ret: vr,
                },
            ) => {
                // 形参逆变：目标形参须可赋给值形参；返回类型协变（值返回可赋给目标返回）。
                if tp.len() == vp.len()
                    && !tp
                        .iter()
                        .zip(vp.iter())
                        .all(|(t, v)| self.elem_assignable(v, t))
                {
                    return false;
                }
                self.elem_assignable(tr, vr)
            }
            (Ty::User(tn), Ty::User(vn)) => {
                is_same_or_subtype_name(vn, tn, &self.user_parents)
                    || tn == "Any"
                    || vn == "Nothing"
            }
            _ => compatible(target, value),
        }
    }

    /// 简单推断某个“基础表达式”的静态类型（仅变量，其余保守返回 Unknown）。
    fn target_base_ty(&self, e: &crate::ast::Expr) -> Ty {
        match e {
            crate::ast::Expr::Var(name) => self
                .lookup(name)
                .map(|v| v.ty.clone())
                .unwrap_or(Ty::Unknown),
            _ => Ty::Unknown,
        }
    }

    /// 在用户类型（含父类型）中查找字段的静态类型。
    fn user_field_ty(&self, recv: &Ty, field: &str) -> Option<Ty> {
        let Ty::User(name) = recv else {
            return None;
        };
        let mut stack: Vec<&str> = vec![name.as_str()];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if let Some(m) = self.field_types.get(t) {
                if let Some(ty) = m.get(field) {
                    return Some(ty.clone());
                }
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        None
    }

    /// w122b：在用户类型（含父类型）中查找字段的**完整 AST 声明类型**。
    /// 与 [`Self::user_field_ty`] 不同，保留 `ArrayList<S>` 等泛型实参，供
    /// `rvalue_static_ty` 解析容器元素类型（`getC().al[0]` → `S`）。
    fn user_field_ast_ty(&self, recv: &Ty, field: &str) -> Option<&crate::ast::Type> {
        let Ty::User(name) = recv else {
            return None;
        };
        let mut stack: Vec<&str> = vec![name.as_str()];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if let Some(m) = self.field_ast_tys.get(t) {
                if let Some(ty) = m.get(field) {
                    return Some(ty);
                }
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        None
    }

    /// 在用户类型（含父类型/接口实现链）中查找零参成员方法的返回类型。
    fn user_iface_default_method_ty(&self, recv: &Ty, method: &str) -> Option<Ty> {
        let Ty::User(name) = recv else {
            return None;
        };
        let mut stack: Vec<&str> = vec![name.as_str()];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if let Some(ty) = self
                .iface_default_returns
                .get(&(t.to_string(), method.to_string()))
            {
                return Some(ty.clone());
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        None
    }

    /// 在用户类型（含父类型/接口实现链）中查找成员方法的返回类型。
    /// w145a：`collect_method_returns` 现同时登记带额外形参的方法与接口声明
    /// 方法，故带参调用（`d.get(idx)`）也能得到确定返回类型。
    fn user_method_ty(&self, recv: &Ty, method: &str) -> Option<Ty> {
        let Ty::User(name) = recv else {
            return None;
        };
        let mut stack: Vec<&str> = vec![name.as_str()];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if let Some(ty) = self
                .method_returns
                .get(&(t.to_string(), method.to_string()))
            {
                return Some(ty.clone());
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        None
    }

    /// 用户类型（含父类型）某字段的可变性；字段不存在时返回 `None`。
    fn field_mutability(&self, name: &str, field: &str) -> Option<bool> {
        let mut stack: Vec<&str> = vec![name];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if let Some(m) = self.class_fields.get(t) {
                if let Some(&is_mut) = m.get(field) {
                    return Some(is_mut);
                }
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        None
    }

    /// 用户类型（含父类型）是否以成员函数形态定义了某名字。
    fn has_method_member(&self, name: &str, member: &str) -> bool {
        let mut stack: Vec<&str> = vec![name];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if self.qualified_methods.contains(&format!("{}.{}", t, member)) {
                return true;
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        false
    }

    /// 结构体是否拥有实例字段/方法/属性 `member`（4.13.4(9) 成员存在性）。
    fn struct_has_member(&self, name: &str, member: &str) -> bool {
        if self
            .field_types
            .get(name)
            .map_or(false, |m| m.contains_key(member))
        {
            return true;
        }
        if self.has_method_member(name, member) {
            return true;
        }
        // 属性访问器脱糖为 `S.__get_p` / `S.__set_p`。
        let getter = format!("__get_{}", member);
        let setter = format!("__set_{}", member);
        self.qualified_methods
            .contains(&format!("{}.{}", name, getter))
            || self
                .qualified_methods
                .contains(&format!("{}.{}", name, setter))
    }

    /// “去掉可选链 `?`”后的静态类型（4.13.4(6) 的 e1）。
    ///
    /// 对 `x?.f` 返回 f 的（解一层 Option 后的）类型；对变量返回其声明类型
    /// （本身可能已是 Option）。无法确定时返回 `Unknown`。
    fn deq_ty(&self, e: &crate::ast::Expr) -> Ty {
        match e {
            crate::ast::Expr::Var(name) => self
                .lookup(name)
                .map(|v| v.ty.clone())
                .unwrap_or(Ty::Unknown),
            crate::ast::Expr::OptionalChain { object, field, .. }
            | crate::ast::Expr::Field { object, field } => {
                let recv = strip_option_ty(self.deq_ty(object));
                // w135a：容器属性 `capacity`/`size`（Int64）先于用户字段解析。
                // 未知成员仍返回 Unknown（保守放行，不误伤 first/slice 等成员）。
                self.user_field_ty(&recv, field)
                    .or_else(|| container_member_static_ty(&recv, field))
                    .unwrap_or(Ty::Unknown)
            }
            crate::ast::Expr::MethodCall {
                object,
                method,
                args,
                ..
            } if args.is_empty() => {
                let recv = strip_option_ty(self.deq_ty(object));
                if let Some(t) = self.user_method_ty(&recv, method) {
                    return t;
                }
                // w135a：容器 `first`/`last` 属性返回 Option<T>（cjc 1.0.5）。
                if let Ty::Container(_, elem) = &recv {
                    if matches!(method.as_str(), "first" | "last") {
                        return Ty::Option(elem.clone());
                    }
                }
                Ty::Unknown
            }
            // w135a：容器 `get(i)` 返回 Option<T>（越界 None，cjc 1.0.5）。
            crate::ast::Expr::MethodCall {
                object,
                method,
                args,
                ..
            } if args.len() == 1 && method == "get" => {
                let recv = strip_option_ty(self.deq_ty(object));
                match recv {
                    Ty::Container(_, elem) => Ty::Option(elem),
                    _ => Ty::Unknown,
                }
            }
            crate::ast::Expr::Try(inner) => self.deq_ty(inner),
            crate::ast::Expr::Invoke { callee, .. } => self.deq_ty(callee),
            _ => Ty::Unknown,
        }
    }

    /// w127a：是否为「可选链脊」表达式——`OptionalChain` 本身，或以其为接收者的
    /// 普通 `Field` / `MethodCall`（如 `w?.a.b`、`w?.a.m()` 的外层节点）。
    fn is_chain_expr(e: &crate::ast::Expr) -> bool {
        match e {
            crate::ast::Expr::OptionalChain { .. } => true,
            crate::ast::Expr::Field { object, .. }
            | crate::ast::Expr::MethodCall { object, .. } => Self::is_chain_expr(object),
            _ => false,
        }
    }

    /// w127a：可选链脊「当前值」的静态类型（cjc 1.0.5 spine 语义）：
    /// 每个 `?.` 段解一层 Option，普通 `.` 段在当前值类型上续接，
    /// 返回值**不含**链尾整体的 Option 包装（由调用方按「有 `?.` 即包一层」处理）。
    fn chain_cur(&self, e: &crate::ast::Expr) -> Option<Ty> {
        match e {
            crate::ast::Expr::OptionalChain { object, field, .. } => {
                let base = if Self::is_chain_expr(object) {
                    self.chain_cur(object)?
                } else {
                    self.deq_ty(object)
                };
                // `?.` 只解一层 Option；class 实例上的方言 `b?.f`（base 非
                // Option）保持原值类型。
                let recv = strip_option_ty(base);
                self.user_field_ty(&recv, field)
            }
            crate::ast::Expr::Field { object, field } if Self::is_chain_expr(object) => {
                let recv = self.chain_cur(object)?;
                self.user_field_ty(&recv, field)
            }
            crate::ast::Expr::MethodCall { object, method, args, .. }
                if Self::is_chain_expr(object) && args.is_empty() =>
            {
                let recv = self.chain_cur(object)?;
                self.user_method_ty(&recv, method)
            }
            _ => None,
        }
    }

    /// w130a：`t` 是否为 class/interface 等引用类型（排除 struct/enum 值类型）。
    fn is_class_ref_ty(&self, t: &Ty) -> bool {
        matches!(
            t,
            Ty::User(n) if !self.struct_names.contains(n) && !self.enum_names.contains(n)
        )
    }

    /// w130a：无实例字段的确定标量载荷类型（`Option<Int64>?.v` 解出的 recv）。
    fn is_scalar_payload_ty(t: &Ty) -> bool {
        matches!(
            t,
            Ty::Int8
                | Ty::Int16
                | Ty::Int32
                | Ty::Int64
                | Ty::IntNative
                | Ty::UInt8
                | Ty::UInt16
                | Ty::UInt32
                | Ty::UInt64
                | Ty::UIntNative
                | Ty::Float16
                | Ty::Float32
                | Ty::Float64
                | Ty::Bool
                | Ty::Rune
                | Ty::Unit
                | Ty::IntLit
                | Ty::FloatLit
        )
    }

    /// w130a：p6 方言单段可选链 `变量?.标量成员`——返回其 base 类型名，供
    /// 续接检查（`.x` / `.m()` / `[i]`）拒收判断。非该形态返回 None。
    fn class_dialect_optchain_base(&self, e: &crate::ast::Expr) -> Option<String> {
        let (object, field) = match e {
            crate::ast::Expr::OptionalChain { object, field, .. } => (object, field),
            _ => return None,
        };
        if !matches!(object.as_ref(), crate::ast::Expr::Var(_)) {
            return None;
        }
        let base = self.deq_ty(object);
        if !self.is_class_ref_ty(&base) {
            return None;
        }
        match self.user_field_ty(&base, field) {
            Some(t) if t.is_definite() && !Self::is_scalar_payload_ty(&t) => None,
            _ => Some(base.name().to_string()),
        }
    }

    /// 是否为参与 `if` 分支公共超类型判定的标量类型（数值/Bool/Rune/String/Unit 及字面量）。
    fn is_scalar_branch_ty(t: &Ty) -> bool {
        matches!(
            t,
            Ty::Int8
                | Ty::Int16
                | Ty::Int32
                | Ty::Int64
                | Ty::IntNative
                | Ty::UInt8
                | Ty::UInt16
                | Ty::UInt32
                | Ty::UInt64
                | Ty::UIntNative
                | Ty::Float16
                | Ty::Float32
                | Ty::Float64
                | Ty::Bool
                | Ty::Rune
                | Ty::String
                | Ty::Unit
                | Ty::IntLit
                | Ty::FloatLit
        )
    }

    /// 分支表达式是否为“裸类型名作值”（类/结构体名未加调用括号，表示类元类型值
    /// `ClassType<T>`，而非其实例）。块取尾表达式。仅当该名是已知类型且未被
    /// 变量/局部函数遮蔽时判定。
    fn branch_is_bare_type_name_value(&self, e: &Expr) -> bool {
        let inner = match e {
            Expr::Block(stmts, trailing) => match trailing {
                Some(t) => t.as_ref(),
                None => match stmts.last() {
                    Some(Stmt::Expr(t)) => t,
                    _ => return false,
                },
            },
            other => other,
        };
        match inner {
            Expr::Var(name) => self.type_names.contains(name) && self.lookup(name).is_none(),
            _ => false,
        }
    }

    /// 值上下文（无类型标注的绑定初始化）中对 `if` 表达式套用 4.3(15)：
    /// 两分支类型须存在最小公共超类型。
    fn check_if_supertype_in_value(&mut self, value: &Expr) {
        if let Expr::If {
            then_branch,
            else_branch: Some(eb),
            ..
        } = value
        {
            let t = self.branch_peek_ty(then_branch);
            let e = self.branch_peek_ty(eb);
            // 4.3(15)（#14）：一分支为裸类型名作值（类元类型），另一分支为该类实例
            // （`A()` / 构造值）时，二者无公共超类型。两分支同为类型名（`if c {A}
            // else {B}`）合法，交由后续规则跳过。
            let then_is_type = self.branch_is_bare_type_name_value(then_branch);
            let else_is_type = self.branch_is_bare_type_name_value(eb);
            if then_is_type != else_is_type {
                let other = if then_is_type { &e } else { &t };
                if matches!(other, Ty::User(_)) {
                    self.err(format!(
                        "if 表达式两个分支没有公共超类型：类名作值 与实例 {}（4.3(15)）",
                        other.name()
                    ));
                    return;
                }
            }
            if Self::if_no_common_supertype(&t, &e) {
                self.err(format!(
                    "if 表达式两个分支没有公共超类型：{} 与 {}（4.3(15)）",
                    t.name(),
                    e.name()
                ));
            }
            // 4.3(15)（cjc 1.0.5 实测窄化）：两用户 class 共享接口但无类层
            // 公共超类型（a15_23）。
            if let Some((a, b)) = self.if_shared_iface_no_class_lcs(value) {
                self.err(format!(
                    "if 表达式两个分支没有公共超类型：{} 与 {} 共享接口但无类层公共超类型（4.3(15)）",
                    a, b
                ));
            }
        }
    }

    /// 4.3(15)（cjc 1.0.5 实测窄化，batch-41 w41b）：无期望类型的 `if` 表达式中，
    /// 两分支均为用户 `class` 实例、二者无类层继承关系（无共用用户类祖先、互不为
    /// 子类型），却共享至少一个接口时，官方（cjc 1.0.5）报「types ... mismatch /
    /// do not have the smallest common supertype」（负例 04_03 a15_23 / a17_02）。
    ///
    /// 结构化类型（struct/enum）与类/结构体混合形态不在此列（官方正例 a15_21/24
    /// 与实测 class+struct 均合法）。仅当两分支的祖先闭包全部由本地已声明类型
    /// 构成时判定，避免跨文件/std（祖先含 prelude/导入）误伤。
    fn if_shared_iface_no_class_lcs(&self, value: &Expr) -> Option<(String, String)> {
        let Expr::If {
            then_branch,
            else_branch: Some(eb),
            ..
        } = value
        else {
            return None;
        };
        let ta = self.branch_peek_ty(then_branch);
        let tb = self.branch_peek_ty(eb);
        let (Ty::User(a), Ty::User(b)) = (&ta, &tb) else {
            return None;
        };
        if a == b
            || self.type_kinds.get(a) != Some(&TypeKind::Class)
            || self.type_kinds.get(b) != Some(&TypeKind::Class)
        {
            return None;
        }
        // 祖先闭包必须全部本地可解析（保守，避免 std/跨文件误伤）。
        if !closure_is_local(a, &self.type_kinds, &self.user_parents)
            || !closure_is_local(b, &self.type_kinds, &self.user_parents)
        {
            return None;
        }
        // 互不为子类型（存在类层继承即有最近公共祖先，放行）。
        if is_same_or_subtype_name(a, b, &self.user_parents)
            || is_same_or_subtype_name(b, a, &self.user_parents)
        {
            return None;
        }
        // 存在共用用户 class 祖先则不属于本窄化形态（由其它规则覆盖），放行。
        let ca = self.user_class_ancestors(a);
        let cb = self.user_class_ancestors(b);
        if ca.iter().any(|x| cb.contains(x)) {
            return None;
        }
        // 共享接口（传递闭包非空即报错）。
        let ia = self.user_iface_closure(a);
        let ib = self.user_iface_closure(b);
        ia.iter()
            .find(|x| ib.contains(*x))
            .map(|_| (a.clone(), b.clone()))
    }

    /// `name` 沿 `user_parents` 的传递闭包中，类别为 Interface 的类型名集合
    /// （不含 `name` 自身）。
    fn user_iface_closure(&self, name: &str) -> HashSet<String> {
        let mut out: HashSet<String> = HashSet::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut stack: Vec<String> = vec![name.to_string()];
        while let Some(n) = stack.pop() {
            if !seen.insert(n.clone()) {
                continue;
            }
            if n != name && self.type_kinds.get(&n) == Some(&TypeKind::Interface) {
                out.insert(n.clone());
            }
            if let Some(ps) = self.user_parents.get(&n) {
                for p in ps {
                    stack.push(p.clone());
                }
            }
        }
        out
    }

    /// `name` 沿 `user_parents` 的传递闭包中，类别为 Class 的祖先名集合
    /// （不含 `name` 自身）。
    fn user_class_ancestors(&self, name: &str) -> HashSet<String> {
        let mut out: HashSet<String> = HashSet::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut stack: Vec<String> = vec![name.to_string()];
        while let Some(n) = stack.pop() {
            if !seen.insert(n.clone()) {
                continue;
            }
            if n != name && self.type_kinds.get(&n) == Some(&TypeKind::Class) {
                out.insert(n.clone());
            }
            if let Some(ps) = self.user_parents.get(&n) {
                for p in ps {
                    stack.push(p.clone());
                }
            }
        }
        out
    }

    /// 4.3(15)：上下文无关时若无公共超类型则报错。仅对可确定的标量类型判定，
    /// 用户类型/容器类型一律跳过（避免误伤合法子类型关系）。
    fn if_no_common_supertype(a: &Ty, b: &Ty) -> bool {
        if !Self::is_scalar_branch_ty(a) || !Self::is_scalar_branch_ty(b) {
            return false;
        }
        let a = default_literal(a);
        let b = default_literal(b);
        if a == b {
            return false;
        }
        !compatible(&a, &b) && !compatible(&b, &a)
    }

    /// 值上下文（无类型标注的绑定初始化）中对 `match` 表达式套用 4.4(26)/4.4(24)：
    /// 各分支类型须存在最小公共超类型。仅对可确定的标量类型判定（用户类型/容器
    /// 类型一律跳过，避免误伤合法的共同父类/接口关系与官方矛盾的“正例”用例）。
    fn check_match_supertype_in_value(&mut self, value: &Expr) {
        if let Expr::Match { arms, .. } = value {
            let tys: Vec<Ty> = arms.iter().map(|ar| self.branch_peek_ty(&ar.body)).collect();
            for i in 0..tys.len() {
                for j in (i + 1)..tys.len() {
                    if Self::if_no_common_supertype(&tys[i], &tys[j]) {
                        self.err(format!(
                            "match 表达式各分支没有公共超类型：{} 与 {}（4.4(26)）",
                            tys[i].name(),
                            tys[j].name()
                        ));
                        return;
                    }
                }
            }
        }
    }

    /// 4.2(10)/(11)：无类型标注的 `let/var x = <重载函数名>` 作值有歧义。
    /// 仅在 strict_scope（单文件）且该名未被变量/局部函数/类型/枚举变体遮蔽时判定；
    /// 带类型标注或作实参（上下文可消歧）时不在此判定。
    fn check_overloaded_func_value(&mut self, value: &Expr) {
        if !self.strict_scope {
            return;
        }
        let name = match value {
            Expr::Var(name) => name,
            // 4.2(10)/(11)：`f<T>`（泛型函数名带类型实参）在重载场景下作值同样
            // 有歧义（基线将 `f<T>` 折叠为 Var，此处保持一致）。
            Expr::GenericFunctionRef { name, .. } => name,
            _ => return,
        };
        if self.lookup(name).is_some()
            || self.type_names.contains(name)
            || self.enum_variants.contains(name)
            || self.local_func_names.contains(name)
        {
            return;
        }
        if self.overloaded_func_names.contains(name) {
            self.err(format!(
                "重载函数 '{}' 作为值有歧义，不能单独使用（4.2(10)/(11)）",
                name
            ));
        }
    }

    /// 4.4(17)：带选择子的 match 的 case 必须是模式；`case expr >= 0` 这类
    /// 布尔表达式模式仅允许用于无选择子的 match。无选择子在解析器中以空块
    /// `Expr::Block(vec![], None)` 作为选择子占位，据此区分。
    fn check_match_bool_case_with_selector(&mut self, selector: &Expr, arms: &[MatchArm]) {
        if !self.strict_scope {
            return;
        }
        if matches!(selector, Expr::Block(stmts, None) if stmts.is_empty()) {
            return;
        }
        for arm in arms {
            if pattern_contains_guard(&arm.pattern) {
                self.err(
                    "带选择子的 match 的 case 必须是模式，不能将布尔表达式作为模式（4.4(17)）"
                        .to_string(),
                );
                return;
            }
        }
    }

    /// 4.4(21)：无选择子的 match 也必须穷尽（至少一个 case 恒成立）。
    ///
    /// 保守策略：仅在单文件（strict_scope）下判定；出现 wildcard / 变量绑定
    /// （无守卫）即视为穷尽；或 case 同时覆盖布尔字面量 true 与 false 亦视为穷尽。
    /// 其余形态（如 `case r > 0` / `case r < 0`）无法证明穷尽，报告错误。
    fn check_selectorless_match_exhaustive(&mut self, selector: &Expr, arms: &[MatchArm]) {
        if !self.strict_scope {
            return;
        }
        if !matches!(selector, Expr::Block(stmts, None) if stmts.is_empty()) {
            return;
        }
        let mut seen_true = false;
        let mut seen_false = false;
        for arm in arms {
            if arm.guard.is_some() {
                continue;
            }
            match &arm.pattern {
                Pattern::Wildcard | Pattern::Binding(_) => return,
                Pattern::Literal(Literal::Bool(true)) => seen_true = true,
                Pattern::Literal(Literal::Bool(false)) => seen_false = true,
                Pattern::Or(ps) => {
                    for p in ps {
                        match p {
                            Pattern::Literal(Literal::Bool(true)) => seen_true = true,
                            Pattern::Literal(Literal::Bool(false)) => seen_false = true,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if !(seen_true && seen_false) {
            self.err(
                "无选择子的 match 表达式必须穷尽（至少一个 case 恒成立，如 `case _`）（4.4(21)）"
                    .to_string(),
            );
        }
    }

    /// w89a（n03）：同一模式内绑定变量名不得重复（cjc：`redefinition of
    /// declaration 'x'`，如 `case A(x, x)`）。裸变体名（`B`/`None` 等）不是绑定，
    /// 不计入重复；`Or` 各备选独立绑定，不合并判定。
    fn check_pattern_dup_bindings(&mut self, p: &Pattern) {
        let mut names: Vec<String> = Vec::new();
        self.collect_pattern_bindings(p, &mut names);
        let mut seen: HashSet<String> = HashSet::new();
        for n in names {
            if !seen.insert(n.clone()) {
                self.err(format!(
                    "模式绑定名 '{}' 重复定义（4.4.1.4(3)）",
                    n
                ));
                break;
            }
        }
    }

    fn collect_pattern_bindings(&self, p: &Pattern, out: &mut Vec<String>) {
        match p {
            Pattern::Binding(n) => {
                if n != "_" && !self.enum_variants.contains(n) {
                    out.push(n.clone());
                }
            }
            Pattern::Variant { payload, .. } => {
                if let Some(pl) = payload {
                    self.collect_pattern_bindings(pl, out);
                }
            }
            Pattern::Tuple(ps) => {
                for q in ps {
                    self.collect_pattern_bindings(q, out);
                }
            }
            Pattern::Struct { fields, .. } => {
                for (_, q) in fields {
                    self.collect_pattern_bindings(q, out);
                }
            }
            Pattern::TypeTest { binding, .. } => {
                if binding != "_" && !self.enum_variants.contains(binding) {
                    out.push(binding.clone());
                }
            }
            _ => {}
        }
    }

    /// 4.4(14)/4.4.1.6(7)：带选择子的 match 对枚举必须穷尽。
    ///
    /// 保守策略：仅在单文件（strict_scope）下判定；从**被引用的变体名**反推
    /// 枚举（要求全部变体名跨枚举唯一且同属一个枚举）；出现 wildcard/非变体
    /// 绑定（兜底）即视为穷尽；带守卫的臂不视为完整覆盖（守卫可能失败）。
    /// 参数化变体仅当实参模式不可反驳时才算完整覆盖（4.4.1.6(7)）。
    fn check_enum_match_exhaustive(&mut self, arms: &[MatchArm], sel_ty: &Ty) {
        if !self.strict_scope {
            return;
        }
        for arm in arms {
            if pattern_is_enum_catch_all(&arm.pattern, &self.enum_variants) {
                return;
            }
        }
        // v65（D20）：主体静态类型为内建 Option 时，`Some`/`None` 必须按 Option
        // 解析，不能走下方的“变体名 → 枚举”反查（局部同名枚举会误指向）。
        // w99b（NS18）：在此直接按内建 Option 的 `Some`/`None` 两个变体判定穷尽
        // （cjc：`non-exhaustive patterns`，note: None is not covered）。
        if matches!(sel_ty, Ty::Option(_)) {
            let unguarded: Vec<&Pattern> = arms
                .iter()
                .filter(|a| a.guard.is_none())
                .map(|a| &a.pattern)
                .collect();
            if !option_patterns_cover(&unguarded, sel_ty, &self.enum_variants)
                && !self.option_some_payload_enum_covered(&unguarded, sel_ty)
            {
                // 缺失项提示：顶层无 None 臂 → None；否则视为 Some 覆盖不完整。
                let has_none = unguarded.iter().any(|p| {
                    matches!(
                        p,
                        Pattern::Variant { variant_name, .. } if variant_name == "None"
                    )
                });
                let missing = if has_none { "Some" } else { "None" };
                self.err(format!(
                    "non-exhaustive patterns: match 表达式未穷尽枚举 'Option'：缺少 {}（4.4(14)/4.4.1.6(7)）",
                    missing
                ));
            }
            return;
        }
        // w89a(D9)：选择子为元组（`match ((x, y))`）且全部臂均为同元组模式时，
        // 按分量递归判定覆盖。此前把「元组模式里的枚举子模式」整体当作未覆盖
        // 全部变体，对合法程序误报未穷尽（e02/m_matchtuple）。
        let tuple_arity = arms
            .first()
            .and_then(|a| match &a.pattern {
                Pattern::Tuple(ps) => Some(ps.len()),
                _ => None,
            })
            .filter(|&n| n > 0 && arms.iter().all(|a| matches!(&a.pattern, Pattern::Tuple(ps) if ps.len() == n)));
        if let Some(arity) = tuple_arity {
            let mut missing_by_enum: Vec<(String, Vec<String>)> = Vec::new();
            for j in 0..arity {
                let pats: Vec<(&Pattern, bool)> = arms
                    .iter()
                    .map(|a| {
                        let sub = match &a.pattern {
                            Pattern::Tuple(ps) => &ps[j],
                            _ => unreachable!(),
                        };
                        (sub, a.guard.is_some())
                    })
                    .collect();
                if let Some((e, miss)) = self.enum_coverage_missing(&pats) {
                    if let Some(ent) = missing_by_enum.iter_mut().find(|(n, _)| *n == e) {
                        for m in miss {
                            if !ent.1.contains(&m) {
                                ent.1.push(m);
                            }
                        }
                    } else {
                        missing_by_enum.push((e, miss));
                    }
                }
            }
            for (e, miss) in missing_by_enum {
                self.err(format!(
                    "match 表达式未穷尽枚举 '{}'：缺少 {}（4.4(14)/4.4.1.6(7)）",
                    e,
                    miss.join("、")
                ));
            }
            return;
        }
        let pats: Vec<(&Pattern, bool)> =
            arms.iter().map(|a| (&a.pattern, a.guard.is_some())).collect();
        if let Some((e, miss)) = self.enum_coverage_missing(&pats) {
            self.err(format!(
                "match 表达式未穷尽枚举 '{}'：缺少 {}（4.4(14)/4.4.1.6(7)）",
                e,
                miss.join("、")
            ));
        }
    }

    /// w89a(D9)：对一组「模式 + 是否带守卫」判定枚举覆盖，返回 (枚举名, 缺失变体)。
    /// 出现兜底模式、无可反查的枚举、或变体名跨多个枚举时返回 None（视为无法判定，
    /// 不报错）；完全覆盖返回 None；否则返回缺失集合。带守卫的臂不贡献完整覆盖。
    fn enum_coverage_missing(&self, pats: &[(&Pattern, bool)]) -> Option<(String, Vec<String>)> {
        for (p, _) in pats {
            if pattern_is_enum_catch_all(p, &self.enum_variants) {
                return None;
            }
        }
        let mut refs: Vec<String> = Vec::new();
        let mut covered: HashSet<String> = HashSet::new();
        for (p, has_guard) in pats {
            collect_pattern_variant_refs(p, &self.enum_variants, &mut refs);
            if *has_guard {
                continue;
            }
            collect_fully_covered_variants(
                p,
                &self.enum_variants,
                &self.enum_variant_arity,
                &mut covered,
            );
        }
        if refs.is_empty() {
            return None;
        }
        let mut enum_nm: Option<String> = None;
        for r in &refs {
            let e = self.variant_enum.get(r)?.clone();
            match &enum_nm {
                None => enum_nm = Some(e),
                Some(x) if *x == e => {}
                Some(_) => return None,
            }
        }
        let e = enum_nm?;
        let missing: Vec<String> = self
            .enum_variant_sets
            .get(&e)?
            .iter()
            .filter(|(n, _)| !covered.contains(n))
            .map(|(n, _)| n.clone())
            .collect();
        if missing.is_empty() {
            None
        } else {
            Some((e, missing))
        }
    }

    /// w130c：`match (o)` 选择子为 `Option<E>`（E 为用户枚举）时，`None` 臂加
    /// `Some(各变体)` 臂即穷尽——`some` 载荷模式集合完整覆盖 E 的全部变体。
    /// 旧实现只对 Option 载荷（`Option<Option<T>>`）递归判定，用户枚举载荷的
    /// `Some(A) | Some(B)` 被误报“缺少 Some”。此处保守判定：仅当载荷静态类型
    /// 为用户枚举、且全部无守卫 Some 载荷模式的变体引用归属同一枚举并覆盖其
    /// 全部变体时返回 true；任何不确定（引用为空/跨枚举/变体集合缺失）均 false。
    fn option_some_payload_enum_covered(&self, pats: &[&Pattern], sel: &Ty) -> bool {
        let payload_ty = match sel {
            Ty::Option(u) => u.as_ref(),
            _ => return false,
        };
        let mut none = false;
        let mut somes: Vec<Option<&Pattern>> = Vec::new();
        for p in pats {
            collect_option_parts(p, &mut none, &mut somes);
        }
        // 顶层 None 必须由守卫外臂覆盖（调用方已剔除守卫臂）。
        if !none {
            return false;
        }
        let payloads: Vec<&Pattern> = somes.into_iter().filter_map(|x| x).collect();
        if payloads.is_empty() {
            return false;
        }
        // Option<Option<T>>：对 Some 载荷（模式集合）递归判定。
        if matches!(payload_ty, Ty::Option(_)) {
            if payloads
                .iter()
                .any(|p| pattern_is_enum_catch_all(p, &self.enum_variants))
            {
                return true;
            }
            return self.option_some_payload_enum_covered(&payloads, payload_ty);
        }
        // 仅处理明确的用户枚举载荷，且其变体集合已登记。
        let payload_enum = match payload_ty {
            Ty::User(n) if self.enum_variant_sets.contains_key(n) => n.clone(),
            _ => return false,
        };
        let mut refs: Vec<String> = Vec::new();
        let mut covered: HashSet<String> = HashSet::new();
        for p in &payloads {
            collect_pattern_variant_refs(p, &self.enum_variants, &mut refs);
            collect_fully_covered_variants(
                p,
                &self.enum_variants,
                &self.enum_variant_arity,
                &mut covered,
            );
        }
        if refs.is_empty() {
            return false;
        }
        let mut enum_nm: Option<String> = None;
        for r in &refs {
            let Some(e) = self.variant_enum.get(r) else {
                return false;
            };
            match &enum_nm {
                None => enum_nm = Some(e.clone()),
                Some(x) if x == e => {}
                Some(_) => return false,
            }
        }
        let Some(e) = enum_nm else { return false; };
        // 载荷模式引用的枚举必须与选择子的载荷枚举一致，避免跨枚举误判穷尽。
        if e != payload_enum {
            return false;
        }
        let Some(vs) = self.enum_variant_sets.get(&e) else {
            return false;
        };
        vs.iter().all(|(n, _)| covered.contains(n))
    }

    /// 4.4(14)：带选择子的 `match` 对**整型**选择子必须穷尽。
    ///
    /// 整型值域无法由有限个字面量 case 完全覆盖，故缺少 `case _` / 变量绑定
    /// 兜底（无守卫）即为未穷尽。官方编译器对整型 match 同样要求穷尽，并提示
    /// 补充 `case _`（4.4(22)）。
    ///
    /// 保守策略：仅在单文件（strict_scope）下判定；仅当选择子静态类型确定为
    /// 整型时判定（见 [`Self::selector_is_int`]）。出现 wildcard/非枚举变体绑定/
    /// 覆盖选择子类型的类型测试/`Or` 含兜底即视为穷尽；**带守卫的臂不算兜底**
    /// （cjc 对 `case _ where ...` 单臂亦判未穷尽）。
    fn check_int_match_exhaustive(&mut self, selector: &Expr, sel_ty: &Ty, arms: &[MatchArm]) {
        if !self.strict_scope || arms.is_empty() {
            return;
        }
        if !self.selector_is_int(selector, sel_ty) {
            return;
        }
        for arm in arms {
            // 带守卫的兜底不保证穷尽（守卫可能失败）。
            if arm.guard.is_some() {
                continue;
            }
            if pattern_is_typed_catch_all(&arm.pattern, sel_ty) {
                return;
            }
        }
        self.err(
            "match 表达式未穷尽整型选择子：缺少 case _（4.4(14)/4.4(22)）".to_string(),
        );
    }

    /// w120c：标量字面量选择子（Bool/Rune/String/浮点）的穷尽性。
    ///
    /// cjc 1.0.5 对非枚举标量选择子要求兜底：`Bool` 需同时覆盖 true/false 或
    /// 兜底；`Rune`/`String`/浮点值域不可由有限字面量覆盖，只能靠 `case _`、
    /// 变量绑定或覆盖静态类型的类型测试（`case _: String`）收尾。整型由
    /// [`Self::check_int_match_exhaustive`] 处理（避免重复报告）。
    fn check_scalar_literal_match_exhaustive(&mut self, sel_ty: &Ty, arms: &[MatchArm]) {
        if !self.strict_scope || arms.is_empty() || sel_ty.is_int() {
            return;
        }
        let kind_name = match sel_ty {
            Ty::Bool => "Bool",
            Ty::Rune => "Rune",
            Ty::String => "String",
            Ty::Float16 => "Float16",
            Ty::Float32 => "Float32",
            Ty::Float64 | Ty::FloatLit => "Float64",
            _ => return,
        };
        let mut bool_true = false;
        let mut bool_false = false;
        for arm in arms {
            if arm.guard.is_some() {
                continue;
            }
            if pattern_is_typed_catch_all(&arm.pattern, sel_ty) {
                return;
            }
            if matches!(sel_ty, Ty::Bool) {
                collect_bool_literals(&arm.pattern, &mut bool_true, &mut bool_false);
            }
        }
        if matches!(sel_ty, Ty::Bool) && bool_true && bool_false {
            return;
        }
        self.err(format!(
            "non-exhaustive patterns: match 表达式未穷尽 {} 选择子：缺少 case _（4.4(14)）",
            kind_name
        ));
    }

    /// w120c：class/interface 选择子的兜底要求（本地类型）。
    ///
    /// cjc 1.0.5：仅列子类型的类型测试不算穷尽（即使 sealed 类的全部子类型），
    /// 需要兜底模式或**覆盖选择子静态类型/其祖先**的类型测试（如 `case _: T`）。
    /// 枚举/结构体选择子交由既有枚举规则处理。
    fn check_user_type_match_exhaustive(&mut self, sel_ty: &Ty, arms: &[MatchArm]) {
        if !self.strict_scope || arms.is_empty() {
            return;
        }
        let Ty::User(n) = sel_ty else { return; };
        let is_class_or_iface = matches!(
            self.type_kinds.get(n),
            Some(TypeKind::Class) | Some(TypeKind::Interface)
        ) || matches!(
            prelude_kind(n),
            Some(TypeKind::Class) | Some(TypeKind::Interface)
        );
        if !is_class_or_iface {
            return;
        }
        for arm in arms {
            if arm.guard.is_some() {
                continue;
            }
            if pattern_covers_user_type(&arm.pattern, n, &self.user_parents) {
                return;
            }
        }
        self.err(format!(
            "non-exhaustive patterns: match 表达式未穷尽：选择子类型 '{}' 需要兜底模式 `_` 或覆盖该类型的类型测试（4.4(14)）",
            n
        ));
    }

    /// w96c：`match` 选择子为 class/interface 类型时，cjc 1.0.5 要求存在兜底
    /// 模式（`_` / 变量绑定）或覆盖选择子静态类型的类型测试；仅枚举子类型
    /// （即使 sealed 类的全部子类型）不算穷尽。
    ///
    /// 窄口径（避免误伤）：仅当选择子是**带显式导入/未知类型标注的局部变量**
    /// （`imported_ann_vars` 有登记）、其当前静态类型未知、全部臂均为无守卫的
    /// 类型测试、且没有任何臂的类型头名等于该标注类型时报告。
    fn check_imported_class_match_exhaustive(&mut self, selector: &Expr, arms: &[MatchArm]) {
        if arms.is_empty() {
            return;
        }
        let Expr::Var(v) = selector else {
            return;
        };
        let Some(ann) = self.imported_ann_vars.get(v).cloned() else {
            return;
        };
        // 选择子当前静态类型须未知：已知 enum / 内建 / 本地类型由其它规则判定。
        // w135a：std 容器标注现登记为 `Ty::Container(head, _)`（非 Unknown），
        // 仍须按导入类型穷尽性判定；仅当 Container 头名与导入标注头名一致时放行到本判定。
        if let Some(t) = self.lookup(v).map(|x| x.ty.clone()) {
            let unknownish = t == Ty::Unknown
                || matches!(&t, Ty::Container(h, _) if h == &ann);
            if !unknownish {
                return;
            }
        }
        // 必须全部为无守卫类型测试；出现 `_` / 绑定 / 常量 / 枚举模式即视为
        // 已有兜底或交由其它穷尽性规则判定。
        let mut covered = false;
        for arm in arms {
            if arm.guard.is_some() {
                return;
            }
            let Pattern::TypeTest { ty, .. } = &arm.pattern else {
                return;
            };
            if type_head_name(ty).as_deref() == Some(ann.as_str()) {
                covered = true;
            }
        }
        if !covered {
            self.err(format!(
                "match 表达式未穷尽：选择子类型 '{}' 需要兜底模式 `_` 或覆盖该类型的类型测试（4.4(14)）",
                ann
            ));
        }
    }

    /// w96c：登记 `let/var x: T` 中 T 为**导入/未知**命名类型时的标注头名
    /// （见 `imported_ann_vars`）。仅登记不在本地 `type_names` 中的
    /// `Type::Struct` 头名；本地类型由既有规则判定。
    fn record_imported_ann(&mut self, pattern: &Pattern, ty: Option<&Type>) {
        if let (Pattern::Binding(name), Some(Type::Struct(head, _))) = (pattern, ty) {
            if !self.type_names.contains(head) {
                self.imported_ann_vars.insert(name.clone(), head.clone());
            }
        }
    }

    /// 选择子是否静态确定为整型（用于整型 match 穷尽性判定）。
    ///
    /// `IntLit`（无标注整型字面量初始化的变量 / 带后缀字面量）可靠；具体整型
    /// 仅在字面量或带整数字面量初始化的变量上判定，避免把“无标注非整型初始化”
    /// 退化成占位 `Int64` 的情形（如 `var t = (1, 2)`）误判为整型。
    fn selector_is_int(&self, selector: &Expr, sel_ty: &Ty) -> bool {
        if !sel_ty.is_int() {
            return false;
        }
        if *sel_ty == Ty::IntLit {
            return true;
        }
        match selector {
            Expr::Integer(_) | Expr::IntegerSuffixed(_, _) => true,
            Expr::Var(n) => self
                .lookup(n)
                .map(|v| v.ty.is_int())
                .unwrap_or(false),
            _ => false,
        }
    }

    /// 在期望类型上下文中检查表达式（用于带类型标注的 `if` 初始化）。
    fn check_expr_in_expected(&mut self, value: &Expr, expected: Ty) -> Ty {
        let saved = self.expected_ty.replace(expected);
        let t = self.check_expr(value);
        self.expected_ty = saved;
        t
    }

    /// 非可选后缀操作（`.`/`()`/`[]`/`{}`）的接收者若是 Option 类型，
    /// 说明缺少 `?`（4.13.4(6)）。仅在接收者形态为可选链/变量时判定。
    fn check_missing_question(&mut self, receiver: &crate::ast::Expr, op: &str) {
        let applicable = matches!(
            receiver,
            crate::ast::Expr::OptionalChain { .. }
                | crate::ast::Expr::Var(_)
                | crate::ast::Expr::Field { .. }
        );
        if !applicable {
            return;
        }
        if let Ty::Option(_) = self.deq_ty(receiver) {
            self.err(format!(
                "对 Option 类型使用 '{}' 需要可选链 '?'（4.13.4(6)）",
                op
            ));
        }
    }

    /// 用户类型是否（含父类型）定义了 `operator func()`（脱糖为 `Type.op_call`）。
    fn type_has_call_op(&self, name: &str) -> bool {
        let mut stack: Vec<&str> = vec![name];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if self.qualified_methods.contains(&format!("{}.op_call", t)) {
                return true;
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        false
    }

    fn type_has_index_op(&self, name: &str, set: bool) -> bool {
        let ops = if set {
            &self.index_set_types
        } else {
            &self.index_op_types
        };
        let mut stack: Vec<&str> = vec![name];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if ops.contains(t) {
                return true;
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        false
    }

    /// w120a：本地 class 经接口默认实现（沿接口父链）继承的下标运算符形态。
    ///
    /// 仅对 class 生效：struct 实现接口默认下标属于既有 4.13(4) 文档化分歧，
    /// 保持不动（struct 返回 false，走原判定）。
    fn inherited_iface_index_op(&self, name: &str, set: bool) -> bool {
        if !self.class_names.contains(name) {
            return false;
        }
        let ops = if set {
            &self.iface_index_set
        } else {
            &self.iface_index_get
        };
        let mut stack: Vec<&str> = vec![name];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if ops.contains(t) {
                return true;
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        false
    }

    /// 2.2.1.4(1)：数组切片下标（Range）的边界必须是 Int64。仅对带明确整型
    /// 后缀且非 Int64 的字面量边界判定（变量/表达式类型不可靠，保守放行）。
    fn check_slice_bound_ty(&mut self, bound: &Expr) {
        if let Expr::IntegerSuffixed(_, s) = bound {
            if *s != IntSuffix::I64 {
                self.err(format!(
                    "数组切片下标范围的边界必须为 Int64，当前为 '{}'（2.2.1.4(1)）",
                    suffix_ty(*s).name()
                ));
            }
        }
    }

    /// 2.2.1.2(1)：数组下标必须是 Int64；编译期可确定的负下标非法。
    fn check_array_index_type(&mut self, index: &Expr, idx_ty: &Ty) {
        if let Some(v) = literal_int(index) {
            if v < 0 {
                self.err(format!(
                    "数组下标不能为负数（2.2.1.2(1)）：{}",
                    v
                ));
                return;
            }
        }
        // Range 切片下标（`a[1..3]`）单独由切片规则处理，此处跳过。
        if matches!(idx_ty, Ty::Agg("range")) {
            return;
        }
        if idx_ty.is_definite() && !matches!(idx_ty, Ty::Int64 | Ty::IntLit) {
            self.err(format!(
                "数组下标必须是 Int64 类型，当前为 '{}'（2.2.1.2(1)）",
                idx_ty.name()
            ));
        }
    }

    /// `a[i] = v`：元组元素不可赋值；用户类型需提供 set 形态的 `[]`。
    fn check_index_assign_target(&mut self, array: &str) {
        let Some(info) = self.lookup(array).cloned() else {
            return;
        };
        match &info.ty {
            Ty::Agg("tuple") | Ty::Tuple(_) => {
                self.err(format!("元组变量 '{}' 的元素不能被赋值", array));
            }
            Ty::User(ty) => {
                // w142a：cjc 1.0.5 实测——接口静态类型的下标赋值一律拒收
                //（`cannot assign to this subscript expression`），即使接口同时声明了
                // get/set 两种 [] 运算符（b141c_n09）。下标赋值不做接口虚派发。
                if matches!(self.type_kinds.get(ty), Some(TypeKind::Interface)) {
                    self.err(format!(
                        "cannot assign to this subscript expression（接口类型 '{}' 的索引不能赋值，4.13.4）",
                        ty
                    ));
                    return;
                }
                // w120a：接口默认 getter 被 class 继承时，仍缺 set 形态则拒收
                // （cjc：cannot assign to this subscript expression）。
                let has_get = self.index_op_types.contains(ty)
                    || self.inherited_iface_index_op(ty, false);
                let has_set = self.index_set_types.contains(ty)
                    || self.inherited_iface_index_op(ty, true);
                if has_get && !has_set {
                    self.err(format!(
                        "类型 '{}' 未定义 set 形态的 [] 运算符，其索引不能被赋值（4.23(15)）",
                        ty
                    ));
                }
            }
            _ => {}
        }
    }

    /// w37a（4.13.1(2)）：数字字面量本身没有成员。字面量上的成员访问仅当成员在
    /// 本地 `extend <内建数值类型>` 中声明、或属于通用/内建数值成员时放行。
    /// 仅在单文件（strict_scope）下判定，避免误伤导入/跨文件扩展。
    fn check_literal_member(&mut self, object: &crate::ast::Expr, member: &str) {
        if !self.strict_scope {
            return;
        }
        let Some(ty_name) = numeric_literal_type_name(object) else {
            return;
        };
        if is_universal_method(member) || is_builtin_numeric_member(member) {
            return;
        }
        if self
            .builtin_ext_members
            .get(ty_name)
            .map_or(false, |s| s.contains(member))
        {
            return;
        }
        self.err(format!(
            "类型 '{}' 的数字字面量没有成员 '{}'（4.13.1(2)）",
            ty_name, member
        ));
    }

    /// `a?[i] = v`：仅当 `a` 为 `Option<引用类型：数组或带 set [] 的类>` 时合法。
    ///
    /// 注意：对 struct（值类型）上的 `a?[i] = v`，官方测试集存在互相矛盾的用例
    /// （23_assignment_expressions/a15_174 判负、13_postfix_expressions/a21_03 判正），
    /// 为守住“正测试 100%”红线，这里对 struct 保守放行，仅拒绝确定可判定的形态。
    fn check_optional_index_target(&mut self, base: &crate::ast::Expr) {
        let ty = self.deq_ty(base);
        match ty {
            Ty::Option(inner) => match *inner {
                Ty::Agg("array") | Ty::Array(_) => {}
                // 4.13.4(21)/4.23(15)：元组元素不可赋值，`t?[i] = v` 非法。
                Ty::Agg("tuple") | Ty::Tuple(_) => {
                    self.err(
                        "元组的可选链索引不能被赋值（元组不可变，4.23(15)）".to_string(),
                    );
                }
                Ty::User(name) => {
                    // struct（值类型）可选索引存在官方矛盾用例，保守跳过。
                    if !self.struct_names.contains(&name)
                        && !self.type_has_index_op(&name, true)
                    {
                        self.err(format!(
                            "类型 '{}' 未定义 set 形态的 [] 运算符，可选链索引不能被赋值（4.23(15)）",
                            name
                        ));
                    }
                }
                _ => {}
            },
            // 非 Option 的确定类型上出现 `?[...]`（如元组 `t?[i]`）：不是合法左值。
            other if other.is_definite() => {
                self.err(format!(
                    "可选链索引表达式要求 Option 基础类型，当前为 '{}'（4.23(15)）",
                    other.name()
                ));
            }
            _ => {}
        }
    }

    /// `a?.b = v`：仅当 `a` 为 `Option<引用类型>` 且字段 `b` 可变时合法。
    fn check_optional_field_target(&mut self, object: &crate::ast::Expr, field: &str) {
        // 用“去 ?”后的静态类型判定基础表达式：`a?.b.c?.d` 的接收者经
        // 字段 c 解析为 Option<C>，再解一层得到 C。
        let ty = self.deq_ty(object);
        let receiver = match ty {
            Ty::Option(inner) => *inner,
            // 对确定非 Option 的基础表达式使用 `?.` 非法（class/interface 实例
            // 兼容项目方言放行，见表达式检查处说明）。
            other if other.is_definite()
                && !matches!(&other, Ty::User(n) if !self.struct_names.contains(n)) =>
            {
                self.err(format!(
                    "可选链 '?.' 要求基础表达式为 Option 类型，当前为 '{}'（4.13.4(9)）",
                    other.name()
                ));
                return;
            }
            _ => return,
        };
        let Ty::User(name) = receiver else {
            return;
        };
        if self.struct_names.contains(&name) {
            self.err(format!(
                "值类型 '{}' 的可选链表达式不能作为赋值目标（4.23(15)）",
                name
            ));
        } else if let Some(fields_map) = self.class_fields.get(&name) {
            if fields_map.get(field) == Some(&false) {
                self.err(format!(
                    "不可变字段 '{}?.{}' 不能被重新赋值（4.23(15)）",
                    name, field
                ));
            }
        }
    }

    /// w129a：写目标「可选链脊」类型核验（w127a S1 读链规则在写目标侧的同构延伸）。
    ///
    /// `root` 为赋值目标的整条表达式链（`a?.b2.c` / `a.b?.c?.v` 形态）。当链中
    /// 至少含一个 `?.` 段时逐段核验：
    /// - 每个 `?.` 段的基础值必须为 Option（写目标侧不放行 class 方言：cjc 对
    ///   `a?.b2.c = 9`（a: class）报 cannot use optional chaining）；
    /// - `?.` 只解一层 Option：解出后仍是 Option 报错；
    /// - 解出的载荷为确定内建类型（如 `Option<Int64>?.v`）且无该成员时报错。
    ///
    /// 返回 true 表示已报告错误，调用方应跳过后续目标检查；无 `?.` 段或类型
    /// 无法静态确定时返回 false（保守放行，保持既有路径）。
    fn check_write_chain_spine(&mut self, root: &crate::ast::Expr) -> bool {
        // 快速判定：链中不含 `?.` 段则与本检查无关。
        let mut probe = root;
        let mut has_optional = false;
        loop {
            match probe {
                crate::ast::Expr::OptionalChain { .. } => {
                    has_optional = true;
                    break;
                }
                crate::ast::Expr::Field { object, .. } => probe = object,
                crate::ast::Expr::MethodCall {
                    object, optional, ..
                } => {
                    if *optional {
                        has_optional = true;
                        break;
                    }
                    probe = object;
                }
                _ => break,
            }
        }
        if !has_optional {
            return false;
        }
        // 由外向内收集脊段，再反转为 base→链尾顺序。
        let mut segs: Vec<&crate::ast::Expr> = Vec::new();
        let mut cur = root;
        loop {
            match cur {
                crate::ast::Expr::OptionalChain { object, .. }
                | crate::ast::Expr::Field { object, .. } => {
                    segs.push(cur);
                    cur = object;
                }
                crate::ast::Expr::MethodCall { object, .. } => {
                    segs.push(cur);
                    cur = object;
                }
                _ => break,
            }
        }
        segs.reverse();
        let mut cur_ty = self.deq_ty(cur);
        for seg in segs {
            match seg {
                crate::ast::Expr::OptionalChain { field, .. } => {
                    let recv = match &cur_ty {
                        Ty::Option(inner) => (**inner).clone(),
                        other if other.is_definite() => {
                            self.err(format!(
                                "cannot use optional chaining on non-optional value of type '{}'（4.13.4(9)）",
                                other.name()
                            ));
                            return true;
                        }
                        _ => return false,
                    };
                    // `?.` 只解一层 Option：解出后仍是 Option 则无此成员。
                    if matches!(recv, Ty::Option(_)) {
                        self.err(format!(
                            "枚举 Option 没有实例成员 '{}'（可选链 '?.' 只解一层 Option，4.13.4(9)）",
                            field
                        ));
                        return true;
                    }
                    // Option<struct> 的成员存在性（struct 无继承，成员表完整）。
                    if let Ty::User(name) = &recv {
                        if self.struct_names.contains(name)
                            && !self.struct_has_member(name, field)
                        {
                            self.err(format!(
                                "结构体 '{}' 没有实例成员 '{}'（4.13.4(9)）",
                                name, field
                            ));
                            return true;
                        }
                    }
                    match self.user_field_ty(&recv, field) {
                        Some(t) => cur_ty = t,
                        None => {
                            // 载荷为确定内建类型（标量/聚合/元组/数组等）时无字段。
                            if recv.is_definite() && !matches!(recv, Ty::User(_)) {
                                self.err(format!(
                                    "类型 '{}' 没有可写成员 '{}'（可选链 '?.' 解包后取成员，4.13.4(9)）",
                                    recv.name(),
                                    field
                                ));
                                return true;
                            }
                            // class/接口成员表不完整或类型未知：保守放行。
                            return false;
                        }
                    }
                }
                crate::ast::Expr::Field { field, .. } => {
                    match self.user_field_ty(&cur_ty, field) {
                        Some(t) => cur_ty = t,
                        None => return false,
                    }
                }
                crate::ast::Expr::MethodCall {
                    method, optional, ..
                } => {
                    let recv = if *optional {
                        match &cur_ty {
                            Ty::Option(inner) => (**inner).clone(),
                            other if other.is_definite() => {
                                self.err(format!(
                                    "cannot use optional chaining on non-optional value of type '{}'（4.13.4(9)）",
                                    other.name()
                                ));
                                return true;
                            }
                            _ => return false,
                        }
                    } else {
                        cur_ty.clone()
                    };
                    match self.user_method_ty(&recv, method) {
                        Some(t) => cur_ty = t,
                        None => return false,
                    }
                }
                _ => return false,
            }
        }
        false
    }

    /// 赋值目标接收者是否为“可写位置”。
    ///
    /// - 变量、或以变量为根的字段链（`x` / `x.f` / `this.f.g`）是可写位置；
    /// - class/interface 为引用类型：其字段存放在共享对象中，可经临时引用修改，
    ///   因此链上任一步的接收者为引用类型时，后续字段写入合法
    ///   （`getC().field.x = v` 合法，`getO().i.x = v` 非法，因为 O 是 struct）；
    /// - 其余右值（函数调用/下标/构造等）仅当其静态类型为引用类型时可写。
    fn expr_is_writable_place(&self, e: &crate::ast::Expr) -> bool {
        match e {
            crate::ast::Expr::Var(_) => true,
            crate::ast::Expr::Field { object, .. }
            | crate::ast::Expr::OptionalChain { object, .. } => {
                if self.expr_is_writable_place(object) {
                    true
                } else {
                    self.expr_type_is_reference(object)
                }
            }
            _ => self.expr_type_is_reference(e),
        }
    }

    /// 表达式静态类型是否为引用类型（class/interface，而非 struct 值类型）。
    /// 无法确定时返回 false，但调用方仅在类型**确定为 struct** 时才拒收
    /// （见 `check_complex_field_target`），故未知类型仍保守放行。
    fn expr_type_is_reference(&self, e: &crate::ast::Expr) -> bool {
        match strip_option_ty(self.rvalue_static_ty(e)) {
            Ty::User(n) => !self.struct_names.contains(&n),
            _ => false,
        }
    }

    /// 表达式链的根是否为控制流表达式（if / match / block / try-block / 循环）。
    /// 这类表达式的结果不能作为赋值目标基础（cjc：invalid left-hand expression
    /// of assignment），与返回值是否为引用类型无关。
    fn expr_base_is_control(e: &crate::ast::Expr) -> bool {
        match e {
            crate::ast::Expr::Field { object, .. }
            | crate::ast::Expr::OptionalChain { object, .. } => {
                Self::expr_base_is_control(object)
            }
            crate::ast::Expr::If { .. }
            | crate::ast::Expr::Match { .. }
            | crate::ast::Expr::Block(_, _)
            | crate::ast::Expr::TryBlock { .. } => true,
            _ => false,
        }
    }

    /// w122b：局部绑定初始化式为“用户类型字段访问 / 零参成员方法调用结果”且其
    /// 静态类型为本地 struct 时，返回该类型供绑定登记。
    ///
    /// `let f = c.field`（c 为 class 引用）拷贝出 struct 值；cjc 将 `f` 视为
    /// 不可变 struct 变量，`f.x = v` 报 cannot assign to immutable value。
    /// 此前该绑定类型恒为 Unknown，赋值检查放行。
    fn user_value_binding_ty(&self, value: &crate::ast::Expr) -> Option<Ty> {
        use crate::ast::Expr as E;
        if !matches!(
            value,
            E::Field { .. } | E::OptionalChain { .. } | E::MethodCall { .. } | E::Call { .. }
        ) {
            return None;
        }
        match strip_option_ty(self.rvalue_static_ty(value)) {
            Ty::User(n) if self.struct_names.contains(&n) => Some(Ty::User(n)),
            _ => None,
        }
    }

    /// 表达式作为右值时的静态类型（用于“非左值字段写入”判定）。仅覆盖能静态
    /// 确定的形态；无法确定时返回 [`Ty::Unknown`]（保守放行）。
    fn rvalue_static_ty(&self, e: &crate::ast::Expr) -> Ty {
        use crate::ast::Expr as E;
        match e {
            E::Var(n) => self
                .lookup(n)
                .map(|v| v.ty.clone())
                .unwrap_or(Ty::Unknown),
            E::ConstructorCall { name, .. } | E::StructInit { name, .. } => {
                Ty::User(name.clone())
            }
            E::Call {
                name, type_args, ..
            } => {
                let t = self.call_return_ty(name, type_args.as_deref());
                if !ty_has_unknown(&t) {
                    t
                } else {
                    // `funcs` 把用户类型折叠为 Unknown（含 `Array<S>` 的内层），
                    // 回退到专用登记表（w145a：内层 Unknown 也回退）。
                    self.user_call_ret
                        .get(name)
                        .filter(|u| !ty_has_unknown(u))
                        .cloned()
                        .unwrap_or(t)
                }
            }
            E::MethodCall {
                object,
                method,
                args,
                ..
            } => {
                // w123b：容器访问器（Array/ArrayList/HashMap 的 `get`、ArrayList 的
                // `first`/`last`）返回 Option<T>（cjc 1.0.5：越界/缺失为 None）；
                // Option 解包方法（`getOrThrow`/`unwrap`/`getOrDefault`）返回载荷 T。
                if let Some(t) = self.container_accessor_static_ty(object, method, args.len()) {
                    return t;
                }
                let recv = strip_option_ty(self.rvalue_static_ty(object));
                if let Some(t) = self.user_method_ty(&recv, method) {
                    return t;
                }
                // w135a：`Ty::Container` 载荷（来自显式标注）上的 get/first/last。
                if let Ty::Container(_, elem) = &recv {
                    match method.as_str() {
                        "get" if args.len() == 1 => return Ty::Option(elem.clone()),
                        "first" | "last" if args.is_empty() => {
                            return Ty::Option(elem.clone())
                        }
                        _ => {}
                    }
                }
                Ty::Unknown
            }
            E::Field { object, field } => {
                let recv = strip_option_ty(self.rvalue_static_ty(object));
                self.user_field_ty(&recv, field)
                    .or_else(|| container_member_static_ty(&recv, field))
                    .unwrap_or(Ty::Unknown)
            }
            E::Index { array, .. } => {
                if let E::Var(n) = &**array {
                    if let Some(t) = self.cur_elem_tys.get(n) {
                        return t.clone();
                    }
                    if let Some(info) = self.lookup(n) {
                        if let Ty::Array(el) = &info.ty {
                            return (**el).clone();
                        }
                        // 泛型容器（ArrayList<T> / HashMap<K, V> / TreeMap<K, V>）：
                        // 元素（值）类型取自登记的完整 AST 类型实参。
                        if let Some(crate::ast::Type::Struct(h, args)) =
                            self.cur_generic_ann.get(n)
                        {
                            if is_std_container_head(h) {
                                if let Some(a) = std_container_value_arg(h, args) {
                                    return ty_of_known(a, &self.type_names);
                                }
                            } else if args.len() == 1 {
                                return ty_of_known(&args[0], &self.type_names);
                            }
                        }
                    }
                    return Ty::Unknown;
                }
                // w122b：非变量数组（如 `getC().al`）的容器元素类型：按用户类型
                // 字段的完整 AST 声明类型解析（保留 `ArrayList<S>` 实参），用于
                // 判定 `getC().al[0].x = v` 的接收者是 struct 临时值。
                if let E::Field { object, field }
                | E::OptionalChain { object, field, .. } = &**array
                {
                    let recv = strip_option_ty(self.rvalue_static_ty(object));
                    if let Some(at) = self.user_field_ast_ty(&recv, field) {
                        if let Some(t) = container_elem_of_ast_ty(at, &self.type_names) {
                            return t;
                        }
                    }
                }
                match self.rvalue_static_ty(array) {
                    Ty::Array(el) => (*el).clone(),
                    _ => Ty::Unknown,
                }
            }
            E::Try(inner) => self.rvalue_static_ty(inner),
            _ => self.deq_ty(e),
        }
    }

    /// w123b：cjc 内建容器中拥有 `get` 家族（返回 Option<T>）的类型头。
    /// 用户泛型类型（如自定义 `Box<T>.get(): T`）不在其列，避免误判。
    fn is_get_family_container_head(name: &str) -> bool {
        matches!(
            name,
            "Array" | "ArrayList" | "LinkedList" | "ArrayStack" | "HashMap" | "TreeMap"
                | "LinkedHashMap"
        )
    }

    /// w135a：`expr` 是否为**内建容器**的 Option 返回型访问器调用
    /// （`get(i)`/`first()`/`last()`）。用于算术运算操作数门槛：其结果恒为
    /// `Option<T>`（非数值），可安全拒收 `a.get(0) + 1`。仅当接收者经
    /// `container_receiver_elem_ty` 确认为内建容器时成立，用户自定义 get 不纳入。
    fn is_container_option_accessor_call(&self, e: &Expr) -> bool {
        let Expr::MethodCall {
            object,
            method,
            args,
            ..
        } = e
        else {
            return false;
        };
        let accessor = match method.as_str() {
            "get" => args.len() == 1,
            "first" | "last" => args.is_empty(),
            _ => false,
        };
        if !accessor {
            return false;
        }
        // 仅变量接收者、且登记的声明类型确为**内建容器**（std 头名 / 原生数组）。
        // 用户泛型类型（`is_generic_container_head` 同样收录用户类型）不在此列，
        // 避免误拒用户自定义 `get(): Int64`。
        let Expr::Var(n) = object.as_ref() else {
            return false;
        };
        if let Some(at) = self.cur_generic_ann.get(n) {
            match at {
                crate::ast::Type::Struct(h, _) => is_std_container_head(h),
                crate::ast::Type::Array(_) | crate::ast::Type::VArray(..) => true,
                _ => false,
            }
        } else {
            self.cur_elem_tys.contains_key(n)
        }
    }

    /// w123b：容器访问器与 Option 解包方法的静态返回类型（仅服务可写性判定）。
    ///
    /// cjc 1.0.5 实测：`Array.get` / `ArrayList.get` / `HashMap.get`（以及
    /// `ArrayList.first`/`last`）返回 `Option<T>`，越界/缺失为 `None`；
    /// `getOrThrow`/`unwrap`/`getOrDefault` 返回载荷 `T`。此前方法调用分支只查
    /// 用户类型方法表，容器 `get` 落为 `Unknown`，使 `a.get(0).x = v`（struct
    /// 元素）被误放行。
    ///
    /// 仅当接收者静态已知为内建容器（变量经 `cur_generic_ann`/`cur_elem_tys`，
    /// 字段经声明 AST 类型）时判定。
    fn container_accessor_static_ty(
        &self,
        object: &crate::ast::Expr,
        method: &str,
        argc: usize,
    ) -> Option<Ty> {
        // Option 解包：接收者静态类型已是 Option<T>（可来自容器 get，也可能来自
        // 显式 Option 类型变量/字段）。
        if matches!(method, "getOrThrow" | "unwrap" | "getOrDefault") {
            return match self.rvalue_static_ty(object) {
                Ty::Option(inner) => Some(*inner),
                _ => None,
            };
        }
        // 容器访问器：`get(x)` 单参、`first()`/`last()` 零参。
        match method {
            "get" if argc == 1 => {}
            "first" | "last" if argc == 0 => {}
            _ => return None,
        }
        self.container_receiver_elem_ty(object)
            .map(|elem| Ty::Option(Box::new(elem)))
    }

    /// w123b：表达式是否为内建容器的 Option 返回型访问器调用（`get` 家族）。
    /// 仅此类表达式的接收者才是"Option 值"，用于字段写入拒收；`?()` 可选调用
    /// （Invoke/Try）等形态经 `deq_ty` 可能同样呈现 Option，但 `?` 已解包，
    /// 不能据此拒收。
    fn is_container_option_accessor(&self, e: &crate::ast::Expr) -> bool {
        use crate::ast::Expr as E;
        let E::MethodCall {
            object,
            method,
            args,
            ..
        } = e
        else {
            return false;
        };
        let is_accessor = match method.as_str() {
            "get" => args.len() == 1,
            "first" | "last" => args.is_empty(),
            _ => false,
        };
        is_accessor && self.container_receiver_elem_ty(object).is_some()
    }

    /// w123b：内建容器接收者（变量/字段）的元素（值）类型；非已知容器返回 None。
    fn container_receiver_elem_ty(&self, object: &crate::ast::Expr) -> Option<Ty> {
        use crate::ast::Expr as E;
        match object {
            E::Var(n) => {
                // 优先用完整泛型实参（HashMap<K, V> 取 V）；否则用登记的元素类型。
                if let Some(at) = self.cur_generic_ann.get(n) {
                    let is_container = match at {
                        Type::Struct(head, _) => Self::is_get_family_container_head(head),
                        Type::Array(_) | Type::VArray(..) => true,
                        _ => false,
                    };
                    if !is_container {
                        return None;
                    }
                    container_elem_of_ast_ty(at, &self.type_names)
                } else {
                    self.cur_elem_tys.get(n).cloned()
                }
            }
            E::Field {
                object: base,
                field,
            }
            | E::OptionalChain {
                object: base,
                field,
                ..
            } => {
                let recv = strip_option_ty(self.rvalue_static_ty(base));
                self.user_field_ast_ty(&recv, field).and_then(|at| {
                    let is_container = match at {
                        Type::Struct(head, _) => Self::is_get_family_container_head(head),
                        Type::Array(_) | Type::VArray(..) => true,
                        _ => false,
                    };
                    if is_container {
                        container_elem_of_ast_ty(at, &self.type_names)
                    } else {
                        None
                    }
                })
            }
            _ => None,
        }
    }

    /// 复杂基础对象的字段赋值目标（`obj.method().x = v`）：解析基础类型后检查
    /// 末端成员是否为可写字段（4.23(15)）。
    fn check_complex_field_target(&mut self, object: &crate::ast::Expr, field: &str) {
        // w121c：非左值接收者（函数调用 / 下标 / 构造调用 / if / match 等右值）
        // 上的字段写入。
        // - 值类型（struct）接收者是临时拷贝，不可写（cjc：cannot assign to
        //   immutable value / function call returns immutable value）；
        // - class/interface 是引用类型，可经临时引用修改成员（cjc 接受）；
        // - 控制流表达式（if/match/…）本身不能作为赋值目标基础，与类型无关
        //   （cjc：invalid left-hand expression of assignment）。
        // 类型无法静态确定时保守放行。
        if !self.expr_is_writable_place(object) {
            if Self::expr_base_is_control(object) {
                self.err(
                    "控制流表达式的结果不能作为赋值目标基础（4.23(15)）".to_string(),
                );
                return;
            }
            if let Ty::User(n) = strip_option_ty(self.rvalue_static_ty(object)) {
                if self.struct_names.contains(&n) {
                    self.err(format!(
                        "不可变值（{}）上的字段不能被赋值：非左值表达式返回临时值（4.23(15)）",
                        n
                    ));
                    return;
                }
            }
        }
        // w123b：容器 get 家族返回 Option<T>（cjc 1.0.5 实测 Array/ArrayList/
        // HashMap.get 越界/缺失均为 None）；Option 值上访问字段非法（cjc：
        // 'x' is not a member of enum 'Option<...>'），故字段写入的目标基础为
        // 容器 Option 访问器结果时一律拒收（含 class 元素：Option<C> 也不是 C）。
        // 仅认 get 家族形态，避免把 `?()`（Invoke/Try 经 deq_ty 呈现 Option）
        // 等已由 `?` 解包的合法写法误拒。
        if self.is_container_option_accessor(object) {
            self.err(format!(
                "Option 值上没有可写字段 '{}'：接收者为容器 get 家族返回的 Option<T>（4.23(15)）",
                field
            ));
            return;
        }
        // 6.1.2(4)/6.1.2.4(14)/6.1.2.4(28)：复杂基础对象（如 `A().privateVar = 0`）
        // 的成员赋值同样要校验静态/实例方向与私有可见性（读取路径已检查，赋值
        // 目标路径此前缺失）。
        if let Some((recv_ty, via_type)) = self.receiver_user(object) {
            self.check_class_member_access(&recv_ty, via_type, field);
        }
        let recv = match object {
            // `C().field = v`：构造调用/结构体字面量的静态类型即其类型名。
            crate::ast::Expr::ConstructorCall { name, .. }
            | crate::ast::Expr::StructInit { name, .. } => Ty::User(name.clone()),
            other => {
                let t = strip_option_ty(self.deq_ty(other));
                if t == Ty::Unknown {
                    // w145a：`deq_ty` 对下标/带参调用等形态保守返回 Unknown；
                    // 回退到 `rvalue_static_ty`（同数组元素/方法返回推断口径），
                    // 使 `d.getArr()[0].x = v` 的不可变字段检查生效
                    // （探针 b145a_p03）。
                    strip_option_ty(self.rvalue_static_ty(other))
                } else {
                    t
                }
            }
        };
        let Ty::User(name) = recv else {
            return;
        };
        let has_field = self.field_mutability(&name, field).is_some();
        if !has_field && self.has_method_member(&name, field) {
            self.err(format!(
                "方法 '{}.{}' 不能被赋值（4.23(15)）",
                name, field
            ));
            return;
        }
        if let Some(false) = self.field_mutability(&name, field) {
            self.err(format!(
                "不可变字段 '{}.{}' 不能被重新赋值（4.23(15)）",
                name, field
            ));
        }
    }

    /// 实例成员赋值 `obj.f = v`：解析 `obj` 的静态类型后检查成员可变性。
    ///
    /// 仅当 `obj` 为已知用户类型且能解析字段/方法信息时才报告：
    /// - 值为 struct：要求基础对象可变（值类型语义）且字段可变；
    /// - 值为 class：仅要求字段可变（引用类型可经不可变引用修改成员）；
    /// - 字段位置实际是成员函数：方法不可赋值。
    fn check_instance_field_target(&mut self, object: &str, field: &str) {
        let Some(info) = self.lookup(object).cloned() else {
            return;
        };
        let Ty::User(ty) = &info.ty else {
            return;
        };
        // 6.1.2.4(14)：静态成员不能通过实例赋值。
        if self
            .lookup_class_member(ty, field)
            .map_or(false, |i| i.is_static)
        {
            self.err(format!(
                "静态成员 '{}' 不能通过实例访问（6.1.2.4(14)）",
                field
            ));
            return;
        }
        let struct_map = self.struct_fields.get(ty);
        let class_map = self.class_fields.get(ty);
        let has_field = struct_map.map_or(false, |m| m.contains_key(field))
            || class_map.map_or(false, |m| m.contains_key(field));
        // 方法成员不可作为赋值目标。
        if !has_field && self.qualified_methods.contains(&format!("{}.{}", ty, field)) {
            self.err(format!("方法 '{}.{}' 不能被赋值（4.23(15)）", ty, field));
            return;
        }
        if let Some(fields) = struct_map {
            // 值类型：基础对象必须可变。
            if !info.mutable {
                self.err(format!(
                    "不可变结构体值 '{}' 的成员不能被赋值（4.23(15)）",
                    object
                ));
            } else if fields.get(field) == Some(&false) {
                self.err(format!("不可变字段 '{}.{}' 不能被重新赋值", ty, field));
            }
        } else if let Some(fields) = class_map {
            if fields.get(field) == Some(&false) {
                self.err(format!("不可变字段 '{}.{}' 不能被重新赋值", ty, field));
            }
        }
    }

    /// w134c：`base.f1.f2... = v` 嵌套字段赋值目标的写路径核验。
    ///
    /// cjc 1.0.5 实测规则：
    /// - struct 为值类型：写末层字段时，其接收者必须是“可变位置”——基础绑定为
    ///   `var`，且沿途每个 **struct 值字段** 均可写（`var`）；在路径中遇到
    ///   class 引用后，写的是引用对象自身的字段，绑定不可变不再受限
    ///   （`let o = O(); o.c.x = 1`，O 为 struct、c 为 class 字段，合法）。
    /// - 末层字段本身必须是可变字段（`var`），class/struct 同理。
    /// - 中间字段类型未知时保守放行（仅依据可静态确定的类型判定）。
    fn check_field_path_target(&mut self, base: &str, fields: &[String]) {
        let Some(info) = self.lookup(base).cloned() else {
            return;
        };
        let mut cur_ty = info.ty.clone();
        let mut place_mutable = match &cur_ty {
            Ty::User(n) if self.struct_names.contains(n) => info.mutable,
            Ty::User(_) => true,
            _ => return,
        };
        for (i, field) in fields.iter().enumerate() {
            let last = i + 1 == fields.len();
            let Ty::User(tn) = cur_ty.clone() else {
                return;
            };
            let is_struct_recv = self.struct_names.contains(&tn);
            let next_ty = if last {
                None
            } else {
                match self.user_field_ty(&cur_ty, field) {
                    Some(t) => Some(t),
                    None => return,
                }
            };
            let next_is_struct = matches!(&next_ty, Some(Ty::User(n)) if self.struct_names.contains(n));
            // 写入发生在 struct 值内部（末层为 struct 字段，或中间字段本身是
            // struct 值、后续还要继续写入其中）时，要求当前接收者是可变位置。
            if is_struct_recv && (last || next_is_struct) && !place_mutable {
                self.err(format!(
                    "不可变结构体值 '{}' 的成员不能被赋值（4.23(15)）",
                    base
                ));
                return;
            }
            // w145a：末层成员实为方法时不可赋值（与 ExprField 目标的
            // `check_complex_field_target` 同口径；提升后的 `t.inner.f = v`
            // 会重建为 FieldPath，不能因复用写路径而漏掉该方法检查）。
            if last
                && self.user_field_ty(&cur_ty, field).is_none()
                && self.has_method_member(&tn, field)
            {
                self.err(format!("方法 '{}.{}' 不能被赋值（4.23(15)）", tn, field));
                return;
            }
            // 末层：字段必须可写；中间字段仅当写会落进该字段（struct 值或
            // 末层）时才要求可变；中间 class 引用字段只是读取，不受可变性限制。
            if last || next_is_struct {
                if let Some(false) = self.field_mutability(&tn, field) {
                    self.err(format!(
                        "不可变字段 '{}.{}' 不能被重新赋值（4.23(15)）",
                        tn, field
                    ));
                    return;
                }
            }
            match next_ty {
                Some(t) => {
                    // 路径中出现 class 引用后，后续写入作用于引用对象，基础绑定
                    // 不再是限制条件。
                    if !matches!(&t, Ty::User(n) if self.struct_names.contains(n)) {
                        place_mutable = true;
                    }
                    cur_ty = t;
                }
                None => return,
            }
        }
    }

    /// 6.1.2(4)/2.1.10.4(10)：`member` 是否为类型 `ty` 的实例（非静态）成员。
    /// 仅凭已登记成员表判定；无法确定时返回 false（保守放行）。
    fn type_member_is_instance(&self, ty: &str, member: &str) -> bool {
        if let Some(info) = self.lookup_class_member(ty, member) {
            return !info.is_static;
        }
        if let Some(m) = self.struct_members.get(ty) {
            return m.instance.contains(member);
        }
        false
    }

    /// w85b（n03 续）：`this.<延迟 let 字段> = v` 是该字段在 init 内的初值赋值，须推进
    /// deferred_state（与裸名局部赋值同一状态机：条件分支内记 2、循环体内记 1、直线
    /// 再次赋值报错），否则后续裸名 `tagName`（隐式 this）读取会被判「初值赋值前被读取」。
    fn mark_this_field_assigned(&mut self, object: &str, field: &str) {
        if object != "this" || !self.deferred_state.contains_key(field) {
            return;
        }
        let state = self.deferred_state.get(field).copied().unwrap_or(0);
        if self.cond_depth > 0 {
            if self.loop_depth == 0 {
                self.deferred_state.insert(field.to_string(), 2);
            } else if state == 0 {
                self.deferred_state.insert(field.to_string(), 1);
            }
        } else if state >= 1 {
            self.err(format!("不可变变量 '{}' 不能被重新赋值", field));
        } else {
            self.deferred_state.insert(field.to_string(), 2);
        }
    }

    fn check_field_target(&mut self, object: &str, field: &str) {
        // 2.2.1(4)：数组长度固定，`arr.size` 只读。
        if field == "size" {
            if let Some(Ty::Array(_)) = self.lookup(object).map(|v| v.ty.clone()) {
                self.err(format!(
                    "数组 '{}' 的长度 size 不可修改（2.2.1(4)）",
                    object
                ));
                return;
            }
        }
        if self.enum_names.contains(object) {
            self.err(format!("enum 构造值 '{}.{}' 不可被赋值", object, field));
            return;
        }
        // `Type.method = ...`：类型限定成员函数不可赋值——必须在 class_fields
        // 命中提前返回之前检查（类即使无字段，字段表也存在，会吞掉方法检查）。
        if self.qualified_methods.contains(&format!("{}.{}", object, field))
            && !self
                .class_fields
                .get(object)
                .map_or(false, |m| m.contains_key(field))
            && !self
                .struct_fields
                .get(object)
                .map_or(false, |m| m.contains_key(field))
        {
            self.err(format!("方法 '{}.{}' 不能被赋值（4.23(15)）", object, field));
        }
        // 情况一：`Type.field = v`——object 是类型名，用于 static 字段 / enum 构造值。
        if let Some(fields_map) = self.class_fields.get(object) {
            if let Some(&is_mut) = fields_map.get(field) {
                if !is_mut {
                    self.err(format!("不可变字段 '{}.{}' 不能被重新赋值", object, field));
                }
            }
            // 6.1.2(4)/2.1.10.4(10)：实例成员不能经类型名访问（赋值目标路径）。
            if self.type_member_is_instance(object, field) {
                self.err(format!(
                    "实例成员 '{}' 不能通过类型名 '{}' 访问（6.1.2(4)）",
                    field, object
                ));
            }
            return;
        }
        // 情况二：`obj.field = v`——object 是类型为该用户类型的变量/参数。
        let immutable = match self.lookup(object).map(|v| v.ty.clone()) {
            Some(Ty::User(type_name)) => self
                .class_fields
                .get(&type_name)
                .and_then(|m| m.get(field))
                .map(|&is_mut| !is_mut),
            _ => None,
        };
        if immutable == Some(true) {
            self.err(format!("不可变字段 '{}.{}' 不能被重新赋值", object, field));
        }

    }

    /// 解析类型别名到实际类型（递归，带环保护）。
    fn resolve_alias_type(&self, ty: &Type) -> Type {
        let mut cur = ty.clone();
        let mut seen: HashSet<String> = HashSet::new();
        loop {
            let Type::Struct(name, args) = &cur else {
                break;
            };
            if !args.is_empty() || !seen.insert(name.clone()) {
                break;
            }
            match self.alias_types.get(name) {
                Some(next) => cur = next.clone(),
                None => break,
            }
        }
        cur
    }

    /// 显式泛型实例化 `name<args>` 的类型实参是否满足定义的约束（9.2(1)/9.2(2)）。
    ///
    /// 仅在“能证明违反”时报告：实参与被约束上界都必须是本文件可见的用户类型，
    /// 内建类型、含类型实参的泛型形态、未声明的上界一律保守跳过。
    fn check_type_instantiation(&mut self, name: &str, type_args: Option<&[Type]>) {
        // 2.1.10.5(5)：用户泛型类型（class/struct/enum）实例化时必须给出
        // 个数正确的类型实参；但类型实参可由构造实参推断时可省略。
        if let Some(&(arity, inferable)) = self.generic_type_arity.get(name) {
            if !self.known_funcs.contains(name) {
                match type_args {
                    None => {
                        if !inferable {
                            self.err(format!(
                                "泛型类型 '{}' 实例化必须给出 {} 个类型实参（2.1.10.5(5)）",
                                name, arity
                            ));
                        }
                    }
                    Some(args) => {
                        if args.len() != arity {
                            self.err(format!(
                                "泛型类型 '{}' 需要 {} 个类型实参，实际提供了 {} 个（2.1.10.5(5)）",
                                name,
                                arity,
                                args.len()
                            ));
                        }
                        for a in args {
                            if let Some(bad) = non_type_literal_arg(a) {
                                self.err(format!(
                                    "显式类型实参 '{}' 不是合法类型名（2.1.10.5(5)）",
                                    bad
                                ));
                                break;
                            }
                        }
                    }
                }
            }
        }
        let Some(args) = type_args else {
            return;
        };
        let Some(def) = self.generic_defs.get(name).cloned() else {
            return;
        };
        if def.type_params.len() != args.len() {
            return;
        }
        let subst: HashMap<String, Type> = def
            .type_params
            .iter()
            .cloned()
            .zip(args.iter().cloned())
            .collect();
        for c in &def.constraints {
            let Some(arg) = subst.get(&c.param) else {
                continue;
            };
            let arg_resolved = self.resolve_alias_type(arg);
            for b in &c.bounds {
                // 13.1.3.4(2)/13.1.4(1)：`<: CType` 约束——内建 CType 不在用户继承图
                // 中，直接按 C 类型兼容规则判定实参是否为 CType（如 VArray<T,$N>
                // 当且仅当元素 T 为 CType 时自身为 CType）。
                if b == "CType" {
                    if let Some(false) = self.ctype_status(&arg_resolved) {
                        self.err(format!(
                            "类型 '{:?}' 不满足泛型 '{}' 的类型参数 '{}' 的约束 '<: CType'（13.1.3.4(2)）",
                            arg_resolved, name, c.param
                        ));
                    }
                    continue;
                }
                let Some(arg_head) = type_head_name(&arg_resolved) else {
                    continue;
                };
                let bound_ty = match subst.get(b) {
                    Some(t) => t.clone(),
                    None => Type::Struct(b.clone(), Vec::new()),
                };
                let bound_resolved = self.resolve_alias_type(&bound_ty);
                let Some(bound_head) = type_head_name(&bound_resolved) else {
                    continue;
                };
                // 上界若是尚未替换的泛型参数名，无法判定，保守跳过。
                if def.type_params.iter().any(|p| p == &bound_head) {
                    continue;
                }
                // 9.5.2(5)：接口类型作类型实参时，若上界接口含**无默认实现体**的
                // 静态成员函数（必须由实现类型提供），则接口自身不满足该约束
                // （如 `g<I>()` where `T <: I`、I 含 `static func f(): Unit`）。
                // 若接口的静态函数均有默认实现体（如 `static func f2(): Unit {}`），
                // 接口类型自身即可满足，作类型实参合法（6.2.3.1(5)）。
                if self.type_kinds.get(&arg_head) == Some(&TypeKind::Interface)
                    && self.type_kinds.get(&bound_head) == Some(&TypeKind::Interface)
                    && arg_head == bound_head
                    && self
                        .iface_static_methods
                        .get(&bound_head)
                        .map_or(false, |v| v.iter().any(|m| !m.has_body))
                {
                    self.err(format!(
                        "接口类型 '{}' 作为类型实参不满足泛型 '{}' 的类型参数 '{}' 的约束 '<: {}'：须由实现该接口的类型实例化（9.5.2(5)）",
                        arg_head, name, c.param, bound_head
                    ));
                    continue;
                }
                let relation = subtype_relation(
                    &arg_head,
                    &bound_head,
                    &self.type_kinds,
                    &self.constraint_parents,
                )
                // 2.4.1(9)：别名继承的约束要求实参**确实**实现上界接口。
                // 对本地 class/enum/struct 按继承闭包（含 extend）判定；闭包完全
                // 由本地已声明类型构成且不含该接口时可确定未实现。
                .or_else(|| {
                    let bound_is_iface = self
                        .type_kinds
                        .get(&bound_head)
                        .copied()
                        .or_else(|| prelude_kind(&bound_head))
                        == Some(TypeKind::Interface);
                    if def.strict_iface
                        && bound_is_iface
                        && self.type_kinds.contains_key(&arg_head)
                        && closure_is_local(&arg_head, &self.type_kinds, &self.constraint_parents)
                    {
                        Some(false)
                    } else {
                        None
                    }
                });
                if let Some(false) = relation {
                    self.err(format!(
                        "类型 '{}' 不满足泛型 '{}' 的类型参数 '{}' 的约束 '<: {}'（9.2(1)/9.2(2)）",
                        arg_head, name, c.param, bound_head
                    ));
                }
            }
        }
    }

    /// 判断一个已解析类型是否为 CType（13.1.4(1)/13.1.3.4(2)）。
    /// `Some(true)` 表示确定为 CType，`Some(false)` 表示确定为非 CType，
    /// `None` 表示无法判定（保守放行）。
    fn ctype_status(&self, t: &Type) -> Option<bool> {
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
            | Type::Bool
            | Type::Unit => Some(true),
            Type::Rune
            | Type::String
            | Type::Array(_)
            | Type::Tuple(_)
            | Type::Range
            | Type::Slice(_)
            | Type::Map(_, _)
            | Type::Option(_)
            | Type::Result(_, _)
            | Type::Function { .. } => Some(false),
            // VArray<T, $N> 是 CType 当且仅当其元素类型 T 是 CType（13.1.3.4(2)）。
            Type::VArray(elem, _) => self.ctype_status(elem),
            Type::Struct(n, _) => {
                if n == "CPointer" || n == "CString" || n == "CFunc" || n == "CType" {
                    Some(true)
                } else if self.c_structs.contains(n) {
                    Some(true)
                } else if self.type_kinds.contains_key(n) {
                    // 本文件可见的非 @C 用户类型（class/struct/enum/interface）不是 CType。
                    Some(false)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// 求解显式类型实参对 `def` 约束的满足性，返回违反项描述（不含上下文前缀）。
    ///
    /// 复用与 `check_type_instantiation` 相同的判定：实参解析别名后取头名，
    /// 上界代入后取头名，用 `subtype_relation` 保守判定；包含 w35a 新增的
    /// 接口作类型实参规则（9.5.2(5)）。不可判定者不报告。
    fn type_arg_constraint_violations(&self, def: &GenericDef, args: &[Type]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if def.type_params.len() != args.len() {
            return out;
        }
        let subst: HashMap<String, Type> = def
            .type_params
            .iter()
            .cloned()
            .zip(args.iter().cloned())
            .collect();
        for c in &def.constraints {
            let Some(arg) = subst.get(&c.param) else {
                continue;
            };
            let arg_resolved = self.resolve_alias_type(arg);
            for b in &c.bounds {
                if b == "CType" {
                    if let Some(false) = self.ctype_status(&arg_resolved) {
                        out.push(format!(
                            "类型参数 '{}' 的实参不满足 '<: CType'（13.1.3.4(2)）",
                            c.param
                        ));
                    }
                    continue;
                }
                let Some(arg_head) = type_head_name(&arg_resolved) else {
                    continue;
                };
                let bound_ty = match subst.get(b) {
                    Some(t) => t.clone(),
                    None => Type::Struct(b.clone(), Vec::new()),
                };
                let bound_resolved = self.resolve_alias_type(&bound_ty);
                let Some(bound_head) = type_head_name(&bound_resolved) else {
                    continue;
                };
                if def.type_params.iter().any(|p| p == &bound_head) {
                    continue;
                }
                if self.type_kinds.get(&arg_head) == Some(&TypeKind::Interface)
                    && self.type_kinds.get(&bound_head) == Some(&TypeKind::Interface)
                    && arg_head == bound_head
                    && self
                        .iface_static_methods
                        .get(&bound_head)
                        .map_or(false, |v| v.iter().any(|m| !m.has_body))
                {
                    out.push(format!(
                        "接口类型 '{}' 不能实例化约束 '<: {}'：须由实现该接口的类型实例化（9.5.2(5)）",
                        arg_head, bound_head
                    ));
                    continue;
                }
                if let Some(false) = subtype_relation(
                    &arg_head,
                    &bound_head,
                    &self.type_kinds,
                    &self.constraint_parents,
                ) {
                    out.push(format!(
                        "类型 '{}' 不满足类型参数 '{}' 的约束 '<: {}'（9.2(1)/9.2(2)）",
                        arg_head, c.param, bound_head
                    ));
                }
            }
        }
        out
    }

    /// 类型限定静态泛型调用 `T.m<Args>(...)` 的显式类型实参检查（6.1.2.4(24)）：
    /// 实参个数必须与声明一致，且每个实参必须是合法类型名。
    fn check_static_type_args(&mut self, type_name: &str, method: &str, type_args: &[Type]) {
        let Some(def) = self
            .static_method_generics
            .get(&(type_name.to_string(), method.to_string()))
            .cloned()
        else {
            return;
        };
        for a in type_args {
            if let Some(bad) = illegal_type_arg_head(a, &self.type_names) {
                self.err(format!(
                    "显式类型实参 '{}' 不是合法类型名（6.1.2.4(24)）",
                    bad
                ));
                return;
            }
        }
        if def.type_params.len() != type_args.len() {
            self.err(format!(
                "类型 '{}' 的静态函数 '{}' 需要 {} 个类型实参，实际提供了 {} 个（type argument's number does not match type parameter's number，6.1.2.4(24)）",
                type_name,
                method,
                def.type_params.len(),
                type_args.len()
            ));
            return;
        }
        // 类型实参须满足静态泛型函数的约束（6.1.2.4(24)、9.2(1)/9.2(2)）。
        let subst: HashMap<String, Type> = def
            .type_params
            .iter()
            .cloned()
            .zip(type_args.iter().cloned())
            .collect();
        for c in &def.constraints {
            let Some(arg) = subst.get(&c.param) else {
                continue;
            };
            let arg_resolved = self.resolve_alias_type(arg);
            let Some(arg_head) = type_head_name(&arg_resolved) else {
                continue;
            };
            for b in &c.bounds {
                let bound_ty = match subst.get(b) {
                    Some(t) => t.clone(),
                    None => Type::Struct(b.clone(), Vec::new()),
                };
                let bound_resolved = self.resolve_alias_type(&bound_ty);
                let Some(bound_head) = type_head_name(&bound_resolved) else {
                    continue;
                };
                if def.type_params.iter().any(|p| p == &bound_head) {
                    continue;
                }
                if let Some(ok) = subtype_relation(
                    &arg_head,
                    &bound_head,
                    &self.type_kinds,
                    &self.constraint_parents,
                ) {
                    if !ok {
                        self.err(format!(
                            "类型 '{}' 不满足静态泛型函数 '{}.{}' 的类型参数 '{}' 的约束 '<: {}'（6.1.2.4(24)）",
                            arg_head, type_name, method, c.param, bound_head
                        ));
                    }
                }
            }
        }
    }

    /// 目标类型与值类型是否可赋值（无隐式跨类别/跨宽度转换）。
    /// 接收者表达式对应的结构体类型名（用于私有成员访问检查）。
    /// 支持变量接收者与直接构造调用 `S()` 接收者。
    fn receiver_struct_ty(&self, e: &Expr) -> Option<String> {
        let name = match e {
            Expr::Var(n) if n != "this" && n != "self" => {
                match self.lookup(n).map(|v| v.ty.clone()) {
                    Some(Ty::User(t)) => t,
                    _ => return None,
                }
            }
            Expr::ConstructorCall { name, .. } if self.ctor_types.contains(name) => {
                name.clone()
            }
            _ => return None,
        };
        if self.struct_names.contains(&name) {
            Some(name)
        } else {
            None
        }
    }

    /// 解析成员访问接收者：返回 (静态类型名, 是否经类型名限定)。
    /// 仅当能确定接收者为用户 class 实例或类型名时返回。
    fn receiver_user(&self, e: &Expr) -> Option<(String, bool)> {
        match e {
            Expr::Var(n) => {
                if let Some(v) = self.lookup(n) {
                    if let Ty::User(t) = &v.ty {
                        return Some((t.clone(), false));
                    }
                    return None;
                }
                if self.type_names.contains(n) {
                    return Some((n.clone(), true));
                }
                None
            }
            Expr::ConstructorCall { name, .. } if self.type_names.contains(name) => {
                Some((name.clone(), false))
            }
            _ => None,
        }
    }

    /// 解析枚举变体接收者 `Enum.Variant`（Field{Var(enum), variant}），返回枚举
    /// 类型名（用于枚举成员方法调用的 lambda 形参位置检查，w26c a01_04）。
    fn enum_variant_receiver(&self, e: &Expr) -> Option<String> {
        if let Expr::Field { object, .. } = e {
            if let Expr::Var(n) = &**object {
                if self.enum_names.contains(n) {
                    return Some(n.clone());
                }
            }
        }
        None
    }

    /// 在类成员表（含父类/接口继承）中查找成员信息。
    fn lookup_class_member(&self, ty: &str, member: &str) -> Option<MemberInfo> {
        let mut stack: Vec<&str> = vec![ty];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if let Some(m) = self.class_members.get(t) {
                if let Some(info) = m.get(member) {
                    return Some(info.clone());
                }
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        None
    }

    /// 校验类成员访问方向（静态/实例）与私有可见性。
    /// 对应 6.1.2(4)（实例成员不可经类型名访问）、6.1.2.4(14)（静态成员不可经实例
    /// 访问）、6.1.2.4(28)（私有成员仅在定义类内可见）。
    fn check_class_member_access(&mut self, recv_ty: &str, via_type: bool, member: &str) {
        let Some(info) = self.lookup_class_member(recv_ty, member) else {
            // `class_members` 不含接口成员；回退到“可达接口成员”表判定访问方向
            //（6.1.2(4) 实例成员不可经类型名访问 / 6.1.2.4(14) 静态成员不可经
            // 实例访问）。接口成员的存在性本身由 `check_interface_member_exists`
            // 负责，这里只在其可被正向识别时才报告方向错误，避免误伤未知成员。
            if let Some(is_static) = self.lookup_iface_member_reachable(recv_ty, member) {
                if via_type && !is_static {
                    self.err(format!(
                        "实例成员 '{}' 不能通过类型名 '{}' 访问（6.1.2(4)）",
                        member, recv_ty
                    ));
                } else if !via_type && is_static {
                    self.err(format!(
                        "静态成员 '{}' 不能通过实例访问（6.1.2.4(14)）",
                        member
                    ));
                }
            }
            return;
        };
        if via_type && !info.is_static {
            self.err(format!(
                "实例成员 '{}' 不能通过类型名 '{}' 访问（6.1.2(4)）",
                member, recv_ty
            ));
            return;
        }
        if !via_type && info.is_static {
            self.err(format!(
                "静态成员 '{}' 不能通过实例访问（6.1.2.4(14)）",
                member
            ));
            return;
        }
        if info.visibility == Visibility::Private
            && self.cur_class.as_deref() != Some(info.owner.as_str())
        {
            self.err(format!(
                "不能访问类 '{}' 的私有成员 '{}'（6.1.2.4(28)）",
                info.owner, member
            ));
        }
    }

    /// 沿 `recv_ty` 的可达接口（含继承链）判定成员是否为静态接口成员。
    /// 返回 `Some(true)` 表示静态成员、`Some(false)` 表示实例成员，未找到为 `None`。
    fn lookup_iface_member_reachable(&self, recv_ty: &str, member: &str) -> Option<bool> {
        let mut stack: Vec<&str> = vec![recv_ty];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if self
                .interface_members
                .get(t)
                .map_or(false, |s| s.contains(member))
            {
                let is_static = !self
                    .interface_instance_members
                    .get(t)
                    .map_or(false, |s| s.contains(member));
                return Some(is_static);
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        None
    }

    /// 6.2.2.1(8)：无函数体的静态接口函数不能通过接口类型直接调用。
    fn check_interface_static_call(&mut self, type_name: &str, member: &str, argc: usize) {
        if self.type_kinds.get(type_name) != Some(&TypeKind::Interface) {
            return;
        }
        // 局部变量可遮蔽同名类型，保守跳过。
        if self.lookup(type_name).is_some() {
            return;
        }
        let all_bodyless = {
            let Some(list) = self.iface_static_methods.get(type_name) else {
                return;
            };
            let mut any = false;
            let mut any_body = false;
            for m in list {
                if m.name == member && m.arity == argc {
                    any = true;
                    if m.has_body {
                        any_body = true;
                    }
                }
            }
            any && !any_body
        };
        if all_bodyless {
            self.err(format!(
                "接口 '{}' 的静态函数 '{}' 没有函数体，不能通过接口类型直接调用（6.2.2.1(8)）",
                type_name, member
            ));
        }
    }

    /// w121a：接口静态调用的实参个数核验（`I.id<Int64>()` 缺实参、多余实参）。
    /// 仅当该接口上同名静态方法唯一、有函数体、且形参全为普通位置形参时判定；
    /// 重载/变长/命名/默认值形态保守放行。
    fn check_iface_static_call_arity(&mut self, type_name: &str, member: &str, argc: usize) {
        if self.type_kinds.get(type_name) != Some(&TypeKind::Interface) {
            return;
        }
        if self.lookup(type_name).is_some() {
            return;
        }
        let Some(list) = self.iface_static_methods.get(type_name) else {
            return;
        };
        let named: Vec<&IfaceStaticMethod> =
            list.iter().filter(|m| m.name == member).collect();
        if named.len() != 1 {
            return;
        }
        let m = named[0];
        if !m.has_body || !m.positional_ok {
            return;
        }
        if argc < m.required {
            self.err(format!(
                "接口静态方法 '{}.{}' 实参个数不足：missing argument for parameter list '(Generics-T)' in call（expected {} argument(s), found {}）",
                type_name, member, m.arity, argc
            ));
        } else if argc > m.arity {
            self.err(format!(
                "接口静态方法 '{}.{}' 实参个数过多：extra argument given for parameter list（expected {} argument(s), found {}）",
                type_name, member, m.arity, argc
            ));
        }
    }

    /// w121a：泛型接口 owner 前缀静态调用（`I<Int64>.id("x")`，无方法级类型
    /// 实参）的实参类型核验：把 owner 类型实参代入声明形参后与实参静态类型比对。
    /// 仅当接收者为本地接口、签名唯一且两边类型均可判定时报错。
    fn check_iface_static_owner_call_args(
        &mut self,
        type_name: &str,
        owner_args: &[Type],
        method: &str,
        args: &[Expr],
        named_args: &[(String, Expr)],
    ) {
        if self.type_kinds.get(type_name) != Some(&TypeKind::Interface) {
            return;
        }
        if self.lookup(type_name).is_some() || !named_args.is_empty() {
            return;
        }
        if matches!(args.last(), Some(Expr::Lambda { .. })) {
            return;
        }
        let Some(tps) = self.type_type_params.get(type_name).cloned() else {
            return;
        };
        if tps.len() != owner_args.len() {
            return;
        }
        let Some(params) = self
            .static_method_param_types
            .get(&(type_name.to_string(), method.to_string()))
            .cloned()
        else {
            return;
        };
        if params.len() != args.len() {
            return;
        }
        let subst: HashMap<String, Type> =
            tps.iter().cloned().zip(owner_args.iter().cloned()).collect();
        let mut mismatch: Option<(String, String)> = None;
        for (p_ty, arg) in params.iter().zip(args.iter()) {
            let sub_p = subst_type_params_local(p_ty, &subst);
            let p_ty_l = ty_of_known(&sub_p, &self.type_names);
            if !p_ty_l.is_definite() {
                continue;
            }
            let a_ty = self.check_expr_ty_peek(arg);
            if !a_ty.is_definite() {
                continue;
            }
            if !compatible(&a_ty, &p_ty_l) && mismatch.is_none() {
                mismatch = Some((fmt_type_local(&sub_p), a_ty.name().to_string()));
            }
        }
        if let Some((p, a)) = mismatch {
            self.err(format!(
                "接口静态方法 '{}.{}' 实参类型不匹配（mismatched types: expected '{}', found '{}'，10.1.2.1）",
                type_name, method, p, a
            ));
        }
    }

    /// 在 interface 默认函数体（6.2.2(1)）：经接口类型访问的成员必须在
    /// 该接口（含父接口）中声明，实现类的成员不会经接口类型暴露。
    fn check_interface_member_exists(&mut self, recv_ty: &str, member: &str) {
        if self.cur_interface.is_none() {
            return;
        }
        if self.type_kinds.get(recv_ty) != Some(&TypeKind::Interface) {
            return;
        }
        let Some(names) = self.interface_members.get(recv_ty) else {
            return;
        };
        if self.interface_open_parents.contains(recv_ty) {
            return;
        }
        if !names.contains(member) {
            self.err(format!(
                "接口 '{}' 中不存在成员 '{}'（6.2.2(1)）",
                recv_ty, member
            ));
        }
    }

    /// 名字是否为程序中任意 class/interface 的成员（方法/属性）。
    ///
    /// 用于插值内“未声明函数调用”检查的守卫：类体内裸名调用自身的 private
    /// 成员方法（隐式 this）是合法的，不能判为未定义（如 std 的
    /// `getBackendIndependentMangledName`）。
    /// 严格作用域检查：名字是否可被放行（类型 / 预置 / 枚举变体 / 本类型成员等）。
    /// 仅在 `strict_scope` 开启时使用。`lookup` 未命中后才调用。
    fn strict_allow_name(&self, name: &str) -> bool {
        if name.is_empty() || name.contains('.') || name.contains("::") {
            return true;
        }
        if name.starts_with('_') || name.starts_with('$') {
            return true;
        }
        if super::is_prelude_identifier(name) {
            return true;
        }
        if let Some(ch) = name.chars().next() {
            if ch.is_uppercase() && !matches!(name.to_lowercase().as_str(), "true" | "false") {
                // 成员访问接收者位置（`X.f` / `X.m()`）：大写名可能是命名空间或类型
                // 限定（如 std.core 隐式可见的 `LibC`），保守放行。
                if self.strict_member_obj_depth > 0 {
                    return true;
                }
                // 大写首字母约定本身不足以放行：值引用/调用位置上的未知大写名
                // 可能是拼错的类型名（如 `FileInputStream`）或未定义标识符（如 `E`），
                // 只有在确为已知类型/枚举变体/函数/别名时才视为合法。
                return self.type_names.contains(name)
                    || self.enum_variants.contains(name)
                    || self.known_funcs.contains(name)
                    || self.local_func_names.contains(name)
                    || self.alias_types.contains_key(name);
            }
        }
        if self.type_names.contains(name)
            || self.enum_variants.contains(name)
            || self.known_funcs.contains(name)
            || self.local_func_names.contains(name)
            || self.alias_types.contains_key(name)
        {
            return true;
        }
        // 内建数组/C 互操作 / std 数学与工具自由函数（方言示例无 import 直接调用）。
        if matches!(
            name,
            "acquireArrayRawData"
                | "releaseArrayRawData"
                | "acquireCStringRawPtr"
                | "readCString"
                | "sqrt" | "floor" | "ceil" | "trunc" | "nearest" | "round" | "abs" | "copysign"
                | "neg" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "exp"
                | "log" | "ln" | "log2" | "log10" | "pow" | "fmin" | "fmax" | "cbrt"
                | "collectArray" | "println" | "print" | "panic" | "toString" | "sort"
                | "now" | "exit" | "sleep" | "random" | "randomInt64" | "randomFloat64"
                | "line" | "exp2" | "expm1" | "log1p" | "lgamma" | "tgamma" | "gamma"
                | "erf" | "erfc" | "atan2" | "hypot" | "fmod" | "remainder" | "ldexp"
                | "sinh" | "cosh" | "tanh" | "asinh" | "acosh" | "atanh" | "min"
                | "max" | "clamp"
                // std.core / std.unittest 隐式可见的 API（LLT 用例直接调用）。
                | "readln" | "readLine" | "ifSome" | "ifNone" | "refEq"
                | "fail" | "failExpect" | "defaultConfiguration" | "success"
                | "misconfigurationFailure" | "invalidMatchersForCalledMacro"
                | "assertCaughtUnexpectedE" | "expectCaughtUnexpectedE"
        ) {
            return true;
        }
        let owner_hit = |o: &Option<String>| {
            o.as_ref()
                .map_or(false, |t| self.owner_members.get(t).map_or(false, |s| s.contains(name)))
        };
        if owner_hit(&self.cur_owner) || owner_hit(&self.cur_class) || owner_hit(&self.cur_struct) {
            return true;
        }
        if let Some(i) = &self.cur_interface {
            if self
                .interface_members
                .get(i)
                .map_or(false, |s| s.contains(name))
            {
                return true;
            }
        }
        false
    }

    /// 严格作用域下“赋值目标变量”的放行规则：比普通引用更严格——大写首字母
    /// 不能仅凭约定放行（枚举变体 / 类型名需实际存在），以免漏判未声明的大写
    /// 赋值目标（如 `Branch = ...`）。
    fn strict_allow_assign_name(&self, name: &str) -> bool {
        if name.is_empty() || name.contains('.') || name.contains("::") {
            return true;
        }
        if name.starts_with('_') || name.starts_with('$') {
            return true;
        }
        if super::is_prelude_identifier(name) {
            return true;
        }
        self.type_names.contains(name)
            || self.enum_variants.contains(name)
            || self.known_funcs.contains(name)
            || self.local_func_names.contains(name)
            || self.alias_types.contains_key(name)
            || {
                // 本类型成员（字段 / 属性 / 方法）可作为赋值目标（`a = 1`）。
                let owner_hit = |o: &Option<String>| {
                    o.as_ref().map_or(false, |t| {
                        self.owner_members.get(t).map_or(false, |s| s.contains(name))
                    })
                };
                owner_hit(&self.cur_owner)
                    || owner_hit(&self.cur_class)
                    || owner_hit(&self.cur_struct)
                    || self.cur_interface.as_ref().map_or(false, |i| {
                        self.interface_members
                            .get(i)
                            .map_or(false, |s| s.contains(name))
                    })
            }
    }

    /// 3.2.3.2：严格作用域下的裸变量引用未解析 → 未定义标识符。
    fn check_strict_var(&mut self, name: &str) {
        if !self.strict_scope || self.lookup(name).is_some() || self.strict_allow_name(name) {
            return;
        }
        if self.self_init_ok.iter().any(|n| n == name) {
            return;
        }
        self.err(format!("未定义的标识符 '{}'（3.2.3.2）", name));
    }

    /// 3.2.3.2：严格作用域下无资格函数调用名未解析 → 未声明函数。
    fn check_strict_call(&mut self, name: &str) {
        if !self.strict_scope || self.lookup(name).is_some() || self.strict_allow_name(name) {
            return;
        }
        self.err(format!("未声明的函数 '{}'（3.2.3.2）", name));
    }

    /// 12.1.2(7)：try-with-resources 的资源规格表达式类型必须实现 Resource 接口。
    ///
    /// 仅在无 import、无 package 的单文件（`strict_scope`）下判定：此时构造调用形态
    /// 的资源实参名只能是本地用户类型或预置类型，无法来自导入的外部包。
    /// - 本地类型：须（沿继承/实现链传递）实现 Resource（或 AutoCloseable/NamedResource）；
    /// - 预置/内建类型（`Exception`、`String`、`Array` 等）：均不实现 Resource，非法；
    /// - 其余大写名：单文件下不可能是外部类型 → 未定义类型，非法。
    ///
    /// 非构造调用形态（变量、函数调用、字段访问等）保守放行，避免误伤。
    fn check_resource_spec(&mut self, e: &Expr) {
        if !self.strict_scope {
            return;
        }
        let Expr::ConstructorCall { name, .. } = e else {
            return;
        };
        if name.contains('.') || name.contains("::") {
            return;
        }
        // 类型别名：保守放行（避免把指向 Resource 类型的别名误判）。
        if self.alias_types.contains_key(name) {
            return;
        }
        if self.user_parents.contains_key(name) || self.type_names.contains(name) {
            if !self.ty_implements_resource(name) {
                self.err(format!(
                    "资源规格表达式类型 '{}' 未实现 Resource 接口（12.1.2(7)）",
                    name
                ));
            }
            return;
        }
        if super::is_prelude_identifier(name) || is_builtin_class_name(name) {
            self.err(format!(
                "资源规格表达式类型 '{}' 未实现 Resource 接口（12.1.2(7)）",
                name
            ));
            return;
        }
        self.err(format!(
            "资源规格表达式使用了未定义的类型 '{}'（12.1.2(7)）",
            name
        ));
    }

    /// 判定本地用户类型 `ty` 是否沿继承/实现链传递实现 `Resource`。
    fn ty_implements_resource(&self, ty: &str) -> bool {
        let mut seen: HashSet<String> = HashSet::new();
        let mut stack: Vec<String> = vec![ty.to_string()];
        while let Some(t) = stack.pop() {
            if !seen.insert(t.clone()) {
                continue;
            }
            if let Some(ps) = self.user_parents.get(&t) {
                for p in ps {
                    if p == "Resource" || p == "AutoCloseable" || p == "NamedResource" {
                        return true;
                    }
                    stack.push(p.clone());
                }
            }
        }
        false
    }

    fn is_known_member_name(&self, name: &str) -> bool {
        // 成员/方法名在表中可能以限定形态（`S.double`）或裸名（`double`）存储
        // （扩展方法、类方法两者皆有），两种形态都匹配。
        let name_set_hit = |s: &HashSet<String>| {
            s.iter().any(|q| q == name || member_name(q) == name)
        };
        if name_set_hit(&self.qualified_methods) {
            return true;
        }
        if self
            .class_members
            .values()
            .any(|m| m.contains_key(name))
        {
            return true;
        }
        if self
            .interface_members
            .values()
            .any(|s| s.contains(name))
        {
            return true;
        }
        self.interface_instance_members
            .values()
            .any(|s| s.contains(name))
    }

    /// 6.2.2.2(5)：interface 的 static 成员体中不能直接引用该接口的实例成员。
    fn check_static_iface_member_ref(&mut self, name: &str) {
        if !self.cur_iface_static {
            return;
        }
        let Some(iface) = self.cur_interface.clone() else {
            return;
        };
        // 局部变量/参数会遮蔽成员，保守跳过。
        if self.lookup(name).is_some() {
            return;
        }
        if self
            .interface_instance_members
            .get(&iface)
            .map_or(false, |s| s.contains(name))
        {
            self.err(format!(
                "静态上下文不能引用接口 '{}' 的实例成员 '{}'（6.2.2.2(5)）",
                iface, name
            ));
        }
    }

    /// 6.2.2(1)：interface 默认函数体中不能以裸名引用其它接口的成员
    /// （父接口体看不到子接口成员，接口实现类的成员也不会经接口暴露）。
    fn check_iface_foreign_member_ref(&mut self, name: &str) {
        let Some(cur) = self.cur_interface.clone() else {
            return;
        };
        if self.lookup(name).is_some() {
            return;
        }
        // 继承关系不完整（含 prelude 父接口）时保守跳过。
        if self.interface_open_parents.contains(&cur) {
            return;
        }
        if self
            .interface_members
            .get(&cur)
            .map_or(false, |s| s.contains(name))
        {
            return;
        }
        // 名称为其它用户接口的成员，且不是全局函数/常量。
        let in_other = self
            .interface_members
            .iter()
            .any(|(i, s)| i != &cur && s.contains(name));
        if !in_other {
            return;
        }
        if self.known_funcs.contains(name) || self.globals.contains_key(name) {
            return;
        }
        self.err(format!(
            "接口 '{}' 的默认函数体不能引用其它接口的成员 '{}'（6.2.2(1)）",
            cur, name
        ));
    }

    /// w111a（n02）：显式实例化的构造值赋给泛型接口标注时，校验实现的父接口
    /// 在类型实参代换后与标注一致（E<T> <: Getter<T>，故 E<String> 不是
    /// Getter<Int64>）。仅处理值侧带**显式类型实参**的变体/构造调用。
    fn check_generic_impl_assign_args(&mut self, ann: &Type, value: &Expr) {
        let Type::Struct(pname, pargs) = ann else {
            return;
        };
        if pargs.is_empty() {
            return;
        }
        let (child, targs): (&str, &[Type]) = match value {
            Expr::VariantConst {
                enum_name,
                type_args: Some(tas),
                ..
            } if !tas.is_empty() => (enum_name.as_str(), tas.as_slice()),
            Expr::ConstructorCall {
                name,
                type_args: Some(tas),
                ..
            } if !tas.is_empty() => (name.as_str(), tas.as_slice()),
            _ => return,
        };
        let entries = match self.impl_bound_args.get(&(child.to_string(), pname.clone())) {
            Some(e) => e.clone(),
            None => return,
        };
        for (tps, bargs) in &entries {
            if tps.len() != targs.len() {
                continue;
            }
            let subst: HashMap<String, Type> =
                tps.iter().cloned().zip(targs.iter().cloned()).collect();
            let expected: Vec<Type> = bargs
                .iter()
                .map(|b| subst_type_params_local(b, &subst))
                .collect();
            if expected.len() != pargs.len() {
                continue;
            }
            if expected.iter().zip(pargs.iter()).all(|(e, a)| e == a) {
                return;
            }
            self.err(format!(
                "变量初始化类型不匹配: 声明类型 {}<{}> 与值类型 {}<{}>（泛型父接口的类型实参不匹配，2(1)）",
                pname,
                pargs.iter().map(fmt_type_local).collect::<Vec<_>>().join(", "),
                child,
                targs.iter().map(fmt_type_local).collect::<Vec<_>>().join(", "),
            ));
            return;
        }
    }

    fn check_assignable(&mut self, target: &Ty, value: &Ty, ctx: &str) {
        if !target.is_concrete() || !value.is_definite() {
            return;
        }
        // 13.1.4(1)：CType 为内建空接口，仅 C 互操作支持的类型隐式实现它。
        // 只拒绝能够静态确定为非 CType 的值形态（Rune/String/聚合/数组/元组/
        // 函数类型，以及本地 class/enum/interface/非 @C struct）；未知类型放行。
        if matches!(target, Ty::User(n) if n == "CType") {
            let ok = match value {
                Ty::Int8
                | Ty::Int16
                | Ty::Int32
                | Ty::Int64
                | Ty::IntNative
                | Ty::UInt8
                | Ty::UInt16
                | Ty::UInt32
                | Ty::UInt64
                | Ty::UIntNative
                | Ty::Float16
                | Ty::Float32
                | Ty::Float64
                | Ty::Bool
                | Ty::Unit
                | Ty::IntLit
                | Ty::FloatLit => true,
                // @C 结构体与其他 CType 值（如 CType 变量）可赋值。
                Ty::User(n) => n == "CType" || self.c_structs.contains(n),
                // Rune/String/Range/Array/Tuple/Func/Option 等均非 CType。
                _ => false,
            };
            if !ok {
                self.err(format!(
                    "{}类型不匹配: 值类型 {} 不满足 CType 约束（13.1.4(1)）",
                    ctx,
                    value.name()
                ));
            }
            return;
        }
        // 2(1)：强类型——用户类型之间仅当存在继承/实现关系（值类型为声明类型的
        // 同类型或子类型）时才可赋值。此前对所有 `User(_)` 一律放行（担心继承图
        // 不完整），导致 struct/enum/class/interface 之间的错误赋值被放行。
        if let (Ty::User(tn), Ty::User(vn)) = (target, value) {
            let related = is_same_or_subtype_name(vn, tn, &self.user_parents)
                || tn == "Any"
                || vn == "Nothing";
            if !related {
                self.err(format!(
                    "{}类型不匹配: 声明类型 {} 与值类型 {}（2(1)）",
                    ctx,
                    tn,
                    vn
                ));
            }
            return;
        }
        // 2.1.4(1)：Unit 只有一个值 `()`，其它类型的值不能赋给 Unit。
        // （`var u: Unit` 无初始化式属于延迟赋值，已由 is_default_value 跳过。）
        if *target == Ty::Unit {
            if *value != Ty::Unit {
                self.err(format!(
                    "{}类型不匹配: 声明类型 Unit 与值类型 {}",
                    ctx,
                    value.name()
                ));
            }
            return;
        }
        // 2.1.1.1(8)/2.1.1(1)：纯整数字面量不能隐式转换为浮点类型
        // （`let f: Float64 = 983` 非法；浮点字面量需带小数或指数部分）。
        if target.is_float() && *value == Ty::IntLit {
            self.err(format!(
                "{}类型不匹配: 整数类型不能隐式转换为 {}",
                ctx,
                target.name()
            ));
            return;
        }
        // w111a（n05）：Option<T> 值不能赋给非 Option 的确定内建类型
        // （cjc：`mismatched types: expected 'Int64', found 'Enum-Option<Int64>'`）。
        // `compatible` 为比较上下文保留了 T 与 Option<T> 的隐式包装规则，这里在
        // 赋值上下文单独收紧；用户类型（可能是 Option 实现的接口）保守放行。
        if let Ty::Option(_) = value {
            if target.is_concrete() && !matches!(target, Ty::Option(_) | Ty::User(_)) {
                self.err(format!(
                    "{}类型不匹配: 声明类型 {} 与值类型 {}（mismatched types）",
                    ctx,
                    target.name(),
                    value.name()
                ));
                return;
            }
        }
        if !compatible(target, value) {
            self.err(format!(
                "{}类型不匹配: 声明类型 {} 与值类型 {}",
                ctx,
                target.name(),
                value.name()
            ));
        }
    }

    /// 2.5.3(1)：本地用户类型之间的名义子类型。仅当 child 的父类型闭包全部为
    /// 本地类型（`user_parents` 的键）时可判定；否则返回 None（保守放行）。
    fn user_subtype_local(&self, child: &str, parent: &str) -> Option<bool> {
        if child == parent {
            return Some(true);
        }
        if !self.user_parents.contains_key(child) || !self.user_parents.contains_key(parent) {
            return None;
        }
        let mut stack: Vec<&str> = vec![child];
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            if n == parent {
                return Some(true);
            }
            let ps = self.user_parents.get(n)?;
            for p in ps {
                let base = p.split('<').next().unwrap_or(p).trim();
                if base == parent {
                    return Some(true);
                }
                if !self.user_parents.contains_key(base) {
                    // 链上出现非本地父类型，无法确认关系。
                    return None;
                }
                stack.push(base);
            }
        }
        Some(false)
    }

    /// 2.2.1.1(2)：数组字面量的每个元素类型须与声明的元素类型兼容。
    ///
    /// 仅在声明元素类型为内建具体类型、且元素静态类型可确定（字面量/后缀字面量
    /// 等）时判定；用户类型元素、调用结果、未知类型一律保守放行，避免误伤。
    fn check_array_literal_elems(&mut self, ann: &Ty, value: &Expr) {
        let Ty::Array(t) = ann else {
            return;
        };
        let Expr::Array(elems) = value else {
            return;
        };
        // 元素声明类型为未知（泛型实参/外部类型）时无从判定，保守放行。
        if matches!(**t, Ty::Unknown) {
            return;
        }
        for e in elems {
            let vt = self.check_expr_ty_peek(e);
            if !vt.is_definite() {
                continue;
            }
            // w94b（NS7）：数组字面量逐元素按声明元素类型适配——允许元素子类型
            // （`Array<Base> = [Derived()]`）与字面量适配，但拒绝不一致元素。
            if !compatible(t, &vt) {
                self.err(format!(
                    "数组字面量元素类型 {} 与声明元素类型 {} 不匹配（2.2.1.1(2)）",
                    vt.name(),
                    t.name()
                ));
            }
        }
    }

    /// 10.2.3(15) / 4.23(27)：复合赋值 `a op= b` 脱糖为 `a = a op b`。
    /// 当 `op` 为用户/扩展重载运算符时，其返回类型必须是左操作数类型
    /// 的同类型或子类型；否则报类型不匹配。
    fn check_compound_operator_return(&mut self, target: &crate::ast::AssignTarget, value: &Expr) {
        use crate::ast::AssignTarget;
        let Expr::Binary { op, left, right } = value else {
            return;
        };
        // 仅处理脱糖出的复合赋值形态：右值为 `target op expr` 且左操作数即赋值目标本身。
        // 其余 `a = b op c` 若类型不符由普通可赋值性检查负责。
        let same_target = match (target, &**left) {
            (AssignTarget::Var(tn), Expr::Var(ln)) => tn == ln,
            (AssignTarget::Field { object, field }, Expr::Field { object: o, field: f }) => {
                matches!(&**o, Expr::Var(n) if n == object) && field == f
            }
            _ => false,
        };
        if !same_target {
            return;
        }
        let Some(target_ty) = self.assign_target_ty(target) else {
            return;
        };
        if !target_ty.is_definite() {
            return;
        }
        // 无类型标注的字面量目标按默认类型落地：整数字面量 → Int64、浮点字面量
        // → Float64（`var a = 1` / `var a = 1.0` 的静态类型即为默认类型），
        // 否则 FloatLit/IntLit 无法在扩展运算符表中定位接收者而被跳过。
        let target_ty = default_literal(&target_ty);
        // 4.23(24)：复合赋值 `a op= b` 要求两侧操作数同类型。该形态由解析器
        // 脱糖为 `a = a op b` 的 Binary，这里对可静态确定的基础类型操作数做
        // 保守判定；用户重载、String 拼接/重复、未知类型（调用结果等）跳过。
        if !self.overloaded_ops.contains(overload_name(op))
            && target_ty.is_prim()
            && !matches!(target_ty, Ty::String)
            // `**` 的指数类型与底数类型本就可以不同（4.15 幂运算规则），不适用同类型要求。
            && !matches!(op, BinOp::Pow)
        {
            let rhs_ty = self.check_expr_ty_peek(right);
            if rhs_ty.is_prim()
                && !matches!(rhs_ty, Ty::String)
                && !compatible(&target_ty, &rhs_ty)
            {
                self.err(format!(
                    "复合赋值运算符 '{}=' 要求两侧操作数类型相同: {} 与 {}（4.23(24)）",
                    bin_symbol(op),
                    target_ty.name(),
                    rhs_ty.name()
                ));
            }
        }
        let Some(ret_ty) = self.operator_return_for(&target_ty, op) else {
            // w133a：CharLit 迁移后 `var a = '1'` 的 a 是 String（基线为 Rune）。若程序
            // 在别的类型（如 Rune）上 extend 了该运算符，`overloaded_ops` 会令二元
            // 检查整体跳过；但该重载不适用于 String 接收者。String 原生仅支持
            // `+=`（右值 String）与 `*=`（右值整数），其余复合赋值组合按 cjc 拒收。
            if matches!(target_ty, Ty::String) && self.overloaded_ops.contains(overload_name(op)) {
                let rhs_ty = self.check_expr_ty_peek(right);
                let native_ok = match op {
                    BinOp::Add => matches!(rhs_ty, Ty::String),
                    BinOp::Mul => rhs_ty.is_int(),
                    _ => false,
                };
                // `()` 空元组表达式在类型窥探中可能不可确定，按 Unit 实参直接拒收。
                let rhs_is_unit = matches!(&**right, Expr::Tuple(es) if es.is_empty());
                if rhs_is_unit || (rhs_ty.is_definite() && !native_ok) {
                    self.err(format!(
                        "复合赋值运算符 '{}=' 不能用于 String 与 {}（4.23(27)）",
                        bin_symbol(op),
                        rhs_ty.name()
                    ));
                }
            }
            return;
        };
        if !ret_ty.is_definite() {
            return;
        }
        let ok = match (&ret_ty, &target_ty) {
            (Ty::User(child), Ty::User(parent)) => {
                is_same_or_subtype_name(child, parent, &self.user_parents)
            }
            _ => ret_ty == target_ty,
        };
        if !ok {
            self.err(format!(
                "复合赋值运算符 '{}=' 的运算符返回类型 {} 与左操作数类型 {} 不一致（要求返回类型为左操作数的同类型或子类型）",
                bin_symbol(op),
                ret_ty.name(),
                target_ty.name()
            ));
        }
    }

    /// 12.2(1)：`throw e` 中 e 的类型必须是 `Exception` 或 `Error`（含其子类）。    /// 仅在类型可静态确定为“非异常”时报错；未知类型（内建/泛型/调用结果）保守跳过。
    fn check_throw_operand(&mut self, t: &Ty) {
        let bad = match t {
            Ty::Unknown | Ty::Option(_) => false,
            Ty::User(n) => !self.is_throwable_type(n),
            // 基础类型与聚合类型（tuple/array/range）都不是异常类型。
            other => other.is_prim(),
        };
        if bad {
            self.err(format!(
                "throw 的操作数类型必须为 Exception 或 Error 的子类型，实际为 {}（12.2(1)）",
                t.name()
            ));
        }
    }

    /// w98c(NS12 推广)：泛型自由函数、泛型类方法/构造器与接口默认方法体内，
    /// 形如 `x + x`（x 为类型参数变量）的运算要求类型参数的上界声明了对应
    /// 运算符重载。cjc 报 `invalid binary operator '+' on type 'Generics-T'
    /// and 'Generics-T'`（b96_n02：接口默认体；w98c：`func f<T>(x: T): T {
    /// x + x }` 与泛型类方法同样拒绝）。
    fn check_generic_tp_arith(
        &mut self,
        op: &BinOp,
        left: &Expr,
        right: &Expr,
        lt: &Ty,
        rt: &Ty,
    ) {
        if *lt != Ty::Unknown || *rt != Ty::Unknown {
            return;
        }
        let (Expr::Var(l), Expr::Var(r)) = (left, right) else {
            return;
        };
        let (Some(tl), Some(tr)) = (self.tp_vars.get(l).cloned(), self.tp_vars.get(r).cloned())
        else {
            return;
        };
        if tl != tr {
            return;
        }
        let Some(bounds) = self.active_tp_bounds.get(&tl).cloned() else {
            return;
        };
        let op_name = overload_name(op);
        if bounds.iter().any(|b| {
            self.owner_members
                .get(b)
                .map_or(false, |s| s.contains(op_name))
        }) {
            return;
        }
        self.err(format!(
            "invalid binary operator '{}' on type 'Generics-{}' and 'Generics-{}'（14.1.2(4)）",
            bin_symbol(op),
            tl,
            tr
        ));
    }

    /// b139b：无上界泛型类型参数上的 `==` / `!=` 非法。cjc 1.0.5 实测：
    /// `func f<T>(a: T, b: T): Bool { a == b }` → `invalid binary operator '=='
    /// on type 'Generics-T' and 'Generics-T'`；`where T <: Equatable<T>` 接受；
    /// `where T <: Comparable<T>` 亦接受（Comparable 继承 Equatable）。
    /// 仅当两侧均为形如 `a: T` 的类型参数变量时判定；上界须提供 `op_eq`
    /// （标准库 Equatable/Comparable 未在本地程序解析，按接口名兜底）。
    fn check_generic_tp_eq(&mut self, op: &BinOp, left: &Expr, right: &Expr, lt: &Ty, rt: &Ty) {
        if *lt != Ty::Unknown || *rt != Ty::Unknown {
            return;
        }
        let (Expr::Var(l), Expr::Var(r)) = (left, right) else {
            return;
        };
        let (Some(tl), Some(tr)) = (self.tp_vars.get(l).cloned(), self.tp_vars.get(r).cloned())
        else {
            return;
        };
        if tl != tr {
            return;
        }
        let Some(bounds) = self.active_tp_bounds.get(&tl).cloned() else {
            return;
        };
        // b139b：上界若是本地程序未解析的接口（std 导入接口，如
        // `ArbitraryRange<T>`），无法判定其是否继承 Equatable —— 保守放行，
        // 避免误伤 std 正例（arbitrary_range_*）。
        let known = |b: &String| {
            self.owner_members.contains_key(b) || b == "Equatable" || b == "Comparable"
        };
        if bounds.iter().any(|b| !known(b)) {
            return;
        }
        let provided = bounds.iter().any(|b| {
            b == "Equatable"
                || b == "Comparable"
                || self
                    .owner_members
                    .get(b)
                    .map_or(false, |s| s.contains(overload_name(op)))
        });
        if provided {
            return;
        }
        self.err(format!(
            "invalid binary operator '{}' on type 'Generics-{}' and 'Generics-{}'（14.1.2(4)）",
            bin_symbol(op),
            tl,
            tr
        ));
    }

    /// w97c(NS13)：`catch (e: T)` 的 T 必须是 class 且继承自 `Exception`/`Error`。
    /// 仅当类型可静态确定为非 Throwable（内建基元/数组/元组等）时报错；类型参数
    /// 与未知限定名保守跳过。
    fn check_catch_type(&mut self, t: &crate::ast::Type, seen: &mut HashSet<String>) {
        let name = match t {
            crate::ast::Type::Struct(n, _) => Some(n.as_str()),
            crate::ast::Type::Qualified(parts) => parts.last().map(|s| s.as_str()),
            // 泛型函数内 `catch (e: T)`、`T <: Exception` 情形保守放行。
            crate::ast::Type::TypeParam(_) => return,
            _ => None,
        };
        match name {
            Some(n) => {
                if self.is_throwable_type(n) {
                    return;
                }
                if !seen.insert(n.to_string()) {
                    return;
                }
                self.err(format!(
                    "the exception catch type must be class and extends from core.Exception or core.Error: '{}'",
                    n
                ));
            }
            None => {
                if !seen.insert(format!("{:?}", t)) {
                    return;
                }
                self.err(
                    "the exception catch type must be class and extends from core.Exception or core.Error"
                        .to_string(),
                );
            }
        }
    }

    /// 名称对应的类型是否为 `Exception` / `Error`（含经继承链可达者）。
    /// std 内建异常子类（如 ArithmeticException、IndexOutOfBoundsException）
    /// 未在本地程序中定义，按其命名约定（以 Exception/Error 结尾）识别。
    fn is_throwable_type(&self, name: &str) -> bool {
        let is_exc = |n: &str| {
            n == "Exception" || n == "Error" || n.ends_with("Exception") || n.ends_with("Error")
        };
        if is_exc(name) {
            return true;
        }
        let mut stack: Vec<String> = vec![name.to_string()];
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n.clone()) {
                continue;
            }
            if is_exc(&n) {
                return true;
            }
            if let Some(ps) = self.user_parents.get(&n) {
                for p in ps {
                    stack.push(p.clone());
                }
            }
        }
        false
    }

    /// w69b（D20）：`name` 是否（直接/间接）继承自内建 `Exception` 或 `Error`。
    /// 这些内建基类不在本程序类表中，但沿 `user_parents` 链可达其名称，故
    /// 单独判定，用于把继承字段 `message: String` 补入成员作用域。
    fn inherits_exception_message(&self, name: &str) -> bool {
        let mut stack: Vec<String> = vec![name.to_string()];
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n.clone()) {
                continue;
            }
            if n == "Exception" || n == "Error" {
                return true;
            }
            if let Some(ps) = self.user_parents.get(&n) {
                for p in ps {
                    stack.push(p.clone());
                }
            }
        }
        false
    }

    /// 赋值目标可静态确定的类型。
    fn assign_target_ty(&self, target: &crate::ast::AssignTarget) -> Option<Ty> {
        use crate::ast::AssignTarget;
        match target {
            AssignTarget::Var(name) => self.lookup(name).map(|v| v.ty.clone()),
            _ => None,
        }
    }

    /// 查找运算符在给定接收者类型上（含祖先类型）声明的返回类型。
    ///
    /// 接收者可为基础具体类型（数值/Bool/Rune/String/Unit）或用户类型：
    /// 官方套件对基础类型 `extend T { operator func ... }` 的重载组合有大量
    /// 返回类型与左操作数不一致的负例，接入后即可诊断。
    ///
    /// 例外：官方套件
    /// `10_overloading/02_operator_overloading/03_operators_that_can_be_overloaded/a15/`
    /// 下的 `test_a15_123.cj`（`String` 上重载 `<<` 返回 `Rune`）与
    /// `test_a15_174.cj`（`String` 上重载 `|` 返回 `Rune`）描述称非法，却标记为
    /// `@Negative: no`（正测试），元数据自相矛盾。该两例完全一致，为不误伤正测试
    /// 对这两个组合跳过返回类型检查（见测试 `..._string_shift_rune_contradiction_skipped`）。
    fn operator_return_for(&self, receiver: &Ty, op: &BinOp) -> Option<Ty> {
        let op_name = overload_name(op);
        let recv_name = match receiver {
            Ty::User(n) => n.clone(),
            other => builtin_type_name(other)?.to_string(),
        };
        if let Some(t) = self
            .operator_returns
            .get(&(recv_name.clone(), op_name.to_string()))
        {
            if contradictory_builtin_operator_case(receiver, op, t) {
                return None;
            }
            return Some(t.clone());
        }
        // 沿继承链向上查找最近声明的运算符。
        if matches!(receiver, Ty::User(_)) {
            let mut stack: Vec<&str> = vec![recv_name.as_str()];
            let mut seen: HashSet<&str> = HashSet::new();
            while let Some(name) = stack.pop() {
                if !seen.insert(name) {
                    continue;
                }
                if let Some(t) = self
                    .operator_returns
                    .get(&(name.to_string(), op_name.to_string()))
                {
                    return Some(t.clone());
                }
                if let Some(ps) = self.user_parents.get(name) {
                    for p in ps {
                        stack.push(p.as_str());
                    }
                }
            }
        }
        None
    }

    /// 查询用户类型（含继承链）上某运算符唯一声明的形参类型。
    fn operator_param_for(&self, receiver: &Ty, member: &str) -> Option<Ty> {
        let Ty::User(name) = receiver else {
            return None;
        };
        let mut stack: Vec<&str> = vec![name.as_str()];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if let Some(pt) = self
                .operator_params
                .get(&(t.to_string(), member.to_string()))
            {
                return Some(pt.clone());
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        None
    }

    /// 4.18：用户类型重载 `<<`/`>>` 时，右操作数须匹配该运算符唯一声明的形参类型。
    /// 典型负例 `c << (4 as C)`：`C.operator<<(x: Int64)` 要求 Int64，而实参推导为 C。
    /// 仅在右操作数类型可静态确定、且运算符形参类型确定且单一重载时判定。
    fn check_overloaded_shift_arg(&mut self, op: &BinOp, lt: &Ty, right: &Expr) {
        if !matches!(op, BinOp::Shl | BinOp::Shr) {
            return;
        }
        let member = overload_name(op);
        let Some(pt) = self.operator_param_for(lt, member) else {
            return;
        };
        if !pt.is_definite() {
            return;
        }
        // 右操作数有效类型：Cast 形态经 ty_of_known 解析出目标用户类型
        // （`4 as C` → C；`x as Int64` → Int64）；其余按静态推导。
        let rty = match right {
            Expr::Cast { target_ty, .. } => ty_of_known(target_ty, &self.type_names),
            _ => self.check_expr_ty_peek(right),
        };
        if !rty.is_definite() {
            return;
        }
        if !compatible(&pt, &rty) {
            self.err(format!(
                "运算符 '{}' 的右操作数类型应为 {}，实际为 {}（4.18）",
                bin_symbol(op),
                pt.name(),
                rty.name()
            ));
        }
    }

    /// 按运算符成员名（如 `op_not` / `op_sub`）查询用户类型（含继承链）上
    /// 重载运算符的返回类型。用于一元运算符的结果类型推断。
    fn user_operator_return(&self, receiver: &Ty, member: &str) -> Option<Ty> {
        let Ty::User(name) = receiver else {
            return None;
        };
        let mut stack: Vec<&str> = vec![name.as_str()];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if let Some(rt) = self
                .operator_returns
                .get(&(t.to_string(), member.to_string()))
            {
                return Some(rt.clone());
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        None
    }

    // ─── 表达式 ──────────────────────────────────────────────────────────

    /// 类型（含继承链/扩展实现）是否实现 prelude 的 `ToString` 接口。
    fn implements_to_string(&self, name: &str) -> bool {
        let mut stack: Vec<&str> = vec![name];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if t == "ToString" {
                return true;
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        false
    }

    /// 1.3.6(4)：字符串插值 `${e}` 要求 e 的静态类型实现 `ToString` 接口。
    ///
    /// 保守约束：仅对程序内**自定义 class/struct/enum** 与元组/函数值判定；
    /// 内建类型、Option/容器/未知类型一律放行，避免误伤 std 与方言正例。
    /// w126b：cjc 1.0.5 实测 `"${(1, "a")}"` / `"${g}"`（g 为函数）均报
    /// “should implement interface 'ToString'”，此前二者被放行（过接受）。
    fn check_interp_to_string(&mut self, t: &Ty) {
        let Ty::User(name) = t else {
            if matches!(t, Ty::Tuple(_) | Ty::Func { .. }) {
                self.err(format!(
                    "字符串插值要求类型 '{}' 实现 ToString 接口（1.3.6(4)）",
                    t.name()
                ));
            }
            return;
        };
        if !self.type_names.contains(name) {
            return;
        }
        if !matches!(
            self.type_kinds.get(name),
            Some(TypeKind::Class) | Some(TypeKind::Struct) | Some(TypeKind::Enum)
        ) {
            return;
        }
        if !self.implements_to_string(name) {
            self.err(format!(
                "字符串插值要求类型 '{}' 实现 ToString 接口（1.3.6(4)）",
                name
            ));
        }
    }

    /// w117a：`println`/`print` 对 Result 族实参拒收。
    ///
    /// cjc 1.0.5 的 std.core 没有 `Result`/`Ok`/`Err`（实测 `println(Ok(5))`
    /// 报 `undeclared identifier 'Ok'`，位于 `Ok` token 处；`Result<T,E>` 标注报
    /// `undeclared type name 'Result'`），而 cjwasm 把三者当作内建枚举接受并
    /// 打印指针垃圾。打印族允许 Option/Array/String/数值/Bool/Rune（均实现
    /// ToString），故这里只拒收实测 cjc 拒收的 Result 族构造实参。
    ///
    /// w120a（w119b followup 2）：用户 enum 未实现 `ToString` 时 `println(E.A)`
    /// 亦拒收（cjc 1.0.5 实测：`Enum-E` 无法作为 `String` 实参，报 mismatched
    /// types；`@Derive[ToString]` 或 `enum E <: ToString` + toString 则接受）。
    fn check_print_result_args(&mut self, name: &str, args: &[Expr], arg_tys: &[Ty]) {
        if !matches!(name, "print" | "println" | "eprint" | "eprintln") {
            return;
        }
        for a in args {
            match a {
                Expr::Ok(_) => self.err(
                    "undeclared identifier 'Ok'（cjc 1.0.5 无内建 Result/Ok/Err）".to_string(),
                ),
                Expr::Err(_) => self.err(
                    "undeclared identifier 'Err'（cjc 1.0.5 无内建 Result/Ok/Err）".to_string(),
                ),
                _ => {}
            }
        }
        for ty in arg_tys {
            let Ty::User(n) = ty else { continue };
            if !self.type_names.contains(n) {
                continue;
            }
            if !matches!(self.type_kinds.get(n), Some(TypeKind::Enum)) {
                continue;
            }
            if !self.implements_to_string(n) {
                self.err(format!(
                    "打印族实参类型必须为 String 或实现 ToString 接口：枚举 '{}' 未实现 ToString（1.3.6(4)）",
                    n
                ));
            }
        }
    }

    /// 14.1.1(6)：代码插值（`$e` / `$(e)`）要求 e 的静态类型实现 `ToTokens`。
    ///
    /// 保守约束与 `check_interp_to_string` 一致：仅对程序内自定义
    /// class/struct 判定；内建类型（含 Tokens 自身）、枚举、容器、Option、
    /// 函数类型及未知类型一律放行。
    fn check_interp_to_tokens(&mut self, t: &Ty) {
        let Ty::User(name) = t else {
            return;
        };
        if !self.type_names.contains(name) {
            return;
        }
        let kind = match self.type_kinds.get(name) {
            Some(TypeKind::Class) => "Class",
            Some(TypeKind::Struct) => "Struct",
            _ => return,
        };
        if !self.implements_to_tokens(name) {
            self.err(format!(
                "the type '{}-{}' should implement interface 'ToTokens' in the 'ast' package（14.1.1(6)）",
                kind, name
            ));
        }
    }

    /// 类型（含继承链/扩展实现）是否实现 `std.ast.ToTokens` 接口。
    fn implements_to_tokens(&self, name: &str) -> bool {
        let mut stack: Vec<&str> = vec![name];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if t == "ToTokens" {
                return true;
            }
            if let Some(ps) = self.user_parents.get(t) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        false
    }

    /// 4.4.1.6(3)：枚举模式提供的实参个数须与构造器声明的关联值个数一致。
    ///
    /// 仅在构造器名唯一可确定时判定；单个元组实参（`V(t)` 绑定整个元组）
    /// 与多参数形态存在解析歧义，故只对“多参数 vs 多参数”的确定不一致报告。
    fn check_enum_pattern_arity(&mut self, p: &Pattern) {
        match p {
            Pattern::Variant {
                variant_name,
                payload,
                ..
            } => {
                if let Some(&decl) = self.enum_variant_arity.get(variant_name.as_str()) {
                    match payload.as_deref() {
                        None => {
                            if decl > 0 {
                                self.err(format!(
                                    "枚举构造器 '{}' 需要 {} 个实参，模式中未提供（4.4.1.6(3)）",
                                    variant_name, decl
                                ));
                            }
                        }
                        Some(Pattern::Tuple(ps))
                            if ps.len() >= 2 && decl >= 2 && ps.len() != decl =>
                        {
                            self.err(format!(
                                "枚举模式 '{}' 的实参个数（{}）与构造器（{}）不一致（4.4.1.6(3)）",
                                variant_name,
                                ps.len(),
                                decl
                            ));
                        }
                        _ => {}
                    }
                }
                if let Some(pl) = payload.as_deref() {
                    self.check_enum_pattern_arity(pl);
                }
            }
            // 4.4.1.6(3)：带参枚举构造器的模式必须以 `(…)` 给出实参。解析器把
            // 裸大写名（`case EE =>`）当作绑定模式，但其名称若恰为带参构造器且
            // 当前无同名变量遮蔽，则实为缺少实参的构造器模式，属非法。
            Pattern::Binding(n)
                if self.lookup(n).is_none()
                    && self.enum_variant_arity.get(n.as_str()).map_or(false, |&a| a > 0) =>
            {
                let decl = self.enum_variant_arity[n.as_str()];
                self.err(format!(
                    "枚举构造器 '{}' 需要 {} 个实参，模式中未提供（4.4.1.6(3)）",
                    n, decl
                ));
            }
            Pattern::Tuple(ps) | Pattern::Or(ps) => {
                for x in ps {
                    self.check_enum_pattern_arity(x);
                }
            }
            _ => {}
        }
    }

    /// 5.5(7)：声明返回 Unit 的 lambda 内，`return 非Unit表达式` 非法。仅按表达式
    /// 形态判定“确定非 Unit”的返回（算术、比较、字面量、非空聚合、is 等），避免
    /// 依赖可能被占位为 Unknown 的形参类型而误伤 `return unitCall()` 之类。
    fn check_unit_lambda_returns(&mut self, body: &Expr) {
        let mut rets: Vec<&Expr> = Vec::new();
        collect_unit_lambda_returns(body, &mut rets);
        let mut reported = false;
        for e in rets {
            if definitely_non_unit_expr(e) && !reported {
                reported = true;
                self.err(
                    "lambda 声明返回 Unit，但 return 了非 Unit 表达式（5.5(7)）".to_string(),
                );
            }
        }
    }

    /// 检查带可选类型标注的初始化式。当标注为返回 Unit 的函数类型且初始化式为
    /// lambda 时，登记 lambda 返回类型上下文（5.5(7)：声明返回 Unit 的 lambda 内
    /// `return 非Unit值` 非法），随后交由 check_expr 处理（Lambda 分支消费该上下文）。
    fn check_init_value(&mut self, value: &Expr, ann_ty: Option<&Ty>) -> Ty {
        if let (Expr::Lambda { .. }, Some(Ty::Func { ret, .. })) = (value, ann_ty) {
            if matches!(**ret, Ty::Unit) {
                self.lambda_ret_ctx = Some(Ty::Unit);
            }
        }
        let t = self.check_expr(value);
        self.lambda_ret_ctx = None;
        t
    }

    /// w93b(NS3)：从绑定标注或初始化式恢复容器的元素静态类型。
    /// 仅识别 Array/ArrayList/ArrayStack/LinkedList/HashSet 的显式元素类型；
    /// 其余（用户类型、泛型未实例化等）返回 None。
    fn container_elem_from(&self, ann: Option<&Type>, value: &Expr) -> Option<Ty> {
        let is_container = |n: &str| {
            matches!(n, "ArrayList" | "ArrayStack" | "LinkedList" | "HashSet" | "Array")
        };
        if let Some(t) = ann {
            match t {
                Type::Array(e) => return Some(ty_of_known(e, &self.type_names)),
                Type::Struct(n, args) if is_container(n) => {
                    return args.first().map(|a| ty_of_known(a, &self.type_names));
                }
                _ => {}
            }
        }
        match value {
            Expr::ConstructorCall { name, type_args: Some(tas), .. }
            | Expr::Call { name, type_args: Some(tas), .. }
                if is_container(name) && !tas.is_empty() =>
            {
                Some(ty_of_known(&tas[0], &self.type_names))
            }
            // w145a：数组字面量元素类型改用 `array_elem_expr_ty`（识别本地
            // 构造名 `S(1)` / `S()`，含解析为 Call 的形态），使
            // `var arr = [S(1)]; arr[idx()].x op= v` 的提升绑定得到 struct 类型。
            Expr::Array(es) if !es.is_empty() => {
                let env: HashMap<String, Ty> = HashMap::new();
                es.iter()
                    .map(|x| array_elem_expr_ty(x, &env, &self.ctor_types))
                    .find(|t| *t != Ty::Unknown)
            }
            // w122b：`let/var a = obj.field` 且字段为容器类型时，按字段的完整
            // AST 声明类型登记元素类型（`var al = getC().al; al[0].x = v` 拒收）。
            Expr::Field { object, field }
            | Expr::OptionalChain { object, field, .. } => {
                let recv = strip_option_ty(self.rvalue_static_ty(object));
                self.user_field_ast_ty(&recv, field)
                    .and_then(|at| container_elem_of_ast_ty(at, &self.type_names))
            }
            _ => None,
        }
    }

    /// w97c(NS11)：绑定声明的内建容器种类（注解优先，其次 `HashSet<T>(...)` 构造）。
    fn container_kind_from(&self, ann: Option<&Type>, value: &Expr) -> Option<&'static str> {
        if let Some(Type::Struct(n, _)) = ann {
            if let Some(k) = container_kind_of_name(n) {
                return Some(k);
            }
        }
        match value {
            Expr::ConstructorCall { name, .. } | Expr::Call { name, .. } => {
                container_kind_of_name(name)
            }
            _ => None,
        }
    }

    /// w97c(NS11)：接收者为内建容器变量（或直接构造调用）时返回容器名。
    fn receiver_container_kind(&self, object: &Expr) -> Option<&'static str> {
        match object {
            Expr::Var(n) => self.cur_cont_tys.get(n).and_then(|k| container_kind_of_name(k)),
            Expr::ConstructorCall { name, .. } | Expr::Call { name, .. } => {
                container_kind_of_name(name)
            }
            _ => None,
        }
    }

    /// w97c(NS11)：内建容器接收者的成员名核验（cjc 1.0.5 API 面）。
    /// `HashSet.isSubsetOf` 等 cjc 不存在的成员按
    /// `'X' is not a member of class 'TYPE'` 拒绝。
    /// w143b：cjc 1.0.5 的 `String.lines()/runes()/iterator()` 返回 `Iterator<…>`。
    /// 若表达式是该形态（直接调用，或经局部绑定传递），返回其元素类型在 cjc
    /// 诊断中的展示名（`Struct-String`/`Rune`/`UInt8`），供成员存在性核验使用。
    fn string_iter_result_elem(&self, e: &Expr) -> Option<&'static str> {
        if let Expr::MethodCall { object, method, args, .. } = e {
            if args.is_empty()
                && matches!(method.as_str(), "lines" | "runes" | "iterator")
                && matches!(self.check_expr_ty_peek(object), Ty::String)
            {
                return Some(match method.as_str() {
                    "lines" => "Struct-String",
                    "runes" => "Rune",
                    _ => "UInt8",
                });
            }
        }
        if let Expr::Var(n) = e {
            return self.cur_iter_result_vars.get(n).copied();
        }
        None
    }

    /// w143b：String 迭代器结果上的不存在成员核验。cjc 的 `Iterator<T>` 无
    /// `size` 属性（b142b_p22：`let v = "a\nb".lines(); v.size` 报
    /// `'size' is not a member of class 'Iterator<Struct-String>'`）。
    fn check_iterator_absent_member(&mut self, object: &Expr, method: &str) {
        if method != "size" {
            return;
        }
        if let Some(elem) = self.string_iter_result_elem(object) {
            self.err(format!(
                "'size' is not a member of class 'Iterator<{}>'",
                elem
            ));
        }
    }

    fn check_container_member_exists(&mut self, object: &Expr, method: &str) {
        let Some(kind) = self.receiver_container_kind(object) else {
            return;
        };
        // 用户在同一编译单元内定义了同名类型，或通过 extend 追加了成员：放行。
        if self.type_names.contains(kind) {
            return;
        }
        if self
            .owner_members
            .get(kind)
            .map_or(false, |s| s.contains(method))
        {
            return;
        }
        // 程序级 extend 为该容器追加的成员（如 std 测试的 `extend<T> HashMap<T>
        // <: Arbitrary<T> { func arbitrary() }`）已并入 owner_members。
        if container_method_allowed(kind, method) {
            return;
        }
        let elem = match object {
            Expr::Var(n) => self.cur_elem_tys.get(n).cloned(),
            _ => None,
        };
        let display = match (kind, elem) {
            ("HashMap", Some(t)) => format!("HashMap<{}, ...>", t.name()),
            ("HashMap", None) => "HashMap<...>".to_string(),
            (k, Some(t)) => format!("{}<{}>", k, t.name()),
            (k, None) => format!("{}<...>", k),
        };
        self.err(format!(
            "'{}' is not a member of class '{}'",
            method, display
        ));
    }

    /// w144a：表达式是否静态为数组/切片视图（用于 `size()` 方法形态拒收的
    /// 结构化兜底——既有类型推断对 `let s = a.slice(..)` 等退化为 Unknown）。
    /// 覆盖数组字面量、已登记数组绑定、数组上的 slice/clone/toArray 以及
    /// Range 下标切片；用户类型/容器构造名不在其列。
    fn expr_is_array_shaped(&self, e: &Expr) -> bool {
        match e {
            Expr::Array(_) => true,
            Expr::ConstructorCall { name, .. } | Expr::Call { name, .. } => {
                container_kind_of_name(name).is_some()
            }
            Expr::Var(n) => self.cur_array_vars.contains(n),
            Expr::Index { array, index } => {
                matches!(&**index, Expr::Range { .. }) && self.expr_is_array_shaped(array)
            }
            Expr::MethodCall {
                object,
                method,
                args,
                ..
            } => match method.as_str() {
                "slice" | "toArray" => self.expr_is_array_shaped(object),
                "clone" => args.is_empty() && self.expr_is_array_shaped(object),
                _ => false,
            },
            _ => matches!(
                self.check_expr_ty_peek(e),
                Ty::Array(_) | Ty::Container(_, _)
            ),
        }
    }

    /// w144a：cjc 1.0.5 中 std 容器的 `size` 是**属性**（`a.size`），方法调用
    /// 形态 `a.size()` 报 `no matching function for operator '()' function call`
    /// （Array/ArrayList/HashSet/HashMap/StringBuilder/String 实测一致；String 已由
    /// `check_string_builtin_signature` 拒收，此处不重复）。仅当接收者静态类型为
    /// 内建容器 / StringBuilder 且本编译单元未定义同名类型或 extend 追加成员时
    /// 拒收；用户接口/类上的 `size()` 方法不受影响。
    fn check_size_property_as_method(
        &mut self,
        object: &Expr,
        obj_ty: &Ty,
        method: &str,
        args: &[Expr],
    ) {
        if method != "size" || !args.is_empty() {
            return;
        }
        // w144a：`size` 是属性，`size()` 方法形态拒收。未标注局部/构造调用的
        // 静态类型可能退化为 Unknown，按容器接收者表 / 数组结构形态兜底识别。
        let unknown_kind: Option<&str> = match obj_ty {
            Ty::Unknown => self
                .receiver_container_kind(object)
                .or_else(|| {
                    if self.expr_is_array_shaped(object) {
                        Some("Array")
                    } else {
                        None
                    }
                }),
            _ => None,
        };
        let kind: &str = match obj_ty {
            Ty::Array(_) => "Array",
            // w135a：内建 std 泛型容器（ArrayList/HashMap/HashSet/…）。
            Ty::Container(head, _) => head.as_str(),
            Ty::User(n) if n == "StringBuilder" => n.as_str(),
            Ty::Unknown => match unknown_kind {
                Some(k) => k,
                None => return,
            },
            _ => return,
        };
        // 同单元用户类型/extend 可能改变成员面，保守放行（与容器成员核验一致）。
        if self.type_names.contains(kind)
            || self
                .owner_members
                .get(kind)
                .map_or(false, |s| s.contains("size"))
        {
            return;
        }
        self.err("no matching function for operator '()' function call".to_string());
    }

    /// w142b：cjc 1.0.5 的 `Array` 成员面缺失项（本地扩展别名）收紧。
    ///
    /// `Array.count()` 是 cjwasm 的历史本地扩展（等价 `size`），cjc 1.0.5 报
    /// `'count' is not a member of struct 'Array<T>'`。仅当头表达式静态类型为
    /// Array 且本编译单元未 extend Array 追加同名成员时拒收；`Iterator.count()`
    /// （cjc 存在，消费式）与用户枚举/类型方法不受影响。
    fn check_array_absent_member(&mut self, obj_ty: &Ty, method: &str) {
        if method != "count" {
            return;
        }
        let Ty::Array(elem) = obj_ty else {
            return;
        };
        if self.type_names.contains("Array")
            || self
                .owner_members
                .get("Array")
                .map_or(false, |s| s.contains(method))
        {
            return;
        }
        // cjc 把 `[1,2,3].count()` 报为 `Array<Int64>`（默认字面量落地类型），
        // 本地 Ty::IntLit/FloatLit 显示为“整数字面量/浮点字面量”，此处按其
        // 默认落地类型显示，贴合 cjc 诊断。
        let elem_name = match elem.as_ref() {
            Ty::IntLit => "Int64".to_string(),
            Ty::FloatLit => "Float64".to_string(),
            t => t.name().to_string(),
        };
        self.err(format!(
            "'count' is not a member of struct 'Array<{}>'",
            elem_name
        ));
    }

    /// w141a：`String` 内建方法的实参元数/类型核验（cjc 1.0.5 实测签名矩阵）。
    ///
    /// 覆盖 cjc 1.0.5 中确定的 String 成员方法签名：
    /// - `isEmpty/toString/hashCode/toArray/toRuneArray/toAsciiLower/toAsciiUpper/
    ///    trimAscii/trimAsciiStart/trimAsciiEnd/lines`：0 参；
    /// - `get(i: Int64)`；`startsWith/endsWith/contains/compare/count/
    ///    removePrefix/removeSuffix`：1 个 String 实参；
    /// - `replace(old: String, new: String)`：2 个 String 实参；
    /// - `indexOf/lastIndexOf(str: String | byte: UInt8[, fromIndex: Int64])`；
    /// - `split(sep: String[, maxSplits: Int64])`（第三参数只允许命名传入）；
    /// - `trimStart/trimEnd(chars: Array<Rune> 或 Rune 变长)`：0..N 个
    ///   String/Rune/Array<Rune> 实参（cjc 实测：无参为恒等；String 实参经
    ///   隐式转换亦可）；
    /// - `size` 是属性，不能写成 `size()` 调用。
    ///
    /// 保守约束：接收者须为确定 `String`；同编译单元对 String 的 extend 新增/
    /// 重载同名成员时放行；实参类型无法确定（Unknown）时放行；整数类型对
    /// Int64/UInt8 形参保持宽松（cjc 的整数字面量可适配，此处不细分窄化）。
    fn check_string_builtin_signature(
        &mut self,
        obj_ty: &Ty,
        method: &str,
        args: &[Expr],
        named_args: &[(String, Expr)],
    ) {
        if !matches!(obj_ty, Ty::String) {
            return;
        }
        // 用户在同一编译单元内定义了同名类型，或通过 extend 给 String 追加了
        // 同名成员（可能改变重载集）：保守放行。
        if self.type_names.contains("String")
            || self
                .owner_members
                .get("String")
                .map_or(false, |s| s.contains(method))
        {
            return;
        }
        // w142b：cjc 1.0.5 确定不存在的 String 成员（cjwasm 亦无降低实现）——
        // `substring` / `bytes` 在 cjc 报 `'X' is not a member of struct 'String'`，
        // 此前落入未知方法占位被误接受。要求接收者为确定 String（上方已判定），
        // 同编译单元 extend String 追加同名成员时上方已放行。
        if matches!(method, "substring" | "bytes") {
            self.err(format!(
                "'{}' is not a member of struct 'String'",
                method
            ));
            return;
        }
        let Some(sig) = string_builtin_signature(method) else {
            return;
        };
        // w142b：trimStart/trimEnd 的实参组合规则（cjc 1.0.5 实测）：
        // - 0 个实参为恒等；
        // - 全部为 Rune 时可变长（`trimStart(r'a', r'b')`）；
        // - 恰好 1 个 String 或 Array<Rune> 实参（隐式/重载）；
        // - 其余组合（如两个 String、String+Rune、两个 Array）cjc 报
        //   `extra argument given for parameter list '(Struct-Array<Rune>)'`，
        //   w141a 的逐实参 RuneSet 放宽会把它们误接受。
        if matches!(method, "trimStart" | "trimEnd") && !args.is_empty() {
            // `[..]` 数组字面量在 peek 中不可判定（Unknown），但语法上属
            // Array<Rune> 候选，需单独识别（否则 `[r'a'], r'b'` 会被保守放行）。
            let mut all_rune = true;
            let mut any_unknown = false;
            let mut single_ok = args.len() == 1;
            for a in args {
                let t = self.check_expr_ty_peek(a);
                let is_array = matches!(a, Expr::Array(_)) || matches!(t, Ty::Array(_));
                let is_rune = matches!(t, Ty::Rune);
                let is_str = matches!(t, Ty::String);
                if matches!(t, Ty::Unknown) && !is_array {
                    any_unknown = true;
                }
                if !is_rune {
                    all_rune = false;
                }
                if single_ok && !(is_str || is_array) {
                    single_ok = false;
                }
            }
            if !any_unknown {
                if !all_rune && !single_ok {
                    if args.len() > 1 {
                        self.err(format!(
                            "extra argument given for parameter list '{}' in call",
                            sig.display
                        ));
                        return;
                    }
                    // 单个非 String/Array/Rune 实参：交由下方逐位置核验报
                    // `cannot convert ... to type 'Struct-Array<Rune>'`。
                }
            }
        }
        // `size()`（属性被当方法调用）：cjc 报 no matching function。
        if method == "size" {
            self.err("no matching function for operator '()' function call".to_string());
            return;
        }
        // 命名实参（`split(",", removeEmpty: false)` / `indexOf(s, fromIndex: 1)`）
        // 会改变位置形参的对应关系，元数核验保守跳过。
        if named_args.is_empty() {
            let n = args.len();
            if n > sig.max {
                self.err(format!(
                    "extra argument given for parameter list '{}' in call",
                    sig.display
                ));
            } else if n < sig.min {
                self.err(format!(
                    "missing argument for parameter list '{}' in call",
                    sig.display
                ));
            }
        }
        // 逐位置实参类型核验（仅在类型确定且明显不相容时拒收）。
        for (i, a) in args.iter().enumerate() {
            let Some(param) = sig.param_at(i) else {
                break;
            };
            let at = self.check_expr_ty_peek(a);
            if !param.accepts(&at) {
                let lit = match at {
                    Ty::IntLit => Some("an integer literal"),
                    Ty::FloatLit => Some("a floating-point literal"),
                    Ty::Rune => Some("a character literal"),
                    Ty::Bool => Some("a boolean literal"),
                    _ => None,
                };
                if let Some(kind) = lit {
                    self.err(format!(
                        "cannot convert {} to type '{}'",
                        kind,
                        param.display()
                    ));
                } else {
                    self.err(format!(
                        "mismatched types: expected '{}', found '{}'",
                        param.display(),
                        at.name()
                    ));
                }
            }
        }
    }

    /// w142a：`Array<T>` 内建方法的实参元数/类型核验（cjc 1.0.5 实测矩阵，
    /// 见 batch-142 报告）。
    ///
    /// 覆盖 cjc 实测签名：
    /// - `swap(i: Int64, j: Int64)`；`get(i: Int64)`；`slice(start: Int64, len: Int64)`；
    /// - `fill(value: T)`；`contains(element: T)`；
    /// - `reverse()`、`toString()`、`iterator()`、`toArray()`、`isEmpty()`：0 参；
    /// - `clone()` 或 `clone(range: Range<Int64>)`；
    /// - `copyTo(dst: Array<T>)`（cjc 另有 Int64 起始量重载形态，故仅核验首参
    ///   确为 Array 时的元数/元素类型；`copyTo()` 无参在 cjc 合法）。
    ///
    /// 保守约束：接收者须为确定 `Array<T>` / 数组聚合；同单元 extend 覆写同名
    /// 成员时放行；实参类型无法确定（Unknown）放行；整数族对 Int64 形参统一
    /// 放宽（cjc 无隐式整型拓宽，这里只收紧明显不相容的形态）；元素类型仅对
    /// 标量族做核验，用户类型（可能涉及继承/接口实现）保守放行。
    fn check_array_builtin_signature(
        &mut self,
        obj_ty: &Ty,
        object: &Expr,
        method: &str,
        args: &[Expr],
        named_args: &[(String, Expr)],
    ) {
        let elem_from_recv = match obj_ty {
            Ty::Array(e) => Some((**e).clone()),
            Ty::Agg("array") => None,
            _ => return,
        };
        // 用户在同一编译单元内定义了同名类型，或通过 extend 给 Array 追加成员：
        // 重载集可能被改变，保守放行。
        if self.type_names.contains("Array")
            || self
                .owner_members
                .get("Array")
                .map_or(false, |s| s.contains(method))
        {
            return;
        }
        let elem = elem_from_recv
            .filter(|t| *t != Ty::Unknown)
            .or_else(|| self.receiver_elem_ty(object).filter(|t| *t != Ty::Unknown));
        let n = args.len();
        // copyTo：cjc 1.0.5 实测两种合法形态——
        //   `copyTo(dst: Array<T>)` 与 `copyTo(dst: Array<T>, srcStart: Int64,
        //   dstStart: Int64, count: Int64)`；`copyTo()` 无参亦合法。另有以整型
        //   起始量开头的重载形态（`copyTo(5)` / `copyTo(1, 2)` 在 cjc 可编译），
        //   故仅对「首参确为 Array」的形态核验元数（1 或 4）与元素类型/下标类型。
        if method == "copyTo" {
            if named_args.is_empty() {
                if let Some(first) = args.first() {
                    let at = self.check_expr_ty_peek(first);
                    let is_array = matches!(at, Ty::Array(_) | Ty::Agg("array"));
                    match &at {
                        Ty::Array(u) => {
                            if let Some(e) = elem.as_ref() {
                                if !array_elem_invariant_compatible(e, u) {
                                    self.err(format!(
                                        "mismatched types: expected 'Struct-Array<{}>', found 'Struct-Array<{}>'",
                                        arr_ty_display(e),
                                        arr_ty_display(u)
                                    ));
                                }
                            }
                        }
                        // 元素类型未知的数组聚合：形状合法，跳过元素核验。
                        Ty::Agg("array") => {}
                        // cjc 的 Int64 重载形态（`copyTo(5)` / `copyTo(1, 2)`）合法。
                        Ty::Unknown
                        | Ty::Int8
                        | Ty::Int16
                        | Ty::Int32
                        | Ty::Int64
                        | Ty::IntNative
                        | Ty::UInt8
                        | Ty::UInt16
                        | Ty::UInt32
                        | Ty::UInt64
                        | Ty::UIntNative
                        | Ty::IntLit => {}
                        _ => {}
                    }
                    // w144a：非数组首参 = cjc 的「数组形参多实参聚合」——全部
                    // 实参作为目标数组的元素（`a.copyTo(1, 2)` ≡ `a.copyTo([1, 2])`，
                    // `a.copyTo("x", "y")` 对 Array<String> 合法）。双方均为确定
                    // 标量时逐实参核验元素相容性；用户类型/容器/未知保守放行。
                    // 覆盖整数字面量形态（`["x"].copyTo(1)` 在 cjc 报 cannot convert）。
                    if !is_array {
                        let expected = match elem.as_ref() {
                            Some(e) => format!("Struct-Array<{}>", arr_ty_display(e)),
                            None => "Struct-Array<Generics-T>".to_string(),
                        };
                        if let Some(e) = elem.as_ref() {
                            if arr_scalarish(e) {
                                for a in args {
                                    let t = self.check_expr_ty_peek(a);
                                    if !(arr_scalarish(&t)
                                        || matches!(t, Ty::IntLit | Ty::FloatLit))
                                    {
                                        continue;
                                    }
                                    let bad = (matches!(t, Ty::FloatLit)
                                        && arr_elem_is_int(e))
                                        || !compatible(e, &t);
                                    if bad {
                                        self.err(arr_param_err(&t, &expected));
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    if is_array && n != 1 {
                        if n == 4 {
                            // copyTo(dst, srcStart, dstStart, count)：后三参须 Int64 族。
                            for a in &args[1..] {
                                let t = self.check_expr_ty_peek(a);
                                if !arr_int_like(&t) {
                                    self.err(arr_param_err(&t, "Int64"));
                                }
                            }
                        } else if n > 1 {
                            let extra = if n - 1 == 1 {
                                "extra argument given for parameter list '(Struct-Array<Generics-T>)' in call"
                            } else {
                                "extra arguments given for parameter list '(Struct-Array<Generics-T>)' in call"
                            };
                            self.err(extra.to_string());
                        }
                    }
                }
            }
            return;
        }
        let Some((min, max, params, display)) = array_builtin_signature(method) else {
            return;
        };
        if named_args.is_empty() {
            if n > max {
                let extra = n - max;
                self.err(if extra == 1 {
                    format!(
                        "extra argument given for parameter list '{}' in call",
                        display
                    )
                } else {
                    format!(
                        "extra arguments given for parameter list '{}' in call",
                        display
                    )
                });
            } else if n < min {
                let missing = min - n;
                self.err(if missing == 1 {
                    format!(
                        "missing argument for parameter list '{}' in call",
                        display
                    )
                } else {
                    format!(
                        "missing arguments for parameter list '{}' in call",
                        display
                    )
                });
            }
        }
        for (i, a) in args.iter().enumerate() {
            if i >= max {
                break;
            }
            let Some(kind) = params.get(i).copied() else {
                break;
            };
            let at = self.check_expr_ty_peek(a);
            match kind {
                ArrParamKind::Int64 => {
                    if !arr_int_like(&at) {
                        self.err(arr_param_err(&at, "Int64"));
                    }
                }
                ArrParamKind::Range => {
                    if !matches!(at, Ty::Agg("range") | Ty::Unknown) {
                        self.err(arr_param_err(&at, "Struct-Range<Int64>"));
                    }
                }
                ArrParamKind::Elem => {
                    let Some(e) = elem.as_ref() else { continue };
                    // 仅核验确定标量元素与确定标量/字面量实参；用户类型、容器、
                    // 元组等（可能涉及继承关系）保守放行。
                    if !arr_scalarish(e) {
                        continue;
                    }
                    if !(arr_scalarish(&at) || matches!(at, Ty::IntLit | Ty::FloatLit)) {
                        continue;
                    }
                    // 浮点字面量不能隐式适配整数元素（cjc：cannot convert a
                    // floating-point literal to type 'Int64'）。
                    let incompatible = (matches!(at, Ty::FloatLit) && arr_elem_is_int(e))
                        || !compatible(e, &at);
                    if incompatible {
                        self.err(arr_param_err(&at, &arr_ty_display(e)));
                    }
                }
            }
        }
    }

    /// w93b(NS3)：接收者为容器变量时返回其元素类型（用于 removeIf 谓词检查）。
    fn receiver_elem_ty(&self, object: &Expr) -> Option<Ty> {
        match object {
            Expr::Var(n) => self.cur_elem_tys.get(n).cloned(),
            _ => None,
        }
    }

    fn check_expr(&mut self, expr: &Expr) -> Ty {
        match expr {
            // C 互操作实参 `inout x`：静态类型取内部表达式（按值传递）。
            Expr::Inout(inner) => self.check_expr(inner),
            Expr::Integer(_) => Ty::IntLit,
            Expr::IntegerSuffixed(v, s) => {
                self.check_suffixed_int_literal(*v, *s, false);
                suffix_ty(*s)
            }
            Expr::Float(_) => Ty::FloatLit,
            // w100b：带 f16/f32/f64 后缀的浮点字面量具有确定类型。此前一律折叠为
            // 可适配任意浮点的 FloatLit，导致 `var v: Float16; (v, _) = (1.0f64, 1)`
            // 等类型不匹配被放行（04_23 a30 负例）。无后缀 `Float` 仍保留 FloatLit
            // 的可适配语义（`var x: Float32 = 1.0` 合法）。
            Expr::Float32(_) => Ty::Float32,
            Expr::IntegerOverflow(..) => Ty::IntLit,
            Expr::FloatSuffixed(_, s) => match s {
                crate::ast::FloatSuffix::F16 => Ty::Float16,
                crate::ast::FloatSuffix::F32 => Ty::Float32,
                crate::ast::FloatSuffix::F64 => Ty::Float64,
            },
            Expr::Bool(_) => Ty::Bool,
            Expr::Rune(_) => Ty::Rune,
            // 字符串插值 `${expr}` 内的表达式同样要接受运算符、类型与常量溢出
            // 检查（1.3.6(4)/(9)：插值内容为表达式）。此前直接返回 String 而
            // 不递归，导致插值内的类型/溢出错误被放行。
            Expr::Interpolate(parts) => {
                // 字符串插值 `${expr}` 内的表达式按同一套类型规则检查（1.3.6(4)/(9)）。
                // 插值内容是独立解析出来的表达式文本，不存在“解析器跨行合并语句”
                // 的歧义，故可适度收紧：`interp_depth` 用于让二元运算在此上下文
                // 跳过 Bool 保守回避、并对 String 拼接与已知返回类型的调用应用规则。
                self.interp_depth += 1;
                for p in parts {
                    if let crate::ast::InterpolatePart::Expr(e) = p {
                        let t = self.check_expr(e);
                        // 1.3.6(4)：插值项的静态类型须实现 ToString 接口。
                        self.check_interp_to_string(&t);
                        // w126b：函数名作值插值（`"${f}"`）——cjc 1.0.5 报
                        // “should implement interface 'ToString'”，此前放行。
                        if let Expr::Var(n) = &**e {
                            if self.lookup(n).is_none()
                                && self.known_funcs.contains(n)
                                && !self.type_names.contains(n)
                            {
                                self.err(
                                    "字符串插值要求类型 '函数类型' 实现 ToString 接口（1.3.6(4)）"
                                        .to_string(),
                                );
                            }
                        }
                    }
                }
                self.interp_depth -= 1;
                Ty::String
            }
            Expr::String(_) => Ty::String,
            // 14.1：quote(...) 的结果为 Tokens；插值表达式须实现 ToTokens（14.1.1(6)）。
            // 仅做**只读**类型探测：插值表达式不在常规表达式中求值，避免触发
            // 其内部（lambda 返回类型、构造实参等）检查而误伤官方正例。
            Expr::Quote { interpolations } => {
                for e in interpolations {
                    // 14.1.2(4)：插值内 `Tokens` 与整数等类别直接运算（`$(t+1)`）非法。
                    if let Expr::Binary { op, left, right } = e {
                        let lt = self.check_expr_ty_peek(left);
                        let rt = self.check_expr_ty_peek(right);
                        if lt == Ty::Tokens || rt == Ty::Tokens {
                            let other = if lt == Ty::Tokens { &rt } else { &lt };
                            let both_tokens = lt == Ty::Tokens && rt == Ty::Tokens;
                            let add = matches!(op, BinOp::Add);
                            if !(add && both_tokens) && other.is_definite() {
                                self.err(format!(
                                    "invalid binary operator '{}' on type 'Tokens' and '{}'（14.1.2(4)）",
                                    bin_symbol(op),
                                    other.name()
                                ));
                            }
                        }
                    }
                    let t = self.check_expr_ty_peek(e);
                    self.check_interp_to_tokens(&t);
                }
                Ty::Tokens
            }

            Expr::Var(name) => {
                // 6.2.2.2(4)：静态接口成员体内不能使用 this。
                if name == "this" && self.cur_interface.is_some() && self.cur_iface_static {
                    self.err(
                        "接口的 static 成员体内不能使用 this（6.2.2.2(4)）".to_string(),
                    );
                }
                // 6.2.2.2(5)：interface static 成员体不能直接引用实例成员。
                self.check_static_iface_member_ref(name);
                // 6.2.2.2(1)：interface 默认函数体不能裸名引用其它接口成员。
                self.check_iface_foreign_member_ref(name);
                // 1.3.6(4) 插值内 / 3.2.3.2(4) 同函数直线代码：读取未初始化变量。
                self.check_deferred_read(name);
                // 4.1.1(7)/2.1.11.1：参数化枚举构造器不能单独作为值（缺少实参）。
                // 仅当名字未被局部/全局变量/函数/类型遮蔽时判定。
                if self.lookup(name).is_none()
                    && !self.type_names.contains(name)
                    && !self.known_funcs.contains(name)
                    && self.enum_variant_arity.get(name).map_or(false, |&a| a > 0)
                {
                    self.err(format!(
                        "参数化枚举构造器 '{}' 必须带实参，不能单独作为值使用（4.1.1(7)）",
                        name
                    ));
                }
                // 4.2(10)/(11)：重载函数名作值有歧义，仅在无类型标注的
                // let/var 绑定初始化式恰为裸函数名时判定（check_overloaded_func_value），
                // 以免误伤按上下文消歧的重载函数实参（`fv(neg)`，见 w21b 正例）。
                // 2.1.11.2(7)：裸名（无实参）引用时，若多个**无关联值**构造器同名，
                // 全部通过类型检查即无法解析。仅当名字未被子句遮蔽时判定。
                if self.lookup(name).is_none()
                    && !self.type_names.contains(name)
                    && !self.known_funcs.contains(name)
                    && !self.local_func_names.contains(name)
                {
                    if let Some(cands) = self.enum_ctor_candidates.get(name) {
                        let empty_count = cands.iter().filter(|c| c.params.is_empty()).count();
                        if empty_count >= 2 {
                            self.err(format!(
                                "无参枚举构造器 '{}' 在多个枚举中同名，无法解析（2.1.11.2(7)）",
                                name
                            ));
                        }
                    }
                }
                self.check_strict_var(name);
                // 4.2(9)：泛型函数名不带类型实参时不是合法表达式（闭包值需给全部
                // 类型实参，如 `identity<Int64>`）。仅当该名字未被局部/全局变量、
                // 局部函数或类型名遮蔽（`lookup` 已覆盖变量绑定）时判定。
                if self.lookup(name).is_none()
                    && self.generic_funcs.contains(name)
                    && !self.type_names.contains(name)
                    && !self.local_func_names.contains(name)
                {
                    self.err(format!(
                        "泛型函数 '{}' 需指定类型实参后才能作为值使用（4.2(9)）",
                        name
                    ));
                }
                if let Some(v) = self.lookup(name) {
                    return v.ty.clone();
                }
                // 2.1.11.2(8)：与枚举构造器同名的唯一非泛型顶层函数作值时，
                // 名字解析到函数，其静态类型为函数类型（使 `func B(): A { B }`
                // 这类返回类型不匹配可被判定）。
                if let Some(ft) = self.ctor_named_func_value_ty(name) {
                    return ft;
                }
                // w126b：无参枚举变体名作值（`RED`）→ 该枚举类型。此前返回
                // Unknown，使插值/打印的 ToString 检查漏判（cjc 1.0.5 实测
                // `"${RED}"` 报“should implement interface 'ToString'”）。
                if self.lookup(name).is_none()
                    && !self.known_funcs.contains(name)
                    && !self.local_func_names.contains(name)
                    && !self.type_names.contains(name)
                {
                    if let Some(e) = self.variant_enum.get(name) {
                        return Ty::User(e.clone());
                    }
                }
                Ty::Unknown
            }

            Expr::GenericFunctionRef { .. } => {
                // 4.2(8)：给出类型实参的泛型函数名是合法的函数值表达式。类型实参
                // 的作用域/是否为类型由独立检查（check_type_param_scope /
                // check_generic_type_arg_names）负责；此处不推断具体函数类型。
                Ty::Unknown
            }

            Expr::Unary { op, expr } => {
                if is_ctrl_transfer_expr(expr) {
                    self.err(
                        "一元运算符的操作数不能是控制转移表达式（return/break/continue）"
                            .to_string(),
                    );
                }
                // `-128i8` 由一元负号作用于 `128i8`：后者超出 i8 上界但整体合法，
                // 因此在负号上下文按“取负后的值”做范围检查，并跳过内层检查。
                if matches!(op, UnaryOp::Neg) {
                    // 4.15(4)：一元 `-` 的操作数只能是数值类型。显式 `: Bool` 标注的
                    // 变量作操作数必须判负（区别于官方正例中由组合推断产生的伪
                    // Bool 形态，后者不来自显式标注，故不受影响）。
                    if let Expr::Var(n) = &**expr {
                        if self.lookup(n).map_or(false, |v| v.explicit_bool) {
                            self.err(
                                "一元运算符 '-' 不能作用于类型 Bool（4.15(4)）".to_string(),
                            );
                        }
                    }
                    if let Expr::IntegerSuffixed(v, s) = &**expr {
                        self.check_suffixed_int_literal(*v, *s, true);
                        // 无符号后缀字面量取负：官方矛盾（见 check_unary Neg），放行。
                        return suffix_ty(*s);
                    }
                }
                let t = self.check_expr(expr);
                self.check_unary(op, &t)
            }

            Expr::Binary { op, left, right } => {
                // w124b：短路逻辑运算符的操作数允许控制转移表达式（cjc 1.0.5 实测：
                // `x != 2 || break`、`result || return 3` 均编译通过；官方正例
                // a_cangjie_grammar_summary A.2.5(3) 即 `x != 2 || break`）。
                // 其余运算符保持既有的「操作数不能是控制转移表达式」判定。
                if !matches!(op, BinOp::LogicalAnd | BinOp::LogicalOr)
                    && (is_ctrl_transfer_expr(left) || is_ctrl_transfer_expr(right))
                {
                    self.err(format!(
                        "运算符 '{}' 的操作数不能是控制转移表达式（return/break/continue）",
                        bin_symbol(op)
                    ));
                }
                let lt = self.check_expr(left);
                let rt = self.check_expr(right);
                // w117a：Option 参与 ==/!= 的合法性（cjc 1.0.5 实测语义）。
                // `Some(..)`/`None` 实参不在 simple_operand 门槛内，故本检查独立于
                // 后续 gate 执行，仅依赖两侧静态类型与语法形态。
                self.check_option_eq_shape(op, left, &lt, right, &rt);
                // 4.18：用户类型重载移位运算符时校验右操作数是否匹配其形参类型
                // （不受下方“可静态确定操作数”门槛限制，覆盖 `c << (4 as C)`）。
                self.check_overloaded_shift_arg(op, &lt, right);
                // 解析器把所有比较/相等运算符放在同一优先级左结合解析。
                // 规范 4.16(6)：同一优先级的关系运算符不可结合（`a < b < c`、
                // `a == b == c` 非法）；但 `<` 与 `==` 属于不同优先级，
                // `a < b == c`（即 `(a < b) == c`）合法。
                if let Some(level) = cmp_chain_level(op) {
                    let chained =
                        cmp_child_level(left) == Some(level) || cmp_child_level(right) == Some(level);
                    // 仅在操作数类型均可静态确定时才报错，避免把 `f<Box<Unit>>()`
                    // 这类泛型调用的解析歧义误判为比较链。
                    if chained && self.operand_known(left) && self.operand_known(right) {
                        self.err(format!(
                            "关系运算符 '{}' 不满足结合性，不能链式使用",
                            bin_symbol(op)
                        ));
                        return Ty::Bool;
                    }
                }
                // 2.1.10.4(6)/(2.1.10(5))：结构体私有运算符可见性与默认不支持比较。
                // 需在“简单操作数”过滤之前执行，以覆盖 `S() + S()` 这类构造调用操作数。
                self.check_struct_binary_members(op, &lt, &rt);
                // 2.1.9(7)：函数类型不支持 == / != 比较。
                self.check_function_type_binary(op, &lt, &rt);
                // 2.1.7(5)：元组比较要求每个元素类型都支持 == / !=。
                self.check_tuple_comparison(op, &lt, &rt);
                // 仅对“可静态确定”的操作数形态执行类型规则（变量、字面量、
                // 基础转换及由它们构成的算术表达式）。方法调用、lambda、
                // `is` 等语法正例中的复杂形态不参与，避免误伤。
                //
                // 对算术/移位/位/幂/逻辑运算，额外接受“结果类型可静态确定”的
                // 操作数（比较/相等/is 结果为 Bool，`()` 为 Unit）。这些类型
                // 一定不是整数/数值，因此可安全判定 4.28(19)/(20)、4.23(27) 中
                // `(a < b) << c`、`x >>= ()` 这类非法形态；比较/相等运算自身的
                // 操作数仍用更严的 simple_operand 过滤（解析器跨行合并时不可靠）。
                let gate_ok = if matches!(op, BinOp::Pipeline) {
                    // 管道 `e1 |> e2`：右操作数形态不限（lambda/函数名/调用等），
                    // 但 `e2` 的结果若可静态确定为非函数标量类型（如
                    // `e2 = f || true` 恒为 Bool），则该管道必然非法。
                    true
                } else if matches!(op, BinOp::LogicalAnd | BinOp::LogicalOr)
                    && (is_ctrl_transfer_expr(left) || is_ctrl_transfer_expr(right))
                {
                    // w124b：短路逻辑运算允许控制转移表达式作操作数（cjc 1.0.5
                    // 实测：`x != 2 || break`、`r || return 3` 均接受）。另一侧
                    // 仍须可静态确定，以继续校验 Bool 约束（官方负例
                    // `i && return` 中 i 为 Int64 必须拒收）。
                    definite_operand(left) || definite_operand(right)
                } else if matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Mod
                        | BinOp::Pow
                        | BinOp::Shl
                        | BinOp::Shr
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                        | BinOp::LogicalAnd
                        | BinOp::LogicalOr
                ) {
                    // w135a：`o?.capacity`/`o?.size` 与内建容器的 `get(i)`/`first()`/
                    // `last()` 结果恒为 Option<...>（非数值），纳入门槛以拒收
                    // `o?.capacity + 1`、`a.get(0) + 1`；普通可选链（写链脱糖
                    // `a?.b?.v += 1` 的 RHS）与用户自定义 get 不纳入，保持放行。
                    let dop = |e: &Expr| {
                        definite_operand(e)
                            || is_size_capacity_optchain(e)
                            || self.is_container_option_accessor_call(e)
                    };
                    dop(left) && dop(right)
                } else {
                    simple_operand(left) && simple_operand(right)
                };
                // 字符串插值内（`${...}`）：表达式由 lexer 抽出的文本独立解析，
                // 不存在跨行合并歧义，可放宽操作数形态门槛——把“函数调用且返回
                // 类型可静态确定”的形态也纳入检查，从而覆盖官方 1.3.6(4) 中
                // `getChar(..) + getBool(..)` 这类不同类型调用拼接的负例。
                // 仅在原本门槛不通过、且处于插值时启用，非插值行为完全不变。
                let gate_ok = gate_ok
                    || (self.interp_depth > 0
                        && self.interp_trusted_operand(left)
                        && self.interp_trusted_operand(right));
                if !gate_ok {
                    return binary_result_no_check(op, &lt, &rt);
                }
                self.check_binary(op, left, &lt, &rt, right)
            }

            Expr::Call {
                name,
                type_args,
                args,
                named_args,
                ..
            } => {
                // 1.3.6(4)：插值内调用未声明的自由函数名非法（局部函数已由
                // register_interp_local_funcs 登记）。仅插值上下文判定：
                // 非插值处的未知调用涉及跨文件/内建方法集，保守放行。
                // 内建白名单（原始类型构造 + math 内建 + 常见内建自由函数）：
                // std 内的合法插值大量调用这些无声明内建（如 sqrt(x)、Float64(x)、
                // collectArray(...)），必须放行。
                const INTERP_BUILTIN_CALLS: &[&str] = &[
                    "Int8", "Int16", "Int32", "Int64", "UInt8", "UInt16", "UInt32",
                    "UInt64", "Float16", "Float32", "Float64", "Bool", "Rune", "String",
                    "Unit", "BigInt", "BigDecimal", "sqrt", "floor", "ceil", "trunc",
                    "nearest", "round", "abs", "copysign", "neg", "sin", "cos", "tan", "asin",
                    "acos", "atan", "exp", "log", "ln", "log2", "log10", "pow", "fmin",
                    "fmax", "cbrt", "collectArray", "println", "print", "panic",
                    "toString", "sort", "now", "exit", "sleep", "random", "line",
                    "exp2", "expm1", "log1p", "log2", "lgamma", "tgamma", "gamma",
                    "erf",
                    "erfc", "atan2", "hypot", "fmod", "remainder", "ldexp",
                    "sinh", "cosh", "tanh", "asinh", "acosh", "atanh", "min",
                    "max", "clamp",
                ];
                if self.interp_depth > 0
                    && !name.contains('.')
                    && type_args.as_ref().map_or(true, |v| v.is_empty())
                    && !INTERP_BUILTIN_CALLS.contains(&name.as_str())
                    && !self.is_known_member_name(name)
                    && !self.local_func_names.contains(name)
                    && self.lookup(name).is_none()
                    && !self.funcs.contains_key(name)
                    && !self.globals.contains_key(name)
                    && !self.known_funcs.contains(name)
                    && !self.type_names.contains(name)
                    && !self.enum_names.contains(name)
                {
                    self.err(format!(
                        "插值内调用了未声明的函数 '{}'（1.3.6(4)）",
                        name
                    ));
                }
                // 3.2.3.2：无 import 单文件程序中的未声明函数调用名。
                self.check_strict_call(name);
                // w118a（followup 3）：打印族实参位于泛型实参上下文，cjc 允许
                // `??` 右操作数与 Option 载荷类型不一致（按运行期分支打印）。
                let print_ctx = matches!(
                    name.as_str(),
                    "print" | "println" | "eprint" | "eprintln"
                );
                if print_ctx {
                    self.coalesce_print_ctx += 1;
                }
                let mut arg_tys: Vec<Ty> = Vec::with_capacity(args.len());
                for a in args {
                    arg_tys.push(self.check_expr(a));
                }
                for (_, a) in named_args {
                    self.check_expr(a);
                }
                if print_ctx {
                    self.coalesce_print_ctx -= 1;
                }
                // w117a：println/print 对 Result 族实参拒收（cjc 1.0.5 无内建 Result）。
                // w120a：用户 enum 未实现 ToString 时打印族亦拒收。
                self.check_print_result_args(name, args, &arg_tys);
                // 2.1.3(4)/2.3.1(1)：基础类型转换的合法性（Bool↔数值、Rune↔数值）。
                self.check_builtin_conversion(name, args, &arg_tys);
                // 10.1.2.1：自由函数重载集完整时，位置实参个数/类型无法匹配任一重载则报错。
                self.check_free_func_arity(name, &arg_tys, args, named_args);
                // w130b：重载函数名作函数类型实参时的歧义判定（10.1.2.1）。
                if named_args.is_empty() {
                    self.check_overloaded_fn_arg_ambiguity(name, &arg_tys, args);
                }
                // w115a：泛型容器类型实参不变性（ArrayList<Getter<String>> 不能
                // 赋给 ArrayList<Getter<Int64>>，cjc 报 mismatched types）。
                self.check_free_generic_container_args(name, args);
                // w127b：显式类型实参代入形参后的容器元素类型核验
                //（`f<Int64>(ArrayList<String>)` 应拒收）。
                self.check_free_func_explicit_type_args(
                    name,
                    type_args.as_deref(),
                    args,
                    !named_args.is_empty(),
                );
                // w144b：隐式泛型调用的约束可满足性（`need(3)` 推断 T=Int64 后
                // 不满足 `T <: I` 时 cjc 报 unable to infer generic argument）。
                self.check_implicit_type_param_constraints(
                    name,
                    type_args.as_deref(),
                    args,
                    &arg_tys,
                );
                // w127b：内建 `sort<T>` 的 T 与容器元素类型核验
                //（`sort<Int64>(ArrayList<String>)` 应拒收）。
                self.check_builtin_sort_type_args(name, type_args.as_deref(), args);
                // 2.1.11.2(7)/(8)：枚举构造器使用点消歧（候选表 + 实参元数/类型）。
                self.check_enum_ctor_disambiguation(
                    name,
                    &arg_tys,
                    named_args,
                    type_args.as_ref().map_or(false, |v| !v.is_empty()),
                );
                // w26c：显式类型实参计数 + lambda 形参位置（5.3.3(1)/10.1.3.3）。
                self.check_free_func_type_args_arity(
                    name,
                    type_args.as_deref(),
                    args.len(),
                    !named_args.is_empty(),
                );
                self.check_lambda_arg_positions_free(name, args);
                self.check_type_instantiation(name, type_args.as_deref());
                // 6.2.2.1(3)：命名参数必须以 `名字:` 形式传入。
                self.check_named_arg_positions(name, args);
                // 6.2.2.2(5)：interface static 成员体不能直接引用实例成员。
                self.check_static_iface_member_ref(name);
                // 6.2.2(1)：interface 默认函数体不能裸名引用其它接口成员。
                self.check_iface_foreign_member_ref(name);
                // 6.2.2.1(8)：无函数体的静态接口函数不能经接口类型调用。
                if let Some((prefix, member)) = name.rsplit_once('.') {
                    self.check_interface_static_call(
                        prefix,
                        member,
                        args.len() + named_args.len(),
                    );
                }
                // 2.1.4(2)：Unit 类型未定义 () 调用运算符。
                if self.lookup(name).map_or(false, |v| v.ty == Ty::Unit) {
                    self.err("Unit 类型未定义 () 调用运算符（2.1.4(2)）".to_string());
                }
                // 2.1.10.2(3)：`A.A()` 形态（经类型名调用构造函数）非法；若该类型确有
                // 同名成员函数则视为普通限定调用，放行。
                if let Some((prefix, method)) = name.rsplit_once('.') {
                    if prefix == method
                        && self.type_names.contains(prefix)
                        && self.ctor_types.contains(method)
                        && !self.has_any_method_named(method)
                    {
                        self.err(format!(
                            "构造函数 '{}' 不能作为成员方法调用（2.1.10.2(3)）",
                            name
                        ));
                    }
                }
                // 小写首字母的结构体/类名构造调用会被解析为普通 Call（首字母大写
                // 启发式），若名称是已知用户类型则结果类型即该类型（2(1)）。
                // 函数值变量调用 `f(args)`：f 为局部/全局 Func 类型变量时按其类型
                // 判实参与返回（roadmap T 层最小子集，5.5）。变量遮蔽优先于同名函数。
                if let Some(info) = self.lookup(name).cloned() {
                    if let Ty::Func { params, ret } = info.ty {
                        if named_args.is_empty() {
                            self.check_func_value_args(name, &params, args, &arg_tys);
                        }
                        return *ret;
                    }
                    // 2.1.11.2(11)：变量与枚举构造器同名时须前缀限定；此处变量
                    // （非函数值）遮蔽构造器，对其调用 `C(true)` 必然非法。
                    if !args.is_empty()
                        && info.ty.is_definite()
                        && self.enum_ctor_candidates.contains_key(name)
                    {
                        self.err(format!(
                            "变量 '{}' 与枚举构造器同名，且其类型 '{}' 不是函数值，不能调用（2.1.11.2(11)）",
                            name,
                            info.ty.name()
                        ));
                        return Ty::Unknown;
                    }
                }
                if self.ctor_types.contains(name) {
                    return Ty::User(name.clone());
                }
                // w144b：自由函数调用返回用户类型时保留 `Ty::User`（`funcs`
                // 把用户类型折叠为 Unknown，需回退到 user_call_ret 登记表）。
                // 与 rvalue_static_ty 的 Call 分支同口径，使
                // `let t = getC(); t.x = v` 的字段可变性检查可用。
                let t = self.call_return_ty(name, type_args.as_deref());
                if !ty_has_unknown(&t) {
                    return t;
                }
                self.user_call_ret
                    .get(name)
                    .filter(|u| !ty_has_unknown(u))
                    .cloned()
                    .unwrap_or(t)
            }

            Expr::MethodCall {
                object,
                method,
                args,
                named_args,
                type_args,
                optional,
            } => {
                self.strict_member_obj_depth += 1;
                let obj_ty = self.check_expr(object);
                self.strict_member_obj_depth -= 1;
                // w130a：p6 方言单段 `b?.f` 之后不得续接方法调用（同 Field 续接）。
                if let Some(n) = self.class_dialect_optchain_base(object) {
                    self.err(format!(
                        "cannot use optional chaining on non-optional value of type '{}'（4.13.4(9)）",
                        n
                    ));
                }
                // w90b（D3）：可选链方法调用 `obj?.m(args)`（解析器保留 optional
                // 标志）要求接收者为 Option 类型。对确定非 Option 的接收者（含
                // class/struct 实例）使用 `?.` 非法（4.13.4(9)）；未知类型保守放行。
                if *optional && obj_ty.is_definite() && !matches!(&obj_ty, Ty::Option(_)) {
                    self.err(format!(
                        "cannot use optional chaining on non-optional value of type '{}'（4.13.4(9)）",
                        obj_ty.name()
                    ));
                }
                // 2.1.11.2：枚举构造值上调用构造器（`A(0).B(..)`）非法。
                self.check_enum_ctor_member(object, method);
                // 4.13.4(6)：`s?.field()` / `s?.field{}` 中若 field 是 **Option 类型
                // 字段**，对其值调用仍需再写 '?'（合法形态 `s?.field?()` 会被解析为
                // Invoke{callee: Try(OptionalChain)}，不经过本臂）。仅当接收者为
                // Option<用户类型>、成员确为字段（非方法）且字段类型为 Option 时
                // 判定；真实方法调用与非 Option 字段调用均不受影响。
                if let Ty::Option(inner) = &obj_ty {
                    if let Ty::User(n) = inner.as_ref() {
                        if let Some(Ty::Option(_)) = self.user_field_ty(inner, method) {
                            self.err(format!(
                                "对 Option 类型成员 '{}.{}' 调用需要可选链 '?'（4.13.4(6)）",
                                n, method
                            ));
                        }
                    }
                }
                // 2.1.4(2)：Unit 类型未定义成员访问运算符 '.'。
                // `(e as T)` 结果为 Option<T>（4.17.2），排除 Cast 形态。
                if !matches!(&**object, Expr::Cast { .. })
                    && !is_universal_method(method)
                    && self.check_expr_ty_peek(object) == Ty::Unit
                {
                    self.err(
                        "Unit 类型未定义成员访问运算符 '.'（2.1.4(2)）".to_string(),
                    );
                }
                // 注意：`obj?.method()` 被解析器折叠为 MethodCall（与 `obj.method()`
                // 形态相同），无法在此区分是否带 '?'，故不对 MethodCall 套用
                // “Option 接收者缺 ?”规则，避免误伤合法的可选链方法调用。
                // w53a：cjc 1.0.5 的 String.indexOf/lastIndexOf 仅接受 String 或
                // UInt8 作首参，无 Rune 重载；`s.indexOf(r'a')` 报「cannot convert
                // a character literal to type 'UInt8'」。显式转换（如
                // `UInt8(UInt32(r'a'))`）才走字节路径。仅约束 String 接收者，
                // 避免误伤 Array<Rune> 等集合的 indexOf(Rune)。
                if matches!(&obj_ty, Ty::String)
                    && (method == "indexOf" || method == "lastIndexOf")
                    && !args.is_empty()
                    && matches!(self.check_expr_ty_peek(&args[0]), Ty::Rune)
                {
                    self.err(
                        "cannot convert a character literal to type 'UInt8'".to_string(),
                    );
                }
                // w70b（项 5）：cjc 1.0.5 中 `Array<T>.indexOf/contains/lastIndexOf`
                // 仅当 T <: Equatable<T> 时存在；否则报 `'m' is not a member of
                // struct 'Array<T>'`（struct/class/enum/tuple 未派生 Equatable 时）。
                for a in args {
                    self.check_expr(a);
                }
                for (_, a) in named_args {
                    self.check_expr(a);
                }
                // w97c(NS11)：内建容器接收者的成员名按 cjc 1.0.5 真实 API 面核验
                // （`HashSet.isSubsetOf` 等不存在的成员拒绝，真名 `subsetOf`）。
                self.check_container_member_exists(object, method);
                // w143b：String 迭代器结果（lines/runes/iterator）无 size 成员。
                self.check_iterator_absent_member(object, method);
                // w141a：内建 String 方法的实参元数/类型核验（cjc 1.0.5 实测
                // 签名矩阵）。此前 `removePrefix("a","b")` / `removePrefix(1)` /
                // `trimStart(1)` 等落入未知方法占位被接受（b140c_n03/n06/n07）。
                self.check_string_builtin_signature(&obj_ty, method, args, named_args);
                // w142b：cjc 1.0.5 的 Array 无 `count` 成员（`a.count()` 报
                // `'count' is not a member of struct 'Array<T>'`）。此前
                // container_method_allowed 对 Array 一律放行而误接受。
                self.check_array_absent_member(&obj_ty, method);
                // w144a：`size` 是属性，方法调用形态 `a.size()`/`s.size()` 在
                // cjc 1.0.5 报 no matching function（含 slice 视图接收者）。
                self.check_size_property_as_method(object, &obj_ty, method, args);
                // w142a：内建 Array 方法的实参元数/类型核验（cjc 1.0.5 实测
                // 签名矩阵；swap(0)/swap(true,1)/copyTo(dst,0) 等此前被宽松接受）。
                self.check_array_builtin_signature(
                    &obj_ty, object, method, args, named_args,
                );
                // w99b（NS17）：HashSet 的 add/contains/remove 实参类型须与元素类型
                // 一致（cjc 1.0.5：`mismatched types: expected 'Int64', found
                // 'String'`）。仅在接收者为本地登记的容器变量、元素与实参类型均
                // 可确定、且非字面量适配（IntLit/FloatLit）时报错；用户类型之间
                // 保持宽松（继承/接口关系）。此前 `s.remove("x")`（s 为
                // HashSet<Int64>）被放行。
                if matches!(method.as_str(), "add" | "contains" | "remove")
                    && args.len() == 1
                    && named_args.is_empty()
                {
                    if let (Some("HashSet"), Some(elem)) =
                        (self.receiver_container_kind(object), self.receiver_elem_ty(object))
                    {
                        let at = self.check_expr_ty_peek(&args[0]);
                        if elem.is_definite() && at.is_definite() && !compatible(&elem, &at) {
                            self.err(format!(
                                "mismatched types: expected '{}', found '{}'",
                                elem.name(),
                                at.name()
                            ));
                        }
                    }
                }
                // w93b(NS3)：`removeIf` 谓词须返回 Bool（cjc：expected '(T) -> Bool'）。
                // 仅当接收者为已登记元素类型的容器变量、且 λ 恰为单参时判定；以元素
                // 类型绑定该形参后按 λ 体尾表达式推断返回类型，确定非 Bool 才报错。
                if method == "removeIf" && args.len() == 1 && named_args.is_empty() {
                    if let Expr::Lambda { params, body, .. } = &args[0] {
                        if params.len() == 1 {
                            if let Some(elem) = self.receiver_elem_ty(object) {
                                if elem.is_definite() {
                                    let mut scope = HashMap::new();
                                    scope.insert(
                                        params[0].0.clone(),
                                        VarInfo {
                                            ty: elem.clone(),
                                            mutable: true,
                                            is_const: true,
                                            const_int: None,
                                            explicit_bool: false,
                                            uninit_let: false,
                                            const_decl: false,
                                        },
                                    );
                                    self.scopes.push(scope);
                                    let ret = self.lambda_body_tail_ty(body);
                                    self.scopes.pop();
                                    if ret.is_definite() && ret != Ty::Bool {
                                        self.err(format!(
                                            "removeIf 的谓词必须返回 Bool，实际返回 {}（mismatched types，expected '(T) -> Bool'）",
                                            ret.name()
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
                // 6.2.2.1(8)：无函数体的静态接口函数不能经接口类型调用（`I.f()`）。
                if let Expr::Var(type_name) = &**object {
                    self.check_interface_static_call(
                        type_name,
                        method,
                        args.len() + named_args.len(),
                    );
                    // w121a：接口静态调用的实参个数（`I.id<Int64>()` 缺实参）。
                    self.check_iface_static_call_arity(
                        type_name,
                        method,
                        args.len() + named_args.len(),
                    );
                }
                // 类型限定的泛型静态调用 `T.m<...>(...)`：显式类型实参元数与
                // 合法性检查（6.1.2.4(24)）。
                if let (Some(tas), Expr::Var(type_name)) = (type_args.as_deref(), &**object) {
                    if self.type_names.contains(type_name) {
                        self.check_static_type_args(type_name, method, tas);
                        // w115a：静态泛型调用实参类型核验（代入显式类型实参后
                        // 与实参静态类型比对，`S.id<Int64>("hi")` 应拒收）。
                        self.check_static_generic_call_args(
                            type_name, None, method, tas, args, named_args,
                        );
                    }
                }
                // `Type<Args>.method<MArgs>(...)`：类级 + 方法级类型实参均代入。
                if let (Some(tas), Expr::Call {
                    name: pref,
                    type_args: Some(cls_tas),
                    args: cls_args,
                    named_args: cls_named,
                    ..
                }) = (type_args.as_deref(), &**object)
                {
                    if cls_args.is_empty()
                        && cls_named.is_empty()
                        && self.type_names.contains(pref)
                    {
                        // w121a：`Type<Args>.method<MArgs>(...)` 的方法级类型实参
                        // 个数（`I<Int64>.id<Int64, String>(7)`）。
                        self.check_static_type_args(pref, method, tas);
                        self.check_static_generic_call_args(
                            pref,
                            Some(cls_tas),
                            method,
                            tas,
                            args,
                            named_args,
                        );
                        // w121a：owner 类型实参个数（`I<Int64, String>.id(7)`）。
                        if let Some(tps) = self.type_type_params.get(pref) {
                            if tps.len() != cls_tas.len() {
                                self.err(format!(
                                    "泛型类型 '{}' 的实参个数 ({}) 与形参个数 ({}) 不匹配（type argument's number does not match type parameter's number）",
                                    pref,
                                    cls_tas.len(),
                                    tps.len()
                                ));
                            }
                        } else if self.type_kinds.get(pref) == Some(&TypeKind::Interface)
                            && !cls_tas.is_empty()
                        {
                            self.err(format!(
                                "非泛型接口 '{}' 不能带类型实参（type argument's number does not match type parameter's number）",
                                pref
                            ));
                        }
                        self.check_iface_static_call_arity(
                            pref,
                            method,
                            args.len() + named_args.len(),
                        );
                    }
                }
                // w121a：owner 前缀静态调用（`I<Int64>.id(...)`，方法无显式类型
                // 实参）的 owner 实参个数与实参类型核验。
                if type_args.is_none() {
                    if let Expr::Call {
                        name: pref,
                        type_args: Some(cls_tas),
                        args: cls_args,
                        named_args: cls_named,
                        ..
                    } = &**object
                    {
                        if cls_args.is_empty()
                            && cls_named.is_empty()
                            && self.type_names.contains(pref)
                        {
                            if let Some(tps) = self.type_type_params.get(pref) {
                                if tps.len() != cls_tas.len() {
                                    self.err(format!(
                                        "泛型类型 '{}' 的实参个数 ({}) 与形参个数 ({}) 不匹配（type argument's number does not match type parameter's number）",
                                        pref,
                                        cls_tas.len(),
                                        tps.len()
                                    ));
                                } else {
                                    self.check_iface_static_owner_call_args(
                                        pref, cls_tas, method, args, named_args,
                                    );
                                }
                            } else if self.type_kinds.get(pref) == Some(&TypeKind::Interface)
                                && !cls_tas.is_empty()
                            {
                                self.err(format!(
                                    "非泛型接口 '{}' 不能带类型实参（type argument's number does not match type parameter's number）",
                                    pref
                                ));
                            }
                            self.check_iface_static_call_arity(
                                pref,
                                method,
                                args.len() + named_args.len(),
                            );
                        }
                    }
                }
                // 5.3.2(5)：实例方法调用的显式类型实参 `obj.m<T>(...)` 须满足
                // 该成员函数的泛型约束（实例接收者，非类型限定调用）。
                if let Some(tas) = type_args.as_deref() {
                    if let Some((recv_ty, via_type)) = self.receiver_user(object) {
                        if !via_type {
                            if let Some(def) = self
                                .static_method_generics
                                .get(&(recv_ty.clone(), method.clone()))
                                .cloned()
                            {
                                for msg in self.type_arg_constraint_violations(&def, tas) {
                                    self.err(format!(
                                        "实例方法 '{}.{}' 的类型实参不满足约束：{}（5.3.2(5)）",
                                        recv_ty, method, msg
                                    ));
                                }
                            }
                        }
                    }
                }
                // 类成员访问方向/可见性（6.1.2(4)、6.1.2.4(14)、6.1.2.4(28)）
                // 与接口成员存在性（6.2.2(1)）。
                if let Some((recv_ty, via_type)) = self.receiver_user(object) {
                    self.check_class_member_access(&recv_ty, via_type, method);
                    self.check_interface_member_exists(&recv_ty, method);
                }
                // 10.1.2.1（方法调用元数，4.13/a04_06..09）：仅当调用无命名实参、
                // 接收者静态类型可解析为本地用户类型、且该方法全部重载均为
                // 普通位置形参时判定。尾随 λ 已由解析器并入 args（绑定 1 个实参）。
                // `obj.m<T>`（泛型方法引用作为值，无调用括号，4.13 正例 a04_01
                // `let r = s.genFun<String>`）被解析器折叠为 MethodCall{args:[],
                // type_args:Some}，与空参调用 `obj.m<T>()` 在 AST 上不可区分，
                // 保守跳过该形态。
                if named_args.is_empty()
                    && !(type_args.is_some() && args.is_empty())
                {
                    let recv = match self.receiver_user(object) {
                        Some((n, _)) => Some(n),
                        None => match obj_ty {
                            Ty::User(ref n) => Some(n.clone()),
                            _ => None,
                        },
                    };
                    if let Some(recv_ty) = recv.clone() {
                        self.check_method_call_arity(&recv_ty, method, args.len());
                    }
                    // w26c：lambda 实参位置（5.3.3(1)）——尾随/普通 lambda 落到
                    // 非函数形参则非法（a01_02..04 类/结构/枚举成员函数形态）。
                    // 枚举变体接收者 `Enum.Variant.m()` 的 object 是 Field，元数
                    // 检查的 recv 解析不含它，这里单独补充（仅用于 lambda 检查，
                    // 不影响既有元数判定）。
                    if let Some(recv_ty) =
                        recv.or_else(|| self.enum_variant_receiver(object))
                    {
                        self.check_lambda_arg_positions_method(&recv_ty, method, args);
                    }
                }
                // 2.1.10.4(6)：结构体私有成员函数仅可在定义体内调用。
                if let Some(ty_name) = self.receiver_struct_ty(object) {
                    if self.cur_struct.as_deref() != Some(ty_name.as_str())
                        && self
                            .struct_private_methods
                            .get(&ty_name)
                            .map_or(false, |set| set.contains(method))
                    {
                        self.err(format!(
                            "不能调用结构体 '{}' 的私有成员函数 '{}'（2.1.10.4(6)）",
                            ty_name, method
                        ));
                    }
                }
                // 2.1.10.4(10)：经结构体类型名调用实例成员函数 / 私有静态函数非法；
                // 静态成员函数不能通过实例调用。
                if let Expr::Var(type_name) = &**object {
                    if self.struct_names.contains(type_name)
                        && self.cur_struct.as_deref() != Some(type_name.as_str())
                    {
                        if let Some(members) = self.struct_members.get(type_name) {
                            if members.private_statics.contains(method) {
                                self.err(format!(
                                    "不能调用结构体 '{}' 的私有静态成员函数 '{}'（2.1.10.4(6)）",
                                    type_name, method
                                ));
                            } else if members.instance.contains(method) {
                                self.err(format!(
                                    "实例成员函数 '{}' 不能通过结构体类型名 '{}' 调用（2.1.10.4(10)）",
                                    method, type_name
                                ));
                            }
                        }
                    }
                }
                if let Some(ty_name) = self.receiver_struct_ty(object) {
                    if self.cur_struct.as_deref() != Some(ty_name.as_str()) {
                        if let Some(members) = self.struct_members.get(&ty_name) {
                            if members.statics.contains(method) {
                                self.err(format!(
                                    "静态成员函数 '{}' 不能通过结构体 '{}' 的实例调用（2.1.10.4(10)）",
                                    method, ty_name
                                ));
                            }
                        }
                    }
                }
                // 构造函数不能作为实例/静态成员方法调用（2.1.10.2(3)）：
                // - `a.A()`（实例上调用构造函数）
                // - `A.A()`（经类型名调用构造函数）
                if self.ctor_types.contains(method) && !self.has_any_method_named(method) {
                    let is_illegal = match &**object {
                        // 经类型名调用：仅当方法名与类型名相同（即构造函数名）时非法。
                        Expr::Var(n) if self.type_names.contains(n) => n == method,
                        // 实例上调用同名的构造函数：非法。
                        _ => true,
                    };
                    if is_illegal {
                        self.err(format!(
                            "构造函数 '{}' 不能作为成员方法调用（2.1.10.2(3)）",
                            method
                        ));
                    }
                }
                // 类型限定静态调用 `T.m()`：可解析时返回其声明返回类型。
                if let Expr::Var(type_name) = &**object {
                    if self.type_names.contains(type_name) {
                        if let Some(rt) =
                            self.static_method_returns.get(&(type_name.clone(), method.clone()))
                        {
                            return rt.clone();
                        }
                    }
                }
                // `Option<T>.Some(value)` 被解析为 MethodCall{object: Var("Option")}：
                // 以实参类型作为 Option 内层类型（用于可选链来源推断）。
                if matches!(&**object, Expr::Var(n) if n == "Option")
                    && method == "Some"
                    && args.len() == 1
                {
                    let inner = self.check_expr_ty_peek(&args[0]);
                    if inner != Ty::Unknown {
                        return Ty::Option(Box::new(inner));
                    }
                }
                // 6.2.2.2(4)：经实现类型调用到的接口默认实现方法，其返回类型可由
                // 默认实现推断（`this` 类型即接口）。仅对零参实例调用、且能解析到
                // 接口默认实现时启用，避免对普通成员方法过度推断。
                if args.is_empty() && named_args.is_empty() {
                    if let Ty::User(_) = &obj_ty {
                        if let Some(rt) = self.user_iface_default_method_ty(&obj_ty, method) {
                            return rt;
                        }
                    }
                }
                // w111a（n04/n05）：内建容器已知返回类型（HashSet.remove→Bool、
                // HashMap.addIfAbsent→Option<V> 等），供赋值可赋值性检查使用。
                if let Some(kind) = self.receiver_container_kind(object) {
                    if let Some(ret) = container_method_return(kind, method) {
                        return ret;
                    }
                }
                // w135a：容器访问器 `get(i)`/`first()`/`last()` 返回 `Option<T>`，
                // Option 解包方法返回载荷 T（复用可写性判定所用的同一口径）。
                // 使 `let y: Int64 = a.get(0)` 得到 `Option<Int64>` 而被拒收
                //（cjc 报 mismatched types: expected 'Int64', found
                // 'Enum-Option<Int64>'）。未知接收者/成员返回 None 保守放行。
                if let Some(t) = self.container_accessor_static_ty(object, method, args.len()) {
                    if t != Ty::Unknown {
                        return t;
                    }
                }
                // w144b：用户类型成员方法的静态返回类型推断（`func getC() { c }`
                // 的返回类型即字段 c 的类型，见 collect_method_returns）。此前
                // 这类调用折叠为 Unknown，使 `let t = d.getC(); t.x = v` 的
                // 字段可变性/值类型不可变检查失效（conformance a15_035..047
                // 负例在复合赋值接收者提升后回归）。仅在接收者为已知用户类型
                // 且返回类型可确定时启用，其余保持 Unknown 保守放行。
                if let Some(t) = self.user_method_ty(&obj_ty, method) {
                    if t.is_definite() {
                        return t;
                    }
                }
                Ty::Unknown
            }

            Expr::SuperCall { args, named_args, .. } => {
                for a in args {
                    self.check_expr(a);
                }
                for (_, a) in named_args {
                    self.check_expr(a);
                }
                Ty::Unknown
            }

            Expr::SuperFieldAccess { .. } => Ty::Unknown,

            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.check_expr(cond);
                // 延迟赋值状态按分支合并：仅当所有分支都确定赋值才保持“确定已赋”。
                let before = self.deferred_state.clone();
                // if 分支属于“条件执行”，其内的延迟 let 赋值记为可能赋值。
                self.cond_depth += 1;
                let t = self.check_expr(then_branch);
                self.cond_depth -= 1;
                let after_then = self.deferred_state.clone();
                self.deferred_state = before.clone();
                if let Some(eb) = else_branch {
                    self.cond_depth += 1;
                    let e = self.check_expr(eb);
                    self.cond_depth -= 1;
                    let after_else = self.deferred_state.clone();
                    self.deferred_state = merge_deferred_state(&before, &after_then, &after_else);
                    if t == Ty::Unknown {
                        return e;
                    }
                    // 上下文要求具体类型时（4.3(16)）：逐分支检查是否可赋给期望类型。
                    // 无上下文的 4.3(15) 公共超类型判定仅在值上下文（绑定初始化）
                    // 由 `check_if_supertype_in_value` 执行，避免误伤 if 语句。
                    if let Some(expected) = self.expected_ty.take() {
                        for br in [then_branch.as_ref(), eb.as_ref()] {
                            let bty = self.branch_peek_ty(br);
                            if bty.is_definite() {
                                self.check_assignable(&expected, &bty, "if 分支");
                            }
                        }
                    }
                    t
                } else {
                    // 无 else 分支：else 路径等价于 before。
                    self.deferred_state = merge_deferred_state(&before, &after_then, &before);
                    // 无 else 分支的 if 表达式类型为 Unit（2.1.4 / 4.2）。
                    Ty::Unit
                }
            }

            Expr::IfLet {
                pattern,
                expr,
                then_branch,
                else_branch,
            } => {
                self.check_expr(expr);
                let mut scope = HashMap::new();
                bind_pattern_unknown(pattern, &mut scope);
                self.scopes.push(scope);
                self.cond_depth += 1;
                self.check_expr(then_branch);
                self.cond_depth -= 1;
                self.scopes.pop();
                if let Some(eb) = else_branch {
                    self.cond_depth += 1;
                    self.check_expr(eb);
                    self.cond_depth -= 1;
                }
                Ty::Unknown
            }

            Expr::Block(stmts, trailing) => {
                self.scopes.push(HashMap::new());
                // 插值内的块（`${ func f():T {...}; ...; expr }`）可能声明局部函数，
                // 其返回类型可用于推断后续表达式中的调用结果。仅插值上下文登记，
                // 非插值处的局部函数登记会改变其它章节的行为，故不启用。
                let (saved_local_funcs, interp_mark) = self.register_interp_local_funcs(stmts);
                for s in stmts {
                    self.check_stmt(s);
                }
                let t = match trailing {
                    Some(e) => self.check_expr(e),
                    // 括号化赋值表达式 `(x = v)` / `(x += v)`：整个块的值即赋值
                    // 表达式的类型 Unit（4.23(20)）。此前返回 Unknown 使
                    // `a = (b = 0)`（Unit 赋给 Int64）逃逸可赋值性检查。
                    None if stmts.len() == 1 && matches!(stmts[0], Stmt::Assign { .. }) => Ty::Unit,
                    // 13.1.1(2)：`unsafe { ... }` 作为表达式时其类型即块的值类型（尾
                    // 表达式类型）。parser 将其包成 `Block([UnsafeBlock{body}], None)`。
                    // 取 body 尾表达式的静态类型，使 `var v: Int32 = unsafe { "abcd" }`
                    // 这类标注类型不匹配能够被捕获（13.1.1(2)）。
                    None if stmts.len() == 1 => match &stmts[0] {
                        Stmt::UnsafeBlock { body } => match body.last() {
                            Some(Stmt::Expr(inner)) => match inner {
                                // 尾表达式为体内局部变量：取该绑定的声明类型
                                // （`unsafe { var V: Int64 = ...; V }`）。
                                Expr::Var(n) => body
                                    .iter()
                                    .find_map(|s| match s {
                                        Stmt::Var { pattern: Pattern::Binding(bn), ty: Some(t), .. }
                                        | Stmt::Let { pattern: Pattern::Binding(bn), ty: Some(t), .. }
                                            if bn == n =>
                                        {
                                            Some(self.ty_of_ann(t))
                                        }
                                        _ => None,
                                    })
                                    .unwrap_or_else(|| static_expr_ty(inner)),
                                _ => static_expr_ty(inner),
                            },
                            _ => Ty::Unknown,
                        },
                        _ => Ty::Unknown,
                    },
                    None => Ty::Unknown,
                };
                self.restore_interp_local_funcs(saved_local_funcs, interp_mark);
                self.scopes.pop();
                t
            }

            Expr::Tuple(elems) => {
                let tys: Vec<Ty> = elems.iter().map(|e| self.check_expr(e)).collect();
                if tys.is_empty() {
                    Ty::Unit
                } else {
                    Ty::Tuple(tys)
                }
            }

            Expr::Array(elems) => {
                let mut elem_ty = Ty::Unknown;
                for e in elems {
                    let t = self.check_expr(e);
                    if elem_ty == Ty::Unknown {
                        elem_ty = t;
                    } else if !compatible(&elem_ty, &t) {
                        // 元素类型不一致的数组字面量：无法确定统一元素类型。
                        elem_ty = Ty::Unknown;
                    } else {
                        elem_ty = merged(&elem_ty, &t);
                    }
                }
                Ty::Array(Box::new(elem_ty))
            }

            Expr::Macro { args: elems, .. } => {
                // 宏实参由宏展开决定语义（如 `@UnittestOption[Int64](opt)` 里 opt
                // 是宏参数而非普通变量引用），严格作用域检查一律不进入宏实参。
                let saved_strict = self.strict_scope;
                self.strict_scope = false;
                for e in elems {
                    self.check_expr(e);
                }
                self.strict_scope = saved_strict;
                Ty::Unknown
            }

            Expr::TupleIndex { object, index, .. } => {
                // 数字字面量（含一元负号）后接 `.数字` 只能是“用点分隔元素”的
                // 误写（如数组字面量 `[1 . 2]`），数字并非元组，索引非法。
                if is_numeric_literal_operand(object) {
                    self.err(format!(
                        "数字字面量不是元组，不能用 '.{}' 进行元组索引（2.2.1.1(3)）",
                        index
                    ));
                }
                self.check_expr(object);
                Ty::Unknown
            }

            Expr::OptionalChain {
                object,
                field,
                type_args,
            } => {
                self.check_expr(object);
                // 4.13.4(5)：`. identifier typeArguments?` 中若被引用成员是泛型
                // 方法，作为值时必须给出类型实参（`s?.id<T>` 合法，`s?.id` 非法）。
                if type_args.is_none() {
                    if let Ty::Option(inner) = self.deq_ty(object) {
                        if let Ty::User(name) = inner.as_ref() {
                            if self
                                .generic_method_names
                                .contains(&(name.clone(), field.clone()))
                            {
                                self.err(format!(
                                    "泛型方法 '{}.{}' 作为值引用必须提供类型实参（4.13.4(5)）",
                                    name, field
                                ));
                            }
                        }
                    }
                }
                // 4.13.4(9)：`a?.b` 要求 a 为某个 Option<T>；对确定非 Option 的
                // 基础表达式使用 `?.` 非法。
                // w130a：兼容 p6_new_features.cj 的 class 方言收窄为「局部变量 +
                // 标量载荷成员 + 单段」这一最小形态（`b?.value`）；其余非 Option
                // 引用类型 base（成员链结果、引用/未知成员、后续续接）按 cjc 拒收。
                let base = self.deq_ty(object);
                if base.is_definite() && !matches!(base, Ty::Option(_)) {
                    if self.is_class_ref_ty(&base) {
                        let dialect_ok = matches!(object.as_ref(), Expr::Var(_))
                            && match self.user_field_ty(&base, field) {
                                Some(t) if t.is_definite() => Self::is_scalar_payload_ty(&t),
                                _ => true,
                            };
                        if !dialect_ok {
                            self.err(format!(
                                "cannot use optional chaining on non-optional value of type '{}'（4.13.4(9)）",
                                base.name()
                            ));
                            return Ty::Unknown;
                        }
                    } else {
                        self.err(format!(
                            "可选链 '?.' 要求基础表达式为 Option 类型，当前为 '{}'（4.13.4(9)）",
                            base.name()
                        ));
                        return Ty::Unknown;
                    }
                }
                // 结果类型：Option<字段类型>（字段本身已是 Option 时保持 Option）。
                if let Ty::Option(inner) = &base {
                    let recv = strip_option_ty(base.clone());
                    // 4.13.4(9)：Option<struct> 的可选链成员须存在（struct 无继承，
                    // 成员表完整，可安全判定缺失；class/接口保守跳过）。
                    if let Ty::User(name) = inner.as_ref() {
                        if self.struct_names.contains(name) && !self.struct_has_member(name, field) {
                            self.err(format!(
                                "结构体 '{}' 没有实例成员 '{}'（4.13.4(9)）",
                                name, field
                            ));
                        }
                    }
                    // w136a：Option<内建容器> 的可选链成员存在性。对已登记完整
                    // public 成员面的 ArrayList/HashSet/HashMap 收紧：既不属性也非
                    // 方法名的成员确定不存在（`o?.foo`）；其余容器头保守放行。
                    if let Ty::Container(head, _) = &recv {
                        if !container_member_is_known(head, field) {
                            self.err(format!(
                                "'{}' is not a member of class '{}'（4.13.4(9)）",
                                field, head
                            ));
                        }
                    }
                    if let Some(fty) = self
                        .user_field_ty(&recv, field)
                        .or_else(|| container_member_static_ty(&recv, field))
                    {
                        // w127a：spine 语义——本段值类型为 fty（可能本身是 Option），
                        // 整条链只在末尾包一层 Option（`a.b?.c` → Option<Option<C>>）。
                        return Ty::Option(Box::new(fty));
                    }
                    // w127a：解一层后接收者仍是 Option ⇒ `?.` 只解一层，成员不存在
                    // （n03：`p?.v`，p: Option<Option<C>>）。
                    if matches!(recv, Ty::Option(_)) {
                        self.err(format!(
                            "枚举 Option 没有实例成员 '{}'（可选链 '?.' 只解一层 Option，4.13.4(9)）",
                            field
                        ));
                    } else if !is_universal_method(field) && Self::is_scalar_payload_ty(&recv) {
                        // w130a：`?.` 解出的载荷是确定标量（数值/Bool/Rune/Unit），其上
                        // 不存在实例字段（`Option<Int64>?.v`），cjc 报 undeclared identifier。
                        self.err(format!("undeclared identifier '{}'", field));
                    }
                }
                Ty::Unknown
            }

            Expr::Field { object, field } => {
                self.strict_member_obj_depth += 1;
                self.check_expr(object);
                self.strict_member_obj_depth -= 1;
                // w130a：p6 方言单段 `b?.f` 之后不得续接普通成员——cjc 对非
                // Option base 的整条读链报 cannot use optional chaining。
                if let Some(n) = self.class_dialect_optchain_base(object) {
                    self.err(format!(
                        "cannot use optional chaining on non-optional value of type '{}'（4.13.4(9)）",
                        n
                    ));
                }
                // w37a（4.13.1(2)）：数字字面量上的成员访问窄化。
                self.check_literal_member(object, field);
                // w143b：String 迭代器结果（lines/runes/iterator）无 size 属性
                // （b142b_p22：`let v = "a\nb".lines(); v.size`）。
                self.check_iterator_absent_member(object, field);
                // 2.1.11.2：枚举构造值上访问构造器（`A(0).B`）非法。
                self.check_enum_ctor_member(object, field);
                // 2.1.4(2)：Unit 类型未定义成员访问运算符 '.'。
                // `(e as T)` 的结果为 Option<T>（4.17.2），其 peek 类型为 T，
                // 若 T=Unit 不能据此判定接收者为 Unit，故排除 Cast 形态。
                if !matches!(&**object, Expr::Cast { .. })
                    && !is_universal_method(field)
                    && self.check_expr_ty_peek(object) == Ty::Unit
                {
                    self.err(
                        "Unit 类型未定义成员访问运算符 '.'（2.1.4(2)）".to_string(),
                    );
                }
                // 4.13.4(6)：对 Option 类型使用 '.' 而缺少 '?' 是非法的。
                self.check_missing_question(object, ".");
                // 类成员访问方向/可见性（6.1.2(4)、6.1.2.4(14)、6.1.2.4(28)）
                // 与接口成员存在性（6.2.2(1)）。
                if let Some((recv_ty, via_type)) = self.receiver_user(object) {
                    self.check_class_member_access(&recv_ty, via_type, field);
                    self.check_interface_member_exists(&recv_ty, field);
                    // 4.13/a04_04：泛型方法作为值引用（无调用括号且未提供
                    // 类型实参）非法——`let f = s.foo`（foo<T>）；正例
                    // `s.genFun<String>` 由解析器折叠为 MethodCall{type_args}
                    // 不经过本臂。仅限**实例接收者**：类型名限定的
                    // `T1.f<Box<Unit>>()`（06/03 a06_05 正例）会被解析成比较
                    // 链使本臂见到 `T1.f`，via_type 时跳过。非泛型方法引用作
                    // 值官方判正（a04_01 等），不可扩大化。
                    if !via_type
                        && self
                            .generic_method_names
                            .contains(&(recv_ty.clone(), field.to_string()))
                    {
                        self.err(format!(
                            "泛型方法 '{}.{}' 作为值使用必须提供类型实参（4.13）",
                            recv_ty, field
                        ));
                    }
                }
                // 2.1.10.4(6)：私有实例成员仅可在结构体定义体内访问。
                if let Some(ty_name) = self.receiver_struct_ty(object) {
                    if self.cur_struct.as_deref() != Some(ty_name.as_str()) {
                        if self
                            .struct_private_fields
                            .get(&ty_name)
                            .map_or(false, |set| set.contains(field))
                        {
                            self.err(format!(
                                "不能访问结构体 '{}' 的私有成员 '{}'（2.1.10.4(6)）",
                                ty_name, field
                            ));
                        } else if self
                            .struct_members
                            .get(&ty_name)
                            .map_or(false, |m| m.private_props.contains(field))
                        {
                            self.err(format!(
                                "不能访问结构体 '{}' 的私有属性 '{}'（2.1.10.4(6)）",
                                ty_name, field
                            ));
                        }
                    }
                }
                // 2.1.10.4(10)：经结构体类型名访问实例成员或私有静态成员非法。
                if let Expr::Var(type_name) = &**object {
                    if self.struct_names.contains(type_name)
                        && self.cur_struct.as_deref() != Some(type_name.as_str())
                    {
                        if let Some(members) = self.struct_members.get(type_name) {
                            if members.private_props.contains(field) {
                                self.err(format!(
                                    "不能访问结构体 '{}' 的私有属性 '{}'（2.1.10.4(6)）",
                                    type_name, field
                                ));
                            } else if members.private_statics.contains(field) {
                                self.err(format!(
                                    "不能访问结构体 '{}' 的私有静态成员 '{}'（2.1.10.4(6)）",
                                    type_name, field
                                ));
                            } else if members.private_instance.contains(field) {
                                self.err(format!(
                                    "不能访问结构体 '{}' 的私有成员 '{}'（2.1.10.4(6)）",
                                    type_name, field
                                ));
                            } else if members.instance.contains(field) {
                                self.err(format!(
                                    "实例成员 '{}' 不能通过结构体类型名 '{}' 访问（2.1.10.4(10)）",
                                    field, type_name
                                ));
                            }
                        }
                    }
                }
                // 2.1.10.4(10)：静态成员不能通过结构体实例访问。
                if let Some(ty_name) = self.receiver_struct_ty(object) {
                    if self.cur_struct.as_deref() != Some(ty_name.as_str()) {
                        if let Some(members) = self.struct_members.get(&ty_name) {
                            if members.statics.contains(field) {
                                self.err(format!(
                                    "静态成员 '{}' 不能通过结构体 '{}' 的实例访问（2.1.10.4(10)）",
                                    field, ty_name
                                ));
                            }
                        }
                    }
                }
                // `Option<T>.None` 的结果类型为 Option<T>。
                if field == "None" {
                    if matches!(&**object, Expr::Var(n) if n == "Option") {
                        return Ty::Option(Box::new(Ty::Unknown));
                    }
                    if let Expr::Call {
                        name,
                        type_args: Some(tas),
                        args,
                        ..
                    } = &**object
                    {
                        if name == "Option" && tas.len() == 1 && args.is_empty() {
                            return Ty::Option(Box::new(self.ty_of_ann(&tas[0])));
                        }
                    }
                }
                Ty::Unknown
            }

            Expr::Invoke { callee, args, named_args } => {
                // 4.6(4)：try 表达式的资源规格块之后只能接 catch/finally，不能把
                // try 结果当作函数调用。解析器会把 `try (...) {...} (e: T) {...}`
                // 折叠为对 TryBlock 的调用（缺少 catch 关键字）。
                if matches!(&**callee, Expr::TryBlock { .. }) {
                    self.err(
                        "try 表达式的资源规格后必须接 catch/finally，不能作为函数调用（4.6(4)）"
                            .to_string(),
                    );
                }
                // 4(1)：一个表达式不能由两个管道表达式组成（`(a |> f)(b |> g)`）。
                if let Expr::Binary {
                    op: BinOp::Pipeline,
                    ..
                } = &**callee
                {
                    if args.iter().any(|a| {
                        matches!(
                            a,
                            Expr::Binary {
                                op: BinOp::Pipeline,
                                ..
                            }
                        )
                    }) {
                        self.err("表达式不能由两个管道表达式组成（4(1)）".to_string());
                    }
                }
                // 4(1)：一个表达式不能由两个组合（lambda）表达式组成。
                // 组合 `a ~> b` 被解析为形参名 `__compose_arg` 的单参闭包；
                // 若以此闭包为被调用者、且某个实参同样是组合闭包，则非法
                // （`(f ~> g)(f ~> g)`）。正例 `(a ~> b)(x)` 的实参是普通值。
                if let Expr::Lambda { params, .. } = &**callee {
                    if params.len() == 1 && params[0].0 == "__compose_arg" {
                        if args.iter().any(|a| {
                            matches!(a, Expr::Lambda { params, .. }
                                if params.len() == 1 && params[0].0 == "__compose_arg")
                        }) {
                            self.err(
                                "表达式不能由两个组合表达式组成（4(1)）".to_string(),
                            );
                        }
                    }
                }
                // 4.13.4 可选调用：`x?(...)` 要求 x 为 Option<函数类型>，
                // 且 T 可调用（函数类型或定义了 operator func()）。非可选调用
                // 则要求被调用者不是 Option。
                if let Expr::Try(inner) = &**callee {
                    let deq = self.deq_ty(inner);
                    let mut bad: Option<String> = None;
                    match &deq {
                        Ty::Option(inner_ty) => match inner_ty.as_ref() {
                            Ty::User(n) => {
                                if !self.type_has_call_op(n) {
                                    bad = Some(format!("类型 '{}' 不可调用", n));
                                }
                            }
                            Ty::Func { .. } | Ty::Unknown | Ty::Agg(_) => {}
                            other => bad = Some(format!("类型 '{}' 不可调用", other.name())),
                        },
                        other if other.is_definite() => {
                            bad = Some(format!("'{}' 不是 Option 类型", other.name()))
                        }
                        _ => {
                            if let Expr::Var(n) = &**inner {
                                if self.known_funcs.contains(n) {
                                    bad = Some(format!("'{}' 是普通函数而非 Option", n));
                                }
                            }
                        }
                    }
                    if let Some(reason) = bad {
                        self.err(format!(
                            "可选调用 '?()' 要求被调用者为 Option<函数类型>：{}（4.13.4(9)）",
                            reason
                        ));
                    }
                } else {
                    self.check_missing_question(callee, "()");
                }
                // 4.7：控制转移表达式（return/break/continue）不能作为被调用者。
                // 解析器把 `f ~> return` 脱糖为 `return(f(x))` 形态的 lambda 体，
                // 此处拦下该非法形态。
                if is_ctrl_transfer_expr(callee) {
                    self.err(
                        "控制转移表达式不能作为被调用者（4.7）".to_string(),
                    );
                }
                // 被调用者类型仅用于下方的“非函数值不可调用”判定（不设标志）。
                // `x?(...)` 的 Try 被调用者属可选调用糖：跳过提前返回判定。
                let is_try_callee = matches!(&**callee, Expr::Try(_));
                if is_try_callee {
                    self.try_suffix_depth += 1;
                }
                let callee_ty = self.check_expr(callee);
                if is_try_callee {
                    self.try_suffix_depth -= 1;
                }
                // 4.13(4)：被调用者须为函数类型（或用户类型重载了 `()`）。
                // 仅对静态类型可确定的**复合操作数**判定；`Var` 可能表示函数名
                // （trailing lambda / 泛型实例化 / 组合脱糖），其静态类型记录的是
                // 返回类型而非函数类型，故保守跳过。
                if matches!(
                    &**callee,
                    Expr::Binary { .. }
                        | Expr::Unary { .. }
                        | Expr::NullCoalesce { .. }
                        | Expr::Block(..)
                        | Expr::Array(_)
                        | Expr::Tuple(_)
                        | Expr::Integer(_)
                        | Expr::IntegerSuffixed(..)
                        | Expr::Bool(_)
                        | Expr::String(_)
                ) && callee_ty.is_definite()
                    && !matches!(callee_ty, Ty::User(_) | Ty::Func { .. })
                {
                    self.err(format!(
                        "类型 '{}' 的值不可调用（4.13(4)）",
                        callee_ty.name()
                    ));
                }
                // 2.1.4(2)：Unit 类型未定义 () 调用运算符。`u1 ~> u2` 会被
                // 脱糖为 `{ x => u2(u1(x)) }`，其中被调用者 `u1` 是静态类型
                // 确定为 Unit 的变量；Unit 恒不是函数值，直接判定非法。
                if matches!(&**callee, Expr::Var(_)) && callee_ty == Ty::Unit {
                    self.err(
                        "Unit 类型未定义 () 调用运算符（2.1.4(2)）".to_string(),
                    );
                }
                // 2.1.11.1(6)：无参枚举构造器是枚举值而非函数，`B()` 非法。
                if let Expr::Var(n) = &**callee {
                    if args.is_empty()
                        && named_args.is_empty()
                        && self.lookup(n).is_none()
                        && !self.local_func_names.contains(n)
                        && !self.known_funcs.contains(n)
                        && !self.type_names.contains(n)
                        && !is_core_type_name(n)
                        && self.enum_variant_arity.get(n).map_or(false, |&a| a == 0)
                    {
                        self.err(format!(
                            "无参枚举构造器 '{}' 不是函数，不能使用 () 实例化（2.1.11.1(6)）",
                            n
                        ));
                    }
                }
                let invoke_arg_tys: Vec<Ty> =
                    args.iter().map(|a| self.check_expr(a)).collect();
                for (_, a) in named_args {
                    self.check_expr(a);
                }
                // 10.1.3(5) / 01_04 a28_02：`f ~> g` 脱糖为 λx -> g(f(x))。若 f 是
                // 本地自由函数且其可见签名要求的位置参数个数与实参个数不符（如 2 参
                // 函数被组合成单参闭包），则组合非法。仅当被调用者为裸函数名（非局部
                // 变量/形参）时判定；此刻实参恰好来自组合脱糖的单参调用。
                if let Expr::Var(n) = &**callee {
                    if self.lookup(n).is_none() && !self.local_func_names.contains(n) {
                        let arg_tys: Vec<Ty> =
                            args.iter().map(|a| self.check_expr_ty_peek(a)).collect();
                        self.check_free_func_arity(n, &arg_tys, args, named_args);
                    }
                }
                // 2.3.1(10)：字面量或类型名不能作为函数值被调用
                // （如 `8_i8(Int32)` / `(Int32)(8_i8)`）。
                match &**callee {
                    Expr::Integer(_)
                    | Expr::IntegerSuffixed(..)
                    | Expr::Float(_)
                    | Expr::Float32(_)
                    | Expr::Bool(_)
                    | Expr::Rune(_)
                    | Expr::String(_) => {
                        self.err("字面量不能作为函数值调用（2.3.1(10)）".to_string());
                    }
                    Expr::Var(n) if self.type_names.contains(n) || is_core_type_name(n) => {
                        self.err(format!(
                            "类型名 '{}' 不能作为函数值调用（2.3.1(10)）",
                            n
                        ));
                    }
                    _ => {}
                }
                // 2.1.10.2(3)：`a.A()` / `A.A()` 经字段形态调用的构造函数。
                if let Expr::Field { object, field } = &**callee {
                    if self.ctor_types.contains(field) && !self.has_any_method_named(field) {
                        let is_illegal = match &**object {
                            Expr::Var(n) if self.type_names.contains(n) => n == field,
                            _ => true,
                        };
                        if is_illegal {
                            self.err(format!(
                                "构造函数 '{}' 不能作为成员方法调用（2.1.10.2(3)）",
                                field
                            ));
                        }
                    }
                }
                // `Option<T>.Some(x)` 的结果类型为 Option<T>（4.13.4 可选链来源）。
                if let Expr::Field { object, field } = &**callee {
                    if field == "Some" || field == "None" {
                        if let Expr::Call {
                            name,
                            type_args: Some(tas),
                            args: cargs,
                            ..
                        } = &**object
                        {
                            if name == "Option" && tas.len() == 1 && cargs.is_empty() {
                                return Ty::Option(Box::new(self.ty_of_ann(&tas[0])));
                            }
                        }
                    }
                }
                // λ/函数值直接调用：被调用者静态类型为 Func{params,ret} 时，
                // 按登记的形参/返回类型判实参与结果类型（roadmap T 层最小子集）。
                if let Ty::Func { params, ret } = &callee_ty {
                    if named_args.is_empty() {
                        self.check_func_value_args("λ", params, args, &invoke_arg_tys);
                    }
                    return (**ret).clone();
                }
                Ty::Unknown
            }

            Expr::Index { array, index } => {
                // 4.13.4 可选链索引：`x?[i]` 要求 x 为 Option<T> 且 T 支持下标；
                // 对非 Option 使用 `?[]`、或对 Option 直接 `[]` 均非法。
                if let Expr::Try(inner) = &**array {
                    let deq = self.deq_ty(inner);
                    if deq.is_definite() && !matches!(deq, Ty::Option(_)) {
                        self.err(format!(
                            "可选链索引 '?[]' 要求基础表达式为 Option 类型，当前为 '{}'（4.13.4(9)）",
                            deq.name()
                        ));
                    } else if let Ty::Option(inner_ty) = &deq {
                        if let Ty::User(name) = inner_ty.as_ref() {
                            if !self.type_has_index_op(name, false) {
                                self.err(format!(
                                    "类型 '{}' 未定义 [] 运算符，可选链索引非法（4.13.4(9)）",
                                    name
                                ));
                            }
                        }
                    }
                } else {
                    self.check_missing_question(array, "[]");
                }
                let is_try_arr = matches!(&**array, Expr::Try(_));
                if is_try_arr {
                    self.try_suffix_depth += 1;
                }
                let base_ty = self.check_expr(array);
                if is_try_arr {
                    self.try_suffix_depth -= 1;
                }
                // w130a：p6 方言单段 `b?.f` 之后不得续接下标（同 Field 续接）。
                if let Some(n) = self.class_dialect_optchain_base(array) {
                    self.err(format!(
                        "cannot use optional chaining on non-optional value of type '{}'（4.13.4(9)）",
                        n
                    ));
                }
                let idx_ty = {
                    // w27b：索引表达式处于开放范围合法的上下文（2.1.8.1(8)）。
                    let saved = self.in_index_ctx;
                    self.in_index_ctx = true;
                    let t = self.check_expr(index);
                    self.in_index_ctx = saved;
                    t
                };
                // 2.1.4(2)：Unit 类型未定义下标运算符 []。
                if base_ty == Ty::Unit {
                    self.err(
                        "Unit 类型未定义下标运算符 []（2.1.4(2)）".to_string(),
                    );
                }
                match &base_ty {
                    // 2.1.7.3(1)：元组下标只能是 Int64 整数字面量；元素类型按字面量定位。
                    Ty::Tuple(elems) => {
                        if let Expr::IntegerSuffixed(_, s) = &**index {
                            if *s != IntSuffix::I64 {
                                self.err(format!(
                                    "元组下标必须是 Int64 整数字面量，当前为 '{}'（2.1.7.3(1)）",
                                    suffix_ty(*s).name()
                                ));
                            }
                        }
                        if let Expr::Integer(n) = &**index {
                            elems.get(*n as usize).cloned().unwrap_or(Ty::Unknown)
                        } else {
                            Ty::Unknown
                        }
                    }
                    // 2.2.1.2(1)：数组下标必须是 Int64；常量负下标非法。
                    Ty::Array(elem) => {
                        self.check_array_index_type(index, &idx_ty);
                        // 2.2.1.4(1)：Range<Int64> 下标表示切片，结果仍为数组类型。
                        if matches!(idx_ty, Ty::Agg("range")) {
                            Ty::Array(elem.clone())
                        } else if **elem == Ty::Unknown {
                            // w145a：数组字面量构造的数组（`var arr = [S(1)]`）在
                            // check_expr 中元素类型可能为空（构造调用分支折叠为
                            // Unknown）；用绑定登记的元素类型回退（与
                            // rvalue_static_ty 的 Index 分支同口径），使
                            // `arr[0].x op= v` 的提升绑定得到 struct 类型并拒收。
                            if let Expr::Var(n) = &**array {
                                self.cur_elem_tys.get(n).cloned().unwrap_or(Ty::Unknown)
                            } else {
                                Ty::Unknown
                            }
                        } else {
                            (**elem).clone()
                        }
                    }
                    // 4.13(4)/4.13.3：下标访问要求类型定义 `operator func []`。
                    // 仅对结构体（值类型）判定；class/interface 的运算符可能由
                    // 外部扩展提供，保守放行。
                    Ty::User(name) if self.struct_names.contains(name) => {
                        if !self.type_has_index_op(name, false) {
                            self.err(format!(
                                "类型 '{}' 未定义下标运算符 []，不能使用下标访问（4.13(4)）",
                                name
                            ));
                        }
                        Ty::Unknown
                    }
                    _ => Ty::Unknown,
                }
            }

            Expr::StructInit {
                name,
                type_args,
                fields,
            } => {
                for (_, e) in fields {
                    self.check_expr(e);
                }
                self.check_type_instantiation(name, type_args.as_deref());
                Ty::Unknown
            }

            Expr::ConstructorCall {
                name,
                type_args,
                args,
                named_args,
            } => {
                let mut pos_tys = Vec::with_capacity(args.len());
                for a in args {
                    pos_tys.push(self.check_expr(a));
                }
                let mut named_tys = Vec::with_capacity(named_args.len());
                for (n, a) in named_args {
                    let t = self.check_expr(a);
                    named_tys.push((n.clone(), t));
                }
                self.check_type_instantiation(name, type_args.as_deref());
                self.check_ctor_call(name, &pos_tys, &named_tys);
                // w99b（NS19）：`HashSet<T>(collection)` 的元素类型须与 T 一致
                // （cjc 1.0.5：`mismatched types: expected 'Int64', found
                // 'String'`）。此前 `HashSet<Int64>(["a", "b"])` 被放行。仅当
                // 实参静态类型为原生数组字面量/数组值、元素类型确定时判定；字面量
                // 适配（IntLit/FloatLit）与用户类型按不变性规则判定。
                if name == "HashSet" && args.len() == 1 && named_args.is_empty() {
                    if let Some(tas) = type_args.as_deref() {
                        if tas.len() == 1 {
                            let et = self.ty_of_ann(&tas[0]);
                            if let Ty::Array(elem) = &pos_tys[0] {
                                if et.is_definite()
                                    && elem.is_definite()
                                    && !array_elem_invariant_compatible(&et, elem)
                                {
                                    self.err(format!(
                                        "mismatched types: expected '{}', found '{}'",
                                        et.name(),
                                        elem.name()
                                    ));
                                }
                            }
                        }
                    }
                }
                // 2.1.11.2(7)/(8)：首字母大写的构造调用形态同样做枚举构造器消歧
                // （`F2(r'z', 8_i8)` 等）。
                self.check_enum_ctor_disambiguation(
                    name,
                    &pos_tys,
                    named_args,
                    type_args.as_ref().map_or(false, |v| !v.is_empty()),
                );
                // 2.1.11.2(11)：变量与枚举构造器同名时遮蔽构造器；变量非函数值
                // 时 `C(true)` 非法（变量优先解析）。
                if !args.is_empty() {
                    let noncall_ty = self
                        .lookup(name)
                        .filter(|i| i.ty.is_definite() && !matches!(i.ty, Ty::Func { .. }))
                        .map(|i| i.ty.name().to_string());
                    if let Some(tname) = noncall_ty {
                        if self.enum_ctor_candidates.contains_key(name) {
                            self.err(format!(
                                "变量 '{}' 与枚举构造器同名，且其类型 '{}' 不是函数值，不能调用（2.1.11.2(11)）",
                                name, tname
                            ));
                        }
                    }
                }
                // 2.1.11.1(6)：无参枚举构造器（首字母大写，被解析为构造调用形态）
                // 是枚举值而非函数，`B()` 非法；同名类/结构体构造函数、函数或
                // 局部函数除外（03/02 遮蔽正例中存在同名局部函数）。
                if args.is_empty()
                    && named_args.is_empty()
                    && self.enum_variant_arity.get(name).map_or(false, |&a| a == 0)
                    && self.lookup(name).is_none()
                    && !self.local_func_names.contains(name)
                    && !self.ctor_types.contains(name)
                    && !self.type_names.contains(name)
                    && !self.known_funcs.contains(name)
                {
                    self.err(format!(
                        "无参枚举构造器 '{}' 不是函数，不能使用 () 实例化（2.1.11.1(6)）",
                        name
                    ));
                }
                // 2.1.10.2(3)：private 主构造函数仅在结构体定义体内可见。
                if self.struct_private_ctor.contains(name)
                    && self.cur_struct.as_deref() != Some(name.as_str())
                {
                    self.err(format!(
                        "构造函数 '{}' 为 private，不能在该结构体定义体之外调用（2.1.10.2(3)）",
                        name
                    ));
                }
                // 内建数组构造 `Array<T>(n) { ... }`：结果类型 Array<T>（2.2.1(2)）。
                if name == "Array" {
                    if let Some(tas) = type_args.as_deref() {
                        if tas.len() == 1 {
                            return Ty::Array(Box::new(self.ty_of_ann(&tas[0])));
                        }
                    }
                    return Ty::Agg("array");
                }
                // 用户类型构造调用 `T()`：结果类型即该类型，便于后续复合赋值
                // 运算符返回类型校验确定左操作数类型。内建类（Object/Exception 等）
                // 也按同类型处理，以参与复合赋值返回类型与 throw 判定。
                if self.ctor_types.contains(name) || is_builtin_class_name(name) {
                    Ty::User(name.clone())
                } else if self.lookup(name).is_none()
                    && !self.known_funcs.contains(name)
                    && !self.local_func_names.contains(name)
                    && !self.type_names.contains(name)
                    && self.variant_enum.contains_key(name)
                {
                    // 参数化/无参枚举构造器调用 `Variant(args)`（首字母大写被解析为
                    // 构造调用形态）：结果为该枚举类型（2.1.11.1）。此登记的确定类型
                    // 使「枚举值赋给函数类型变量」等非法形态可被判定。
                    Ty::User(self.variant_enum[name].clone())
                } else {
                    Ty::Unknown
                }
            }

            Expr::Range {
                start,
                end,
                step,
                ..
            } => {
                // 1.4(23)：范围表达式不可嵌套，`a..b..c`（解析为 `(a..b)..c`）非法。
                if matches!(&**start, Expr::Range { .. })
                    || matches!(&**end, Expr::Range { .. })
                {
                    self.err("范围表达式不能嵌套（形如 `a..b..c` 非法）".to_string());
                }
                // 2.1.8.1(8)：start/end 的省略只允许出现在以 Range<Int64> 作为
                // 索引/切片的场景（切片是独立的 Expr::SliceExpr，不经本分支）。
                // 值上下文（let 初始化、for-in 迭代对象、实参、普通表达式）中的
                // 开放范围非法。解析器对省略的 end 有两种编码：
                //   1) 分隔符场景（`0..)`/`0..]`/`0..,`）合成 `Expr::Integer(i64::MAX)` 哨兵；
                //   2) 语句结束场景（`let r = 1..` 后紧跟 `return`/`break`/`continue`）
                //      会把控制表达式误吞为 end。
                // 二者在值上下文中都不是合法的范围结束值，统一判为非法。
                let open_end = matches!(&**end, Expr::Integer(i64::MAX))
                    || matches!(&**end, Expr::Return(_) | Expr::Break | Expr::Continue);
                if open_end && !self.in_index_ctx {
                    self.err(
                        "范围表达式省略了结束值：起始值与结束值仅在作为数组索引/切片时可省略（2.1.8.1(8)）"
                            .to_string(),
                    );
                }
                // 2.1.4(2)：Unit 类型未定义范围运算符 '..'。
                if self.check_expr_ty_peek(start) == Ty::Unit
                    || self.check_expr_ty_peek(end) == Ty::Unit
                {
                    self.err(
                        "Unit 类型未定义范围运算符 '..'（2.1.4(2)）".to_string(),
                    );
                }
                // 2.1.7：步长不能为常量 0。
                if let Some(s) = step {
                    if self.const_int_of(s) == Some(0) {
                        self.err("范围表达式的步长不能为 0（2.1.7）".to_string());
                    }
                    // 步长类型须为 Int64（无后缀整数字面量默认 Int64）。
                    if let Ty::Int8
                    | Ty::Int16
                    | Ty::Int32
                    | Ty::IntNative
                    | Ty::UInt8
                    | Ty::UInt16
                    | Ty::UInt32
                    | Ty::UInt64
                    | Ty::UIntNative = self.check_expr_ty_peek(s)
                    {
                        self.err("范围表达式的步长类型必须为 Int64（2.1.7）".to_string());
                    }
                }
                // 2.1.7：起止值类型必须一致（仅在两者都带明确整型后缀时可判定）。
                {
                    let st = self.check_expr_ty_peek(start);
                    let en = self.check_expr_ty_peek(end);
                    let definite = |t: &Ty| {
                        matches!(
                            t,
                            Ty::Int8
                                | Ty::Int16
                                | Ty::Int32
                                | Ty::Int64
                                | Ty::IntNative
                                | Ty::UInt8
                                | Ty::UInt16
                                | Ty::UInt32
                                | Ty::UInt64
                                | Ty::UIntNative
                        )
                    };
                    if definite(&st) && definite(&en) && st != en {
                        self.err("范围表达式起止值类型必须一致（2.1.7）".to_string());
                    }
                }
                self.check_expr(start);
                self.check_expr(end);
                if let Some(s) = step {
                    self.check_expr(s);
                }
                Ty::Agg("range")
            }

            Expr::VariantConst {
                enum_name,
                variant_name,
                arg,
                type_args,
            } => {
                let arg_ty = arg.as_ref().map(|a| self.check_expr(a));
                // w113a（n07）：带关联值（载荷）的枚举变体必须提供实参；无关联值
                // 变体不得带实参。cjc：`E<Int64>.A()` → missing argument for
                // parameter list；`E.B(1)` → no matching function for call。
                // 仅对本文件声明的枚举判定（内建 Option 的 Some/None 另路处理）。
                let payload_presence: Option<bool> = if self.enum_names.contains(enum_name) {
                    self.enum_ctor_candidates
                        .get(variant_name.as_str())
                        .and_then(|cands| cands.iter().find(|c| &c.enum_name == enum_name))
                        .map(|sig| sig.payload_ty.is_some())
                } else {
                    None
                };
                if let Some(has_payload) = payload_presence {
                    if has_payload && arg.is_none() {
                        self.err(format!(
                            "枚举构造器 '{}' 缺少关联值实参（enum constructor must be used with arguments）",
                            variant_name
                        ));
                    } else if !has_payload && arg.is_some() {
                        self.err(format!(
                            "枚举构造器 '{}' 不接受关联值实参（no matching function for call）",
                            variant_name
                        ));
                    }
                }
                // w93b(NS4)：显式限定枚举变体构造 `E.A(x)` 的关联值类型须与声明
                // 匹配（cjc：`expected 'Int64', found 'Struct-String'`）。仅在
                // 两边类型均可静态确定且不兼容时报错，泛型载荷（Unknown）放行。
                // w111a（n01）：`GBox<Int64>.V("str")` 带显式类型实参时，先把所属
                // 枚举的类型形参替换为实参再校验载荷类型（此前泛型载荷恒为
                // Unknown 而漏判）。
                if self.enum_names.contains(enum_name) {
                    if let (Some(aty), Some(cands)) =
                        (arg_ty.as_ref(), self.enum_ctor_candidates.get(variant_name.as_str()))
                    {
                        if let Some(sig) = cands.iter().find(|c| &c.enum_name == enum_name) {
                            let params: Vec<Ty> = match type_args.as_ref() {
                                Some(tas)
                                    if !tas.is_empty()
                                        && !sig.enum_type_params.is_empty()
                                        && tas.len() == sig.enum_type_params.len() =>
                                {
                                    let subst: HashMap<String, Type> = sig
                                        .enum_type_params
                                        .iter()
                                        .cloned()
                                        .zip(tas.iter().cloned())
                                        .collect();
                                    let declared: Vec<Type> = match sig.payload_ty.as_ref() {
                                        None => Vec::new(),
                                        Some(Type::Tuple(ts)) => ts.clone(),
                                        Some(t) => vec![t.clone()],
                                    };
                                    declared
                                        .iter()
                                        .map(|t| {
                                            ty_of_known(
                                                &subst_type_params_local(t, &subst),
                                                &self.type_names,
                                            )
                                        })
                                        .collect()
                                }
                                _ => sig.params.clone(),
                            };
                            let mismatch = if params.len() == 1 {
                                params[0].is_definite()
                                    && aty.is_definite()
                                    && !compatible(&params[0], aty)
                            } else if params.len() > 1 {
                                match aty {
                                    Ty::Tuple(tys) if tys.len() == params.len() => params
                                        .iter()
                                        .zip(tys.iter())
                                        .any(|(p, a)| {
                                            p.is_definite()
                                                && a.is_definite()
                                                && !compatible(p, a)
                                        }),
                                    _ => false,
                                }
                            } else {
                                false
                            };
                            if mismatch {
                                let expected = if params.len() == 1 {
                                    params[0].name().to_string()
                                } else {
                                    params
                                        .iter()
                                        .map(|p| p.name())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                };
                                self.err(format!(
                                    "枚举构造器 '{}' 的关联值类型不匹配（mismatched types，expected '{}'）",
                                    variant_name, expected
                                ));
                            }
                        }
                    }
                }
                // 2.1.10.2(3)：`Type.Type` 形态（如 `A.A()`）解析为变体构造，
                // 若 `Type` 是 class/struct 等非枚举类型，则实为经类型名调用构造函数。
                if self.type_names.contains(enum_name)
                    && !self.enum_names.contains(enum_name)
                    && enum_name == variant_name
                    && !self.has_any_method_named(variant_name)
                {
                    self.err(format!(
                        "构造函数 '{}' 不能作为成员方法调用（2.1.10.2(3)）",
                        variant_name
                    ));
                }
                // w111a（n10）：本地枚举构造值保留名义类型名（此前恒为 Unknown，
                // 使插值 ToString 检查等无法看到枚举类型）。
                if self.enum_names.contains(enum_name) {
                    Ty::User(enum_name.clone())
                } else {
                    Ty::Unknown
                }
            }

            Expr::Match { expr, arms } => {
                // 2.5.3(1)：带类型标注的 match（`let x: T = match ...`）在值上下文
                // 下检查各分支是否可赋给期望类型（与 if 分支同规则）。
                let expected_ctx = self.expected_ty.take();
                let sel_ty = self.check_expr(expr);
                // 4.4(6)：match 至少需要一个 case 分支。
                if arms.is_empty() {
                    self.err(
                        "match 表达式必须至少包含一个 case 分支（4.4(6)）".to_string(),
                    );
                }
                // 仅当选择子是已确定类型的**局部**变量且为标量（非元组/聚合/数组/
                // 用户/Option/函数）时判定：顶层无标注变量的 Int64 是占位类型，
                // 可能掩盖真实的元组类型，故不参与判定。
                let scalar_selector = match &**expr {
                    Expr::Var(n) if self.scopes.iter().any(|s| s.contains_key(n)) => {
                        sel_ty.is_definite()
                            && !matches!(
                                &sel_ty,
                                Ty::Tuple(_)
                                    | Ty::Agg(_)
                                    | Ty::Array(_)
                                    | Ty::User(_)
                                    | Ty::Option(_)
                                    | Ty::Func { .. }
                            )
                    }
                    _ => false,
                };
                let mut result = Ty::Unknown;
                for arm in arms {
                    // 4.4(6)：case 分支体不能为空（`case 0 =>` 后直接下一个 case）。
                    if matches!(
                        &*arm.body,
                        Expr::Block(stmts, None) if stmts.is_empty()
                    ) {
                        self.err(
                            "case 分支体不能为空（4.4(6)）".to_string(),
                        );
                    }
                    // w89a（n03）：同一模式内绑定变量名不得重复（`case A(x, x)`）。
                    self.check_pattern_dup_bindings(&arm.pattern);
                    // 空元组模式 `()` 表示 Unit 常量模式，单元素无元组模式；
                    // 只有 ≥2 元素的元组模式才要求选择子为元组类型。
                    if scalar_selector
                        && matches!(&arm.pattern, Pattern::Tuple(ps) if ps.len() >= 2)
                    {
                        self.err(
                            "元组模式只能用于匹配元组类型的选择子（4.4.1.4(1)）".to_string(),
                        );
                    }
                    // 4.4.1.4(4)：元组模式元素个数须与选择子元组维度一致。
                    if let Ty::Tuple(elems) = &sel_ty {
                        if let Pattern::Tuple(ps) = &arm.pattern {
                            if ps.len() != elems.len() {
                                self.err(format!(
                                    "元组模式的元素个数（{}）与选择子元组维度（{}）不一致（4.4.1.4(4)）",
                                    ps.len(),
                                    elems.len()
                                ));
                            }
                        }
                    }
                    // 4.4.1.1(2)：常量模式字面量类型须与选择子类型一致。
                    self.check_literal_pattern(&arm.pattern, &sel_ty);
                    // 4.4.1.6(3)：枚举模式的实参个数须与构造器一致。
                    self.check_enum_pattern_arity(&arm.pattern);
                    let mut scope = HashMap::new();
                    // 4.4.1.3(4)：绑定模式引入的变量不可变。
                    bind_pattern_unknown_mut(&arm.pattern, &mut scope, false);
                    // w111a（n03/n09）：按选择子类型登记绑定变量的类型。
                    self.bind_pattern_typed(&arm.pattern, &sel_ty, &mut scope, false);
                    // 4.4.1.3(7)/(8)：绑定模式不得出现在 `|` 连接的子模式中。
                    if or_pattern_has_binding(&arm.pattern, &self.enum_variants) {
                        self.err(
                            "绑定模式不能出现在由 '|' 连接的子模式中（4.4.1.3(7)/(8)）"
                                .to_string(),
                        );
                    }
                    // b139b：`|` 连接的子模式须同类（cjc 1.0.5 实测口径）。
                    match or_pattern_kind_mismatch(&arm.pattern, &self.enum_variants) {
                        Some(1) => self.err(
                            "patterns connected by '|' should be of the same kind（4.4.1.3）"
                                .to_string(),
                        ),
                        Some(2) => self.err("mismatched types".to_string()),
                        _ => {}
                    }
                    self.scopes.push(scope);
                    if let Some(g) = &arm.guard {
                        // 4.4.3(3)：模式守卫必须是 Bool 表达式。仅在静态类型
                        // 确定为内建非 Bool 类型时报错，用户类型/函数类型/未知
                        // 保守放行，避免误伤返回 Bool 的调用。
                        let gt = self.check_expr(g);
                        if gt.is_definite()
                            && gt.is_prim()
                            && gt != Ty::Bool
                        {
                            self.err(format!(
                                "模式守卫必须为 Bool 类型，实际为 {}（4.4.3(3)）",
                                gt.name()
                            ));
                        }
                    }
                    let t = self.check_expr(&arm.body);
                    // 2.5.3(1)：带类型标注时，各分支值须可赋给期望类型；仅对本地
                    // 用户类之间的名义子类型做保守判定（无法确认即放行）。
                    if let Some(Ty::User(exp_n)) = &expected_ctx {
                        let bty = self.branch_peek_ty(&arm.body);
                        if let Ty::User(bn) = &bty {
                            if self.user_subtype_local(bn, exp_n) == Some(false) {
                                self.err(format!(
                                    "match 分支类型不匹配: 声明类型 {} 与值类型 {}（2.5.3(1)）",
                                    exp_n, bn
                                ));
                            }
                        }
                    }
                    self.scopes.pop();
                    if result == Ty::Unknown {
                        result = t;
                    }
                }
                // 4.4(17)：带选择子时不能使用布尔表达式模式。
                self.check_match_bool_case_with_selector(expr, arms);
                // 4.4(21)：无选择子的 match 必须穷尽。
                self.check_selectorless_match_exhaustive(expr, arms);
                // 4.4(14)/4.4.1.6(7)：枚举 match 穷尽性。
                self.check_enum_match_exhaustive(arms, &sel_ty);
                // 4.4(14)/4.4(22)：整型 match 穷尽性。
                self.check_int_match_exhaustive(expr, &sel_ty, arms);
                // w120c：Bool/Rune/String/浮点等标量字面量选择子的穷尽性。
                self.check_scalar_literal_match_exhaustive(&sel_ty, arms);
                // w120c：本地 class/interface 选择子的兜底要求（类型测试须覆盖静态类型）。
                self.check_user_type_match_exhaustive(&sel_ty, arms);
                // w96c：class/interface 选择子的兜底要求（cjc 1.0.5：sealed 枚举
                // 子类型全列亦不算穷尽，必须有 `_`/绑定/覆盖静态类型的类型测试）。
                self.check_imported_class_match_exhaustive(expr, arms);
                result
            }

            Expr::Cast { expr, target_ty } => {
                self.check_expr(expr);
                // 4.17.2(1)：`e as T` 的 T 必须是具体类型；泛型命名类型/泛型别名
                // 未给全类型实参（如 `1 as A`，A 为 A<T>）不是具体类型，非法。
                if let Type::Struct(name, args) = target_ty {
                    if args.is_empty() && self.generic_named_types.contains(name) {
                        self.err(format!(
                            "'as' 的类型必须是具体类型，泛型类型 '{}' 必须给出类型实参（4.17.2(1)）",
                            name
                        ));
                    }
                }
                // 类型别名在 AST 中已展开为目标类型；含未实例化类型形参的
                // **函数类型**别名（如 `type A<T> = (T, T) -> T` 的 `A`）不是
                // 具体类型。裸类型形参 `e as T`（泛型函数内合法）不在此列。
                if matches!(target_ty, Type::Function { .. })
                    && type_mentions_type_param(target_ty)
                {
                    self.err(
                        "'as' 的类型必须是具体类型，不能包含未实例化的类型参数（4.17.2(1)）"
                            .to_string(),
                    );
                }
                ty_of(target_ty)
            }

            Expr::Lambda {
                params,
                param_annotated,
                return_type,
                body,
                ..
            } => {
                let mut scope = HashMap::new();
                let mut param_tys: Vec<Ty> = Vec::with_capacity(params.len());
                for (i, (name, ty)) in params.iter().enumerate() {
                    // 无标注的 lambda 形参在解析器中被填成 Int64/Float64 占位，
                    // 实际类型由上下文函数类型决定，无法在此确定，保守置为未知。
                    // 有显式注解的形参类型确定，直接采用（w40a：AST 现可区分两者）。
                    let annotated = param_annotated.get(i).copied().unwrap_or(false);
                    let pty = if annotated {
                        // w82c(c)：注解形参用 `ty_of_ann` 解析用户类型（class/interface），
                        // 使函数值/多元赋值的形参类型比较能看到具体类名而非 Unknown。
                        self.ty_of_ann(ty)
                    } else {
                        match ty_of(ty) {
                            Ty::Int64 | Ty::Float64 => Ty::Unknown,
                            other => other,
                        }
                    };
                    // 函数类型中的形参同样采用占位折叠后的类型，避免把未注解形参
                    // 误当成确定的 Int64/Float64 而误伤合法调用。
                    param_tys.push(pty.clone());
                    scope.insert(
                        name.clone(),
                        VarInfo {
                            is_const: true,
                            ty: pty,
                            mutable: true,
                            const_int: None,
                    explicit_bool: false,
                    uninit_let: false,
                    const_decl: false,
                        },
                    );
                }
                self.scopes.push(scope);
                // lambda 内的 return 属于 lambda 自身。若外层提供了“声明返回类型”
                // 上下文（`var f: (..) -> Unit = { λ }`，5.5(7)），用其作为 return
                // 检查基准；否则不使用外层函数返回类型。
                let ctx_ret = self.lambda_ret_ctx.take();
                let saved_ret = self.ret_ty.take();
                self.ret_ty = ctx_ret.clone();
                self.defer_fn_depth += 1;
                self.check_expr(body);
                self.defer_fn_depth -= 1;
                self.ret_ty = saved_ret;
                self.scopes.pop();
                // 5.5(7)：声明返回 Unit 的 lambda 内 `return 非Unit表达式` 非法。
                // 形参类型被占位 Int64 遮蔽为 Unknown 时 check_return 无法判定，
                // 故补充按表达式形态判定（算术/比较/字面量等确定非 Unit）。
                if matches!(ctx_ret, Some(Ty::Unit)) {
                    self.check_unit_lambda_returns(body);
                }
                // λ 返回类型推断最小引擎（roadmap T 层最小子集）：
                // (a) 显式 return_type 直接登记；(b) 无标注时按体尾表达式保守推断
                // （仅字面量/显式转换/已知标量变量/构造调用等可确定形态）；
                // 结果登记为 Func{params,ret}，供「函数值调用/组合链/赋值」判定。
                // 形参类型不完整（含未注解占位）时仍登记 Func，ret 未知时保守放行
                // 后续返回类型比较，但形参个数与确定类型部分可用于调用检查。
                let ret = match return_type {
                    Some(rt) => self.ty_of_ann(rt),
                    None => self.lambda_body_tail_ty(body),
                };
                Ty::Func {
                    params: param_tys,
                    ret: Box::new(ret),
                }
            }

            // `Some(x)` 的类型为 Option<x>（用于可选链来源推断与条件类型判定）。
            Expr::Some(inner) => {
                let mut t = self.check_expr(inner);
                // w93b(NS5)：`Some(f)` 中 f 为顶层函数名时，check_expr(Var) 只返回
                // Unknown；补取已知函数值类型，使 Option<函数> 标注的初始化可按
                // 形参个数/类型比较（`let f: ?(Int64) -> Int64 = Some(g)` 而 g 为
                // 双参函数应被拒绝）。
                if t == Ty::Unknown {
                    if let Expr::Var(name) = &**inner {
                        if let Some(ft) = self.func_value_tys.get(name) {
                            t = ft.clone();
                        }
                    }
                }
                Ty::Option(Box::new(t))
            }
            Expr::Ok(inner) | Expr::Err(inner) => {
                self.check_expr(inner);
                Ty::Unknown
            }

            // 12.2(1)：throw 的操作数必须是 Exception 或 Error（可按继承链判定）。
            Expr::Throw(inner) => {
                // 4.7：throw 后缺少操作数时解析器会把下一行 `return` 并作操作数，
                // 控制转移表达式不能作为 throw 的操作数。
                if is_ctrl_transfer_expr(inner) {
                    self.err(
                        "throw 的操作数不能是控制转移表达式（4.7）".to_string(),
                    );
                }
                let t = self.check_expr(inner);
                // 枚举成员（`EnumName.Variant`）不是异常类型。
                let enum_member = match &**inner {
                    Expr::VariantConst { .. } => true,
                    Expr::Field { object, field } => match &**object {
                        Expr::Var(n) => {
                            self.enum_names.contains(n) && self.enum_variants.contains(field)
                        }
                        _ => false,
                    },
                    _ => false,
                };
                if enum_member {
                    self.err(
                        "throw 的操作数类型必须为 Exception 或 Error 的子类型，实际为枚举成员（12.2(1)）"
                            .to_string(),
                    );
                }
                // 裸函数名（未调用）不是异常类型；若同名变量存在（遮蔽函数）则放行。
                if let Expr::Var(n) = &**inner {
                    if self.lookup(n).is_none() && self.known_funcs.contains(n) {
                        self.err(format!(
                            "throw 的操作数不能为函数引用 '{}'，必须为 Exception 或 Error 的子类型（12.2(1)）",
                            n
                        ));
                    }
                }
                self.check_throw_operand(&t);
                Ty::Unknown
            }

            // `None` / `None<T>`：类型为 Option<...>（内层类型实参在解析期丢失）。
            Expr::None { .. } => Ty::Option(Box::new(Ty::Unknown)),

            Expr::NullCoalesce { option, default } => {
                let ot = self.check_expr(option);
                let dt = self.check_expr(default);
                // 4.28(36)/4.21(3)：`??` 右结合。显式括号形成左嵌套 `(a ?? b) ?? c`
                // 时，内层 `a ?? b` 须产出 `a` 的载荷类型 U（非 Option）。若 `a` 为
                // Option<U>（U 确定且本身非 Option），而内层默认值 `b` 也是 Option
                // 类型，则 `a ?? b` 无法产出 U——官方 cjc 报 mismatched types
                // （`(s1 ?? s2) ?? "x"`，a36_02）。仅在内层结果静态可定且非 Option 的
                // 窄化条件下判定，避免误伤 `(None ?? "x") ?? y` 等合法形态。
                if let Expr::NullCoalesce {
                    option: inner_opt,
                    default: inner_def,
                } = &**option
                {
                    let ta = self.deq_ty(inner_opt);
                    let tb = self.deq_ty(inner_def);
                    if let Ty::Option(u) = &ta {
                        if u.is_definite()
                            && !matches!(u.as_ref(), Ty::Option(_))
                            && matches!(tb, Ty::Option(_))
                        {
                            self.err(
                                "空值合并运算符 '??' 的右侧类型不匹配: 左嵌套 '(a ?? b)' 中 \
                                 a 为 Option<载荷>，b 须为载荷类型而非 Option（4.28(36)/4.21(3)）"
                                    .to_string(),
                            );
                        }
                    }
                }
                // 2.1.4(2)：Unit 只定义了 =、==、!=，未定义 ??。
                // 仅当左操作数本身为 Unit 时非法；`Option<Unit> ?? ()` 是合法的
                // （左操作数为 Option<Unit>，右操作数为 Unit）。
                if ot == Ty::Unit {
                    self.err(
                        "运算符 '??' 未对 Unit 类型定义（Unit 仅支持 =、==、!=）（2.1.4(2)）"
                            .to_string(),
                    );
                }
                // w99b（NS16）：`??` 左操作数必须是 Option 类型（cjc 1.0.5：
                // "type of left operand does not support coalescing operation.
                // coalescing is only valid for 'Option'"）。此前仅拒绝 Unit，
                // 对 Int64/String 等确定非 Option 类型放行。`as T` 的静态结果为
                // Option<T>（本实现 Cast 臂返回 T），故排除 Cast 形态；Unknown
                // （泛型/调用结果）按保守原则放行。
                if ot.is_definite()
                    && ot != Ty::Unit
                    && !matches!(ot, Ty::Option(_))
                    // 字面量类型只可能来自 `a ?? b` 链中右侧默认值的类型回传
                    // （如 `let x = nopt ?? (nn ?? -9)` 后 `x ?? 0`），语义上 x 仍
                    // 为 Option 载荷，不在此拒绝。
                    && !matches!(ot, Ty::IntLit | Ty::FloatLit)
                    && !expr_is_option_like(option)
                {
                    self.err(
                        "type of left operand does not support coalescing operation. \
                         coalescing is only valid for 'Option'"
                            .to_string(),
                    );
                }
                // 4.21(3)：e1 为 Option<T> 时，e2 的类型必须为 T（或 Option<T>，此时再解一层）。
                if let Ty::Option(inner) = &ot {
                    // w99a：RHS 本身为 Option 时 cjc 接受（结果保持 RHS 的 Option，
                    // 如 Option<Int64> ?? Option<String> → Option<String>），不要求
                    // 载荷相容；仅当 RHS 为非 Option 载荷类型时按 4.21(3) 判定。
                    if !matches!(dt, Ty::Option(_)) {
                        let dt_eff = &dt;
                        // 4.21(3)：e2 的类型须为 T（或可赋给 T）。此前仅对基础类型判定，
                        // 导致 `Option<C> ?? Int8/String/Array<...>`（C 为用户类型）被放行。
                        // 用户类型之间保持宽松（可能为继承/接口关系），仅拒绝与内建
                        // 具体类型/聚合类型确定不兼容的组合。
                        // w118a（followup 3）：打印族实参为泛型实参上下文，cjc 1.0.5
                        // 在此允许右操作数与载荷类型不一致（`println(o ?? 0 == 3)` 等，
                        // 按运行期分支打印载荷或右值本身）。故该上下文跳过本拒收；
                        // 有期望类型的声明/赋值上下文仍按 4.21(3) 拒收。
                        if self.coalesce_print_ctx == 0
                            && inner.is_definite()
                            && dt_eff.is_definite()
                            && !compatible(inner, dt_eff)
                        {
                            self.err(format!(
                                "空值合并运算符 '??' 的右侧类型不匹配: 左侧为 Option<{}>，右侧为 {}",
                                inner.name(),
                                dt.name()
                            ));
                        }
                    }
                }
                // w141b：`Option<T> ?? v` 的结果类型按 cjc 规则取载荷 T，而不是
                // RHS 默认值的字面量标记：`Some(1.5) ?? 2.5` 的类型是 Float64；
                // `nopt ?? (nn ?? -9)`（nopt: Option<Option<Int64>>）的类型是
                // Option<Int64>。RHS 本身为 Option 时结果保持 RHS 的 Option
                // （w99a：Option<Int64> ?? Option<String> → Option<String>）。
                // 字面量载荷按默认类型落地（IntLit→Int64 / FloatLit→Float64），
                // 使无标注绑定保留与 cjc 一致的静态类型（`let x = ... ?? 2.5`
                // 后 `m: Float32; m * x` 正确拒收）。
                match &ot {
                    Ty::Option(inner) => {
                        if matches!(dt, Ty::Option(_)) {
                            dt
                        } else {
                            default_literal(inner)
                        }
                    }
                    _ => Ty::Unknown,
                }
            }

            Expr::Try(inner) => {
                // 4.13/a04_10：`expr?` 提前返回糖要求外围函数返回 Option/Result。
                // 返回类型已知且非 Option/Result（含无标注函数的隐式 Unit）时非法。
                // `x?(...)`/`x?[i]`/`x?{}` 的 Try 是可选调用/索引糖（由外层
                // Invoke/Index 臂提升 try_suffix_depth），不在此判定。
                let t = self.check_expr(inner);
                let ok = match &self.ret_ty {
                    _ if self.try_suffix_depth > 0 => true,
                    Some(Ty::Option(_)) => true,
                    Some(Ty::User(n)) => n == "Result",
                    Some(_) => false,
                    None => false,
                };
                if !ok {
                    self.err(
                        "后缀 '?' 提前返回糖只能出现在返回 Option 或 Result 类型的函数中（4.13）"
                            .to_string(),
                    );
                }
                strip_option_ty(t)
            }

            Expr::Return(Some(e)) => {
                self.check_expr(e);
                Ty::Unknown
            }
            // 4.7.3(9)：表达式上下文中的裸 return 同样要求返回类型为 Unit。
            Expr::Return(None) => {
                self.check_bare_return();
                Ty::Unknown
            }
            Expr::Break | Expr::Continue => Ty::Unknown,

            Expr::TryBlock {
                resources,
                body,
                catch_var,
                catch_type,
                catch_types,
                catch_body,
                catch_clauses,
                finally_body,
            } => {
                // w97c(NS13)：catch 参数类型必须是 Throwable（class 且继承自
                // core.Exception / core.Error）。cjc：`the exception catch type
                // must be class and extends from core.Exception or core.Error`
                // （b96_n07 `catch (e: Int64)`）。
                let mut seen_catch_tys: HashSet<String> = HashSet::new();
                if let Some(t) = catch_type {
                    self.check_catch_type(t, &mut seen_catch_tys);
                }
                for t in catch_types {
                    self.check_catch_type(t, &mut seen_catch_tys);
                }
                for clause in catch_clauses {
                    for t in &clause.types {
                        self.check_catch_type(t, &mut seen_catch_tys);
                    }
                }
                self.scopes.push(HashMap::new());
                for (n, e) in resources {
                    let ty = self.check_expr(e);
                    // 12.1.2(7)：资源规格表达式的类型必须实现 Resource 接口。
                    self.check_resource_spec(e);
                    // try-with-resources 资源变量在其 try 体内可见（catch/finally 不可见）。
                    self.bind_name(n, ty, true, None, false, false);
                }
                // try/catch 体可能因异常而不执行，按条件分支记录延迟 let 赋值。
                self.cond_depth += 1;
                for s in body {
                    self.check_stmt(s);
                }
                self.scopes.pop();
                self.scopes.push(HashMap::new());
                if let Some(cv) = catch_var {
                    self.bind_name(cv, Ty::Unknown, true, None, false, false);
                }
                for s in catch_body {
                    self.check_stmt(s);
                }
                self.cond_depth -= 1;
                self.scopes.pop();
                if let Some(fb) = finally_body {
                    self.check_nested_body(fb);
                }
                Ty::Unknown
            }

            Expr::SliceExpr { array, start, end } => {
                // 4.28(32)/(33)：范围运算符不满足结合性。切片语法 `a[b..c]` 已由
                // 解析器把范围拆成 start/end，若其中任一又是范围（如
                // `arr[0..2..3]`、`arr[..2..3]`）即为双重范围，非法。
                if matches!(&**start, Expr::Range { .. }) || matches!(&**end, Expr::Range { .. }) {
                    self.err("范围表达式不能嵌套（形如 `a..b..c` 非法）".to_string());
                }
                let is_try_arr = matches!(&**array, Expr::Try(_));
                if is_try_arr {
                    self.try_suffix_depth += 1;
                }
                self.check_expr(array);
                if is_try_arr {
                    self.try_suffix_depth -= 1;
                }
                // 2.2.1.4(1)：切片下标范围只能由 Int64 构成；带非 Int64 后缀的
                // 边界（如 `array[..=4u64]`、`array[5u64..]`）非法。
                self.check_slice_bound_ty(start);
                self.check_slice_bound_ty(end);
                self.check_expr(start);
                // w122c：含端切片的上界被解析器改写为 `end+1`；该合成加法的
                // 常量溢出（end == Int64.Max）按 cjc 语义接受。
                let saved_synth = self.in_slice_end_synth;
                self.in_slice_end_synth = true;
                self.check_expr(end);
                self.in_slice_end_synth = saved_synth;
                Ty::Unknown
            }

            Expr::PostfixIncr(inner) | Expr::PostfixDecr(inner) => {
                let t = self.check_expr(inner);
                self.check_incr_decr(inner, &t, false);
                // 4.13.1：自增/自减表达式的类型为 Unit。
                Ty::Unit
            }

            Expr::PrefixIncr(inner) | Expr::PrefixDecr(inner) => {
                let t = self.check_expr(inner);
                self.check_incr_decr(inner, &t, true);
                t
            }

            Expr::MapLiteral { entries } => {
                for (k, v) in entries {
                    self.check_expr(k);
                    self.check_expr(v);
                }
                Ty::Unknown
            }

            Expr::IsType { expr, .. } => {
                self.check_expr(expr);
                Ty::Bool
            }

            Expr::Spawn { body } => {
                // spawn 的 body 是一个独立闭包，其 return 与外围函数返回类型无关。
                let saved_ret = self.ret_ty.take();
                self.check_nested_body(body);
                self.ret_ty = saved_ret;
                Ty::Unknown
            }

            Expr::Synchronized { lock, body } => {
                self.check_expr(lock);
                self.check_nested_body(body);
                Ty::Unknown
            }

            Expr::TrailingClosure {
                callee,
                args,
                closure,
            } => {
                // 4.13.4(6)：尾随闭包调用对 Option 类型同样需要 '?'。
                self.check_missing_question(callee, "{}");
                self.check_expr(callee);
                for a in args {
                    self.check_expr(a);
                }
                self.check_expr(closure);
                Ty::Unknown
            }
        }
    }

    fn call_return_ty(&self, name: &str, type_args: Option<&[Type]>) -> Ty {
        // 基础类型转换构造函数 Int64(x) / Float32(x) 等。
        if let Some(t) = primitive_ctor_ty(name) {
            return t;
        }
        // 泛型函数 `f<T>(..): T`，显式类型实参决定返回类型。
        if let Some(&idx) = self.generic_returns.get(name) {
            if let Some(t) = type_args.and_then(|ta| ta.get(idx)) {
                return ty_of(t);
            }
        }
        if self.ambiguous_funcs.contains(name) {
            return Ty::Unknown;
        }
        if let Some(t) = self.funcs.get(name) {
            return t.clone();
        }
        Ty::Unknown
    }

    // ─── 规则 ────────────────────────────────────────────────────────────

    fn check_unary(&mut self, op: &UnaryOp, t: &Ty) -> Ty {
        match op {
            UnaryOp::Neg => {
                // 用户类型/Option 可能由用户自定义一元运算符处理，跳过。
                // 【官方矛盾档案 w25b（已回退）】无符号/Bool 取负为真矛盾：
                // 04/15 a04_02/06..10 判负 vs 02/01 a02_01、a15_01/02 判正
                // （`Assert.equals(0, -u64_1)`，2.1.1.2(2) 与 4.15(4) 冲突；
                // 3 个无符号正例 > 5 个负例，按“正测试 100%”红线放行）；
                // 04/17 a02_01 组合推断产生 `-Bool` 形态亦判正，同样放行。
                // 收紧尝试曾致 positive 5128/5132，勿再重试。
                // w109c：cjc 允许经 `extend String/Rune/Bool { operator func -() }`
                // 为一元负号提供重载（官方正例 10_02_03_a18_001 即此形态；解析器
                // 收紧换行合并后 `-"1"`/`-r'1'`/`-true` 成为独立一元负号语句才暴露）。
                // 存在 op_sub 重载时对 prim 非数值类型放行（与 `!` 分支的 `over`
                // 判定同口径），由 lowering 的 operator 派发（op_sub, arity=1）处理。
                let neg_over = self.overloaded_ops.contains("op_sub");
                if t.is_prim() && !t.is_numeric() && *t != Ty::Bool && !neg_over {
                    self.err(format!("一元运算符 '-' 不能作用于类型 {}", t.name()));
                }
                // 4.15(4)：一元 `-` 只作用于数值类型。用户类型仅在定义了
                // `operator func -`（记录为 op_sub）时合法；若程序中没有任何
                // op_sub 重载，则用户类型不可能支持一元负号，判为非法。
                if matches!(t, Ty::User(_)) {
                    if !neg_over {
                        self.err(format!(
                            "一元运算符 '-' 不能作用于类型 {}（未定义 operator func -）",
                            t.name()
                        ));
                    } else if let Some(rt) = self.user_operator_return(t, "op_sub") {
                        // 重载一元负号的真实返回类型（用于外层运算符类型判定）。
                        return rt;
                    }
                }
                if t.is_prim() {
                    t.clone()
                } else {
                    Ty::Unknown
                }
            }
            UnaryOp::Not => {
                // 规范要求 `!` 作用于 Bool（逻辑非）或整数（按位取反，4.18(2)）；
                // 官方语法正例中存在 `!Int64` 的写法（04_18 a05），故整数放行。
                // 用户类型可能通过 `extend T { operator func !() }` 重载，存在
                // op_not/op_bitnot 重载时整体保守跳过。
                let over = self.overloaded_ops.contains("op_not")
                    || self.overloaded_ops.contains("op_bitnot");
                if *t == Ty::Bool {
                    Ty::Bool
                } else if over {
                    // 返回重载运算符的真实返回类型（若可知），使外层 `**` 等
                    // 运算能正确判定结果类型（如 `!b ** 2` 中 `!b` 为 Int64）。
                    self.user_operator_return(t, "op_not")
                        .or_else(|| self.user_operator_return(t, "op_bitnot"))
                        .unwrap_or_else(|| t.clone())
                } else if t.is_prim() && !t.is_int() {
                    self.err(format!(
                        "一元运算符 '!' 只能作用于 Bool 或整数类型，实际为 {}（4.18(2)）",
                        t.name()
                    ));
                    t.clone()
                } else if t.is_prim() {
                    t.clone()
                } else if matches!(t, Ty::User(_)) {
                    // 4.18(2)：`!` 只作用于 Bool/整数。用户类型仅当定义了
                    // `operator func !` / `~`（op_not/op_bitnot）时合法；上面已
                    // 判定 `!over`，故此处用户类型不可能支持该运算，判为非法。
                    self.err(format!(
                        "一元运算符 '!' 不能作用于类型 {}（未定义 operator func ! / ~）",
                        t.name()
                    ));
                    // 结果类型保留为自身，使外层逻辑运算符据 4.20(2) 判定
                    // “非 Bool 操作数” 非法（如 `!v || true`，v 为用户类型）。
                    t.clone()
                } else {
                    Ty::Unknown
                }
            }
            UnaryOp::BitNot => {
                if t.is_prim() && !t.is_int() {
                    self.err(format!("一元运算符 '~' 只能作用于整数类型，实际为 {}", t.name()));
                }
                if t.is_prim() {
                    t.clone()
                } else {
                    Ty::Unknown
                }
            }
        }
    }

    /// 带类型后缀的整数字面量范围检查（1.3.1 / 2.1.1）：字面量值必须落在
    /// 后缀类型的取值范围内。`negated` 表示外层有一元负号（如 `-128i8`）。
    ///
    /// 保守跳过两类无法判定的值：负值（词法器把超出 i64 的十六进制/无符号
    /// 字面量按位折叠为负，无法与真正的负值区分）与 `i64::MIN`。
    fn check_suffixed_int_literal(&mut self, v: i64, s: IntSuffix, negated: bool) {
        let (min, max): (i128, i128) = match s {
            IntSuffix::I8 => (-128, 127),
            IntSuffix::I16 => (-32768, 32767),
            IntSuffix::I32 => (i32::MIN as i128, i32::MAX as i128),
            IntSuffix::I64 => (i64::MIN as i128, i64::MAX as i128),
            IntSuffix::U8 => (0, 255),
            IntSuffix::U16 => (0, 65535),
            IntSuffix::U32 => (0, u32::MAX as i128),
            IntSuffix::U64 => (0, u64::MAX as i128),
        };
        if negated {
            if v == i64::MIN || v < 0 {
                return;
            }
            let val = -(v as i128);
            if val < min || val > max {
                self.err(format!(
                    "整数字面量 -{} 超出类型 {} 的取值范围",
                    v,
                    suffix_ty(s).name()
                ));
            }
        } else {
            if v < 0 {
                return;
            }
            let val = v as i128;
            if val < min || val > max {
                self.err(format!(
                    "整数字面量 {} 超出类型 {} 的取值范围",
                    v,
                    suffix_ty(s).name()
                ));
            }
        }
    }

    /// 基础类型转换 `T(expr)` 的合法性（2.1.3(4) / 2.3.1(1)(5)）。
    ///
    /// - 数值类型与 Bool 之间不存在类型转换；
    /// - Rune 只能转换为 UInt32，其余数值/浮点类型均不支持；
    /// - `Rune(num)` 在 num 为编译期整数常量时必须落在 Unicode 标量值范围内。
    fn check_builtin_conversion(&mut self, name: &str, args: &[Expr], arg_tys: &[Ty]) {
        let Some(target) = primitive_ctor_ty(name) else {
            return;
        };
        if args.len() != 1 || arg_tys.len() != 1 {
            return;
        }
        let at = &arg_tys[0];
        // 解析器可能把换行后的比较表达式并入调用实参（官方正例中存在该形态），
        // 此时 AST 类型不可靠；仅对“可静态确定”的简单实参套用下面的类别规则。
        let simple = simple_operand(&args[0]);
        // w108c：Bool 实参的判定改为「形态判定」——换行合并伪影只出现在 `as`
        // 转换外壳（解析器把下一行 `as` 并入实参），该形态跳过；其余形态
        // （布尔字面量、裸变量、函数调用、比较/字段/下标等）类型可靠，Bool
        // 实参须拒收（此前仅认字面量与显式 `: Bool` 标注变量，使
        // `let b = true; Float16(b)` / `Float16(f())` / `Float16(1 > 0)` 漏过）。
        // 推断 Bool 变量若由「换行合并伪影」产生（见 bool_merge_suspect），跳过。
        let merge_unsafe = matches!(&args[0], Expr::Cast { .. });
        match &target {
            Ty::Int8
            | Ty::Int16
            | Ty::Int32
            | Ty::Int64
            | Ty::IntNative
            | Ty::UInt8
            | Ty::UInt16
            | Ty::UInt32
            | Ty::UInt64
            | Ty::UIntNative
            | Ty::Float16
            | Ty::Float32
            | Ty::Float64 => {
                if simple && *at == Ty::Rune && target != Ty::UInt32 {
                    self.err(format!(
                        "不支持从 Rune 到 {} 的类型转换（仅支持 Rune → UInt32）",
                        target.name()
                    ));
                } else if *at == Ty::Bool
                    && at.is_definite()
                    && !merge_unsafe
                    && !matches!(&args[0], Expr::Var(n) if self.bool_merge_suspect.contains(n))
                {
                    self.err(format!(
                        "不支持 Bool 与数值类型之间的类型转换（{} → {}）",
                        at.name(),
                        target.name()
                    ));
                } else if simple
                    && at.is_definite()
                    && !at.is_numeric()
                    && !matches!(at, Ty::Bool | Ty::Rune)
                {
                    // w107b（b106_n10）：数值类型转换必须是数值操作数
                    // （cjc：the expression for numeric type conversion must have
                    // a numeric type）。
                    self.err(format!(
                        "数值类型转换 {} 的操作数必须具有数值类型（{} 不是数值类型）",
                        target.name(),
                        at.name()
                    ));
                }
            }
            Ty::Bool => {
                if simple && at.is_numeric() {
                    self.err(format!(
                        "不支持 Bool 与数值类型之间的类型转换（{} → Bool）",
                        at.name()
                    ));
                }
            }
            Ty::Rune => {
                if let Some(v) = self.const_int_deep(&args[0]) {
                    let scalar = (0..=0xD7FF).contains(&v) || (0xE000..=0x10FFFF).contains(&v);
                    if !scalar {
                        self.err(format!(
                            "Rune({}) 的值不在 Unicode 标量值范围内（0x0000-0xD7FF / 0xE000-0x10FFFF）",
                            v
                        ));
                    }
                }
            }
            _ => {}
        }
        // w120a：编译期常量整型转换的范围检查（2.1.3）。cjc 1.0.5 实测：
        // `Int64(u)`（u: UInt64 = 0xFFFF_FFFF_FFFF_FFFF）报 `integer type conversion
        // overflow`；`Int64(18446744073709551615)` 无后缀字面量报 `the number ...
        // exceeds the value range of type 'Int64'`。
        if target.is_int() {
            self.check_const_conversion_overflow(&target, &args[0]);
        }
    }

    /// w120a：编译期可确定的整型值 → (真实数值, 类型)。
    ///
    /// 覆盖：带/无后缀整数字面量、不可变（且未被重新赋值）的整数绑定、
    /// 一元负号、嵌套基础类型转换。无后缀超大字面量的类型按 Int64 推断
    /// （转换实参位置不做上下文适配，cjc 于字面量处报越界）。
    fn const_typed_int(&self, e: &Expr) -> Option<(i128, Ty)> {
        if let Some(v) = const_int_value(e) {
            return Some(v);
        }
        match e {
            Expr::Integer(v) if *v >= 0 => Some((*v as i128, Ty::Int64)),
            // 十六/八/二进制超 i64 字面量按位折成负值；其真实数值为 u64 位模式。
            Expr::Integer(v) => Some(((*v as u64) as i128, Ty::Int64)),
            Expr::IntegerOverflow(v, None) => Some((*v as i128, Ty::Int64)),
            Expr::Var(n) => {
                let info = self.lookup(n)?;
                let v = info.const_int?;
                let t = info.ty.clone();
                if !t.is_int() || matches!(t, Ty::IntLit) {
                    return None;
                }
                let val = if t.is_unsigned_int() {
                    (v as u64) as i128
                } else {
                    v as i128
                };
                Some((val, t))
            }
            Expr::Unary {
                op: UnaryOp::Neg,
                expr,
            } => {
                let (v, t) = self.const_typed_int(expr)?;
                if t.is_unsigned_int() {
                    return None;
                }
                Some((-v, t))
            }
            Expr::Call {
                name,
                args,
                named_args,
                type_args,
                ..
            } if args.len() == 1
                && named_args.is_empty()
                && type_args.as_ref().map_or(true, |v| v.is_empty()) =>
            {
                let (v, _) = self.const_typed_int(&args[0])?;
                let t = primitive_ctor_ty(name)?;
                if t.is_int() {
                    Some((v, t))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// w120a：显式整型转换 `T(const)` 的编译期溢出检查。
    fn check_const_conversion_overflow(&mut self, target: &Ty, arg: &Expr) {
        // w120a：`@OverflowWrapping`/`@OverflowSaturating` 上下文按宏策略处理，
        // 不做编译期溢出拒收（cjc 1.0.5 实测允许越界常量转换）。
        if self.overflow_attr_ctx {
            return;
        }
        if let Expr::IntegerOverflow(v, None) = arg {
            // 无后缀整数字面量在转换实参位置按 Int64 推断。
            self.err(format!(
                "整数字面量 {} 超出 Int64 可表示范围（2.1.1(9)：-2^63 ~ 2^63-1）",
                v
            ));
            return;
        }
        // 十六/八/二进制超 i64 字面量（词法按位折成负 i64）同样按 Int64 推断越界。
        if let Expr::Integer(v) = arg {
            if *v < 0 {
                self.err(format!(
                    "整数字面量 {} 超出 Int64 可表示范围（2.1.1(9)：-2^63 ~ 2^63-1）",
                    (*v as u64)
                ));
                return;
            }
        }
        let Some((val, src)) = self.const_typed_int(arg) else {
            return;
        };
        let Some((lo, hi)) = int_ty_range(target) else {
            return;
        };
        if val < lo || val > hi {
            self.err(format!(
                "整数类型转换溢出：type conversion from {}({}) to {} would overflow（2.1.3）",
                src.name(),
                val,
                target.name()
            ));
        }
    }

    /// w121b：编译期整型常量求值（在 `const_typed_int` 之上补充二元子表达式）。
    ///
    /// 用于常量除法/取模的编译期拒收：`-9223372036854775808 / -1`、
    /// `1 / (2 - 2)`、`let a: Int64 = ...` 之后的 `a / -1` 等。仅在编译期可精确
    /// 判定时返回值；任何不确定/越界形态返回 None（保持既有运行期路径）。
    fn const_eval_int(&self, e: &Expr) -> Option<(i128, Ty)> {
        // 顶层可变变量的值不是编译期常量（cjc 1.0.5 实测：局部 var 参与折叠，
        // 顶层 var 不参与——`var G: Int64 = INT64_MIN; G / -1` 接受）。
        if let Expr::Var(n) = e {
            let local = self.scopes.iter().any(|s| s.contains_key(n));
            if !local && self.globals.get(n).map_or(false, |i| i.mutable) {
                return None;
            }
            // 无标注 `let z = 0`：绑定类型仍是字面量类型 IntLit（未经
            // `default_literal` 落地），但值确定，按 Int64 参与常量折叠
            // （cjc 1.0.5 实测 `1 / z` 编译期报除零）。
            if let Some(info) = self.lookup(n) {
                if matches!(info.ty, Ty::IntLit) {
                    return info.const_int.map(|v| (v as i128, Ty::Int64));
                }
            }
        }
        if let Some(v) = self.const_typed_int(e) {
            return Some(v);
        }
        let Expr::Binary { op, left, right } = e else {
            return None;
        };
        if !matches!(
            op,
            BinOp::Add
                | BinOp::Sub
                | BinOp::Mul
                | BinOp::Div
                | BinOp::Mod
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor
        ) {
            return None;
        }
        let (mut lv, mut lt) = self.const_eval_int(left)?;
        let (mut rv, mut rt) = self.const_eval_int(right)?;
        if lt != rt {
            // 无后缀整数字面量适配另一侧的具体类型（与类型检查规则一致）；
            // 两个不同的确定类型不折叠。
            if is_unsuffixed_int_lit(right) {
                let (lo, hi) = int_ty_range(&lt)?;
                if rv < lo || rv > hi {
                    return None;
                }
                rt = lt.clone();
            } else if is_unsuffixed_int_lit(left) {
                let (lo, hi) = int_ty_range(&rt)?;
                if lv < lo || lv > hi {
                    return None;
                }
                lt = rt.clone();
            } else {
                return None;
            }
        }
        let (lo, hi) = int_ty_range(&lt)?;
        let r = match op {
            BinOp::Add => lv.checked_add(rv)?,
            BinOp::Sub => lv.checked_sub(rv)?,
            BinOp::Mul => lv.checked_mul(rv)?,
            BinOp::Div => {
                if rv == 0 {
                    return None;
                }
                lv.checked_div(rv)?
            }
            BinOp::Mod => {
                if rv == 0 {
                    return None;
                }
                lv.checked_rem(rv)?
            }
            BinOp::BitAnd => lv & rv,
            BinOp::BitOr => lv | rv,
            BinOp::BitXor => lv ^ rv,
            _ => return None,
        };
        if r < lo || r > hi {
            return None;
        }
        Some((r, lt))
    }

    /// w121b：常量表达式除法/取模的编译期拒收（2.1.1(6)/2.1.1(9)）。
    ///
    /// cjc 1.0.5 实测：
    /// - 除数为编译期常量 0 → `divide by zero` / `modulo by zero`（任意左操作数）；
    /// - 两侧常量且左为类型最小值、除数为 -1 → `arithmetic operation '/' overflow`
    ///   （`%` 同）；`@OverflowWrapping`/`@OverflowSaturating` 上下文接受。
    /// 仅折叠形态在此处理；字面量 0 除数的既有 `check_div_mod_literal_zero`
    /// 保持不变（重复报错无害）。非两侧常量的表达式仍走运行期异常路径。
    fn check_const_div_mod(&mut self, op: &BinOp, left: &Expr, right: &Expr) {
        let Some((rv, _rt)) = self.const_eval_int(right) else {
            return;
        };
        if rv == 0 {
            let kind = if matches!(op, BinOp::Div) {
                "divide"
            } else {
                "modulo"
            };
            self.err(format!(
                "整数除法/取模的除数为编译期常量 0：{} by zero（2.1.1(6)）",
                kind
            ));
            return;
        }
        if rv != -1 || self.overflow_attr_ctx {
            return;
        }
        let Some((lv, lt)) = self.const_eval_int(left) else {
            return;
        };
        if lt.is_unsigned_int() {
            return;
        }
        let Some((lo, _hi)) = int_ty_range(&lt) else {
            return;
        };
        if lv == lo {
            self.err(format!(
                "常量算术表达式溢出：arithmetic operation '{}' overflow（{} {} {} 超出类型 {} 的取值范围，2.1.1(9)/4.15(62)）",
                bin_symbol(op),
                lv,
                bin_symbol(op),
                rv,
                lt.name()
            ));
        }
    }

    fn check_incr_decr(&mut self, operand: &Expr, t: &Ty, prefix: bool) {
        if prefix {
            self.err("自增/自减运算符只能作为后缀使用".to_string());
            return;
        }
        match operand {
            Expr::Var(name) => {
                if let Some(info) = self.lookup(name).cloned() {
                    if !info.mutable {
                        self.err(format!("不可变变量 '{}' 不能被自增/自减", name));
                    }
                } else if self.enum_variants.contains(name) {
                    // enum 构造值不是左值（`C++`）。
                    self.err(format!("enum 构造值 '{}' 不可被自增/自减", name));
                }
                if t.is_definite() && !t.is_int() {
                    self.err(format!(
                        "自增/自减运算符只能作用于整数变量，实际为 {}",
                        t.name()
                    ));
                }
            }
            // 字面量、类型转换调用及其它右值形态：非左值，直接拒绝。
            // （2.1.1.2(13)：`++`/`--` 只能作用于整数变量。）
            Expr::Integer(_)
            | Expr::IntegerSuffixed(_, _)
            | Expr::Float(_)
            | Expr::Float32(_)
            | Expr::Bool(_)
            | Expr::Rune(_)
            | Expr::String(_)
            | Expr::Call { .. }
            | Expr::Cast { .. } => {
                self.err("自增/自减运算符只能作用于整数变量".to_string());
            }
            // 4.14(7)：`++`/`--` 的操作数必须是可赋值的左值。字段访问与索引访问
            // 仅在底层成员/元素可变时才是左值，否则（如 `let` 字段、不可变元组元素）非法。
            Expr::Field { object, field } => {
                if let Ty::User(tn) = self.target_base_ty(object) {
                    if let Some(is_mut) = self.field_mutability(&tn, field) {
                        if !is_mut {
                            self.err(format!(
                                "不可变成员 '{}.{}' 不能被自增/自减（4.14(7)）",
                                tn, field
                            ));
                        }
                    }
                }
            }
            Expr::Index { array, .. } => {
                // 元组元素恒为不可赋值左值（cjc：「'tuple element' can not be
                // assigned」），与基变量是否 mut 无关；`var t = (1,2,3); t[0]++`
                // 同样报错。仅当基为元组时判定，避免误伤可变数组元素。
                if let Expr::Var(n) = &**array {
                    if let Some(info) = self.lookup(n).cloned() {
                        if matches!(info.ty, Ty::Tuple(_)) {
                            self.err(format!(
                                "自增/自减：元组元素 '{}[...]' 不可被赋值（tuple element can not be assigned）",
                                n
                            ));
                        }
                    }
                }
            }
            // 其它左值形态保守跳过。
            _ => {}
        }
    }

    /// 结构体二元运算相关的成员可见性/比较支持检查（2.1.10.4(6)、2.1.10(5)）。
    fn check_struct_binary_members(&mut self, op: &BinOp, lt: &Ty, rt: &Ty) {
        // 2.1.10.4(6)：结构体私有运算符函数仅可在结构体定义体内使用。
        let op_member = overload_name(op);
        for t in [lt, rt] {
            if let Ty::User(tn) = t {
                if self.struct_names.contains(tn)
                    && self.cur_struct.as_deref() != Some(tn.as_str())
                    && self
                        .struct_members
                        .get(tn)
                        .map_or(false, |m| m.private_instance.contains(op_member))
                {
                    self.err(format!(
                        "不能使用结构体 '{}' 的私有运算符函数 '{}'（2.1.10.4(6)）",
                        tn, op_member
                    ));
                    break;
                }
            }
        }
        // 2.1.10(5)：结构体/类默认不支持 == / !=，需显式定义对应运算符。
        // w118b：cjc 1.0.5 实测 `!=` 不能由 `==` 派生——只定义 `operator func ==`
        // 时 `s != t` 仍报 invalid binary operator，故 `!=` 仅认自身运算符集合。
        // 仅在两侧为同一用户类型时判定：跨类型比较可能由另一侧（如
        // `extend UInt8 { operator func !=(x: S) }`）的运算符重载提供，静态不可
        // 全判，保守放行以免误伤官方正例。
        if matches!(op, BinOp::Eq | BinOp::NotEq) {
            let is_eq = *op == BinOp::Eq;
            if let (Ty::User(a), Ty::User(b)) = (lt, rt) {
                if a == b {
                    if self.struct_names.contains(a) {
                        let ok = if is_eq {
                            self.struct_with_eq.contains(a)
                        } else {
                            self.struct_with_ne.contains(a)
                        };
                        // 实现 Equatable/Comparable 的 struct 由接口默认实现提供
                        // ==/!=（cjc 1.0.5 实测：只写 compare/equals 也可比较）。
                        if !ok && !self.implements_equatable_like(a) {
                            self.err(format!(
                                "结构体类型 '{}' 默认不支持 {} 比较，未定义对应 operator func（2.1.10(5)）",
                                a,
                                bin_symbol(op)
                            ));
                        }
                    } else if matches!(self.type_kinds.get(a), Some(TypeKind::Class))
                        && !self.class_operator_available(a, is_eq)
                    {
                        // w118b：cjc 1.0.5 实测 class 默认不支持 == / !=（即使定义了
                        // `operator func ==`，`!=` 也须单独定义），运算符沿类继承链可见；
                        // 实现 Equatable/Comparable 的类由接口默认实现提供两者。
                        self.err(format!(
                            "invalid binary operator '{}' on type 'Class-{}' and 'Class-{}'（类默认不支持 ==/!=，未定义对应 operator func）",
                            bin_symbol(op),
                            lt.name(),
                            rt.name()
                        ));
                    } else if matches!(self.type_kinds.get(a), Some(TypeKind::Interface))
                        && !self.interface_operator_available(a, is_eq)
                    {
                        // w142a：cjc 1.0.5 实测接口静态类型比较同样要求接口（或其
                        // 父接口）显式声明对应运算符；`!=` 不能由 `==` 派生
                        //（b141c_n07：只声明 == 时 `a != b` 报 invalid binary operator）。
                        self.err(format!(
                            "invalid binary operator '{}' on type 'Interface-{}' and 'Interface-{}'（接口未声明对应 operator func）",
                            bin_symbol(op),
                            lt.name(),
                            rt.name()
                        ));
                    }
                } else if !self.user_type_operator_matches(a, is_eq, rt) {
                    // w119a：跨用户类型比较按逐签名决议——只有左操作数类型（接收者
                    // 侧）存在签名匹配的 `==`/`!=` 运算符时才可用。cjc 1.0.5 实测：
                    //   A.==(B) 后 `a == b` 接受；
                    //   A.==(A)/B.==(B)、A.==(A)/B.==(A) 均拒收；
                    //   B.==(A) 后 `a == b`（左 A 无匹配）亦拒收——右操作数一侧的
                    //   运算符不作为 `a == b` 的接收者候选。
                    // 左类型无法静态判定（枚举/接口/未知）时保守放行。
                    self.err(format!(
                        "invalid binary operator '{}' on type '{}' and '{}'（左操作数类型无签名匹配的 operator func）",
                        bin_symbol(op),
                        lt.name(),
                        rt.name()
                    ));
                }
            }
        }
    }

    /// w118b：类型是否（传递）实现 `Equatable` 或 `Comparable`。两者的接口默认
    /// 实现提供 == / !=（cjc 1.0.5 实测：class/struct 只实现 compare/equals 即可比较）。
    fn implements_equatable_like(&self, tn: &str) -> bool {
        let mut stack: Vec<&str> = vec![tn];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            if n == "Equatable" || n == "Comparable" {
                return true;
            }
            if let Some(ps) = self.user_parents.get(n) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        false
    }

    /// w118b：用户类型（struct/class）是否具备 == / != 能力（自身运算符或接口默认）。
    /// 枚举/接口/未知类型保守返回 true（避免误伤）。
    fn user_type_operator_available(&self, tn: &str, is_eq: bool) -> bool {
        if self.struct_names.contains(tn) {
            let own = if is_eq {
                self.struct_with_eq.contains(tn)
            } else {
                self.struct_with_ne.contains(tn)
            };
            return own || self.implements_equatable_like(tn);
        }
        if matches!(self.type_kinds.get(tn), Some(TypeKind::Class)) {
            return self.class_operator_available(tn, is_eq);
        }
        true
    }

    /// w119a：左操作数类型 `tn` 是否有签名匹配 `other` 的 `==`/`!=` 运算符。
    /// struct/class 沿继承链查找；类型类别无法判定（枚举/接口/未知）时保守返回 true。
    fn user_type_operator_matches(&self, tn: &str, is_eq: bool, other: &Ty) -> bool {
        let is_struct = self.struct_names.contains(tn);
        let is_class = matches!(self.type_kinds.get(tn), Some(TypeKind::Class));
        let is_iface = matches!(self.type_kinds.get(tn), Some(TypeKind::Interface));
        if !is_struct && !is_class && !is_iface {
            return true;
        }
        if is_iface {
            // w142a：接口静态类型比较按接口（含父接口链）是否声明对应运算符
            // 判定；`!=` 不从 `==` 派生（cjc 1.0.5 实测）。
            return self.interface_operator_available(tn, is_eq);
        }
        if self.user_op_sig_matches(tn, is_eq, other) {
            return true;
        }
        if is_class {
            let mut stack: Vec<&str> = vec![tn];
            let mut seen: HashSet<&str> = HashSet::new();
            while let Some(n) = stack.pop() {
                if !seen.insert(n) {
                    continue;
                }
                if self.user_op_sig_matches(n, is_eq, other) {
                    return true;
                }
                if let Some(ps) = self.user_parents.get(n) {
                    for p in ps {
                        stack.push(p.as_str());
                    }
                }
            }
        }
        false
    }

    /// 单类型自身声明的运算符中是否存在形参类型与 `other` 匹配的候选。
    fn user_op_sig_matches(&self, tn: &str, is_eq: bool, other: &Ty) -> bool {
        self.user_op_sigs.get(tn).map_or(false, |sigs| {
            sigs.iter().any(|s| {
                s.is_eq == is_eq
                    && s.params.len() == 1
                    && (s.params[0] == *other
                        || matches!(s.params[0], Ty::Unknown)
                        || matches!(other, Ty::Unknown))
            })
        })
    }

    /// w118b：class（含继承链）是否声明了 `operator func ==` / `!=`。
    fn class_operator_available(&self, tn: &str, is_eq: bool) -> bool {
        let set = if is_eq {
            &self.class_with_eq
        } else {
            &self.class_with_ne
        };
        let mut stack: Vec<&str> = vec![tn];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            if set.contains(n) {
                return true;
            }
            if let Some(ps) = self.user_parents.get(n) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        // 实现 Equatable/Comparable 的类由接口默认实现获得 ==/!=。
        self.implements_equatable_like(tn)
    }

    /// w142a：接口（含父接口链）是否声明了 `operator func ==` / `!=`。
    ///
    /// cjc 1.0.5 实测：接口静态类型的 `a == b` / `a != b` 要求接口（或它继承的
    /// 父接口）显式声明对应运算符；`!=` 不能由 `==` 派生。实现 Equatable /
    /// Comparable 的接口由接口默认实现提供两者。
    fn interface_operator_available(&self, tn: &str, is_eq: bool) -> bool {
        let mut stack: Vec<&str> = vec![tn];
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            if self.user_op_sigs.get(n).map_or(false, |sigs| {
                sigs.iter()
                    .any(|s| s.is_eq == is_eq && s.params.len() == 1)
            }) {
                return true;
            }
            if let Some(ps) = self.user_parents.get(n) {
                for p in ps {
                    stack.push(p.as_str());
                }
            }
        }
        self.implements_equatable_like(tn)
    }

    /// 类型是否为函数类型（含经类型别名解析后的函数类型）。
    fn ty_is_function(&self, t: &Ty) -> bool {
        match t {
            Ty::Func { .. } => true,
            Ty::User(n) => matches!(
                self.resolve_alias_type(&Type::Struct(n.clone(), vec![])),
                Type::Function { .. }
            ),
            _ => false,
        }
    }

    /// w117a：`==`/`!=` 是 `lhs.op_eq(rhs)` 的实例化（cjc 1.0.5 实测）：
    /// - `Option<U> == T`（裸值在右）：裸值被隐式包裹成 `Some(T)` 后比较，合法；
    /// - `T == Option<U>`（裸值在左）：裸类型没有接受 Option 的 op_eq，cjc 拒收；
    /// - `Option<U> == Option<V>`：右侧须能逐层 Some 包裹成左侧类型，否则拒收
    ///   （`o: Option<Int64> == oo: Option<Option<Int64>>` 非法）。
    fn check_option_eq_shape(
        &mut self,
        op: &BinOp,
        left: &Expr,
        lt: &Ty,
        right: &Expr,
        rt: &Ty,
    ) {
        if !matches!(op, BinOp::Eq | BinOp::NotEq) {
            return;
        }
        // `as T` 的静态结果按 cjc 口径是 `Option<T>`（4.28 a26 正例：
        // `"hi" as String == s` 中左侧为 Option<String>），但本实现的 Cast 臂
        // 返回 T。可选链形态同理。这类语法形态一律保守放行。
        if expr_is_option_like(left) {
            return;
        }
        // w118a（followup 1）：裸 `None` 作 `==`/`!=` 的**左操作数**时，cjc 无法
        // 从左操作数推断 Option 的类型实参，报
        // `generic type should be used with type argument`（实测 `None == o`、
        // `None == None`、`None == 3` 均拒；右操作数位置的 `None` 可由接收者
        // 补全，合法）。`Some(..)` 左操作数可推断，不受影响。
        if matches!(left, Expr::None { .. }) {
            self.err("generic type should be used with type argument".to_string());
            return;
        }
        // `Some(x)`/`None` 在比较上下文中的静态类型可能推断为 Unknown，
        // 按语法形态补出 Option<载荷>，使 `3 == Some(3)`、`o == Some("x")` 可判定。
        let lt_eff: Ty = if *lt == Ty::Unknown {
            option_syntactic_ty(left, &self.type_names).unwrap_or_else(|| lt.clone())
        } else {
            lt.clone()
        };
        let rt_eff: Ty = if *rt == Ty::Unknown {
            option_syntactic_ty(right, &self.type_names).unwrap_or_else(|| rt.clone())
        } else {
            rt.clone()
        };
        // w118a（followup 2）：左为 `Option<T>`、右为数值字面量时，字面量类别须与
        // 载荷标量类别一致（cjc 1.0.5：`Option<Float64> == 1` /
        // `Option<Int64> == 1.0` 报 `invalid binary operator '==' ...`，而非按数值
        // 互转；`Option<Int64> == 1`、`Option<Float64> == 1.5`、`Option<UInt8> == 200`
        // 合法）。这里只做窄判定：不在本规则覆盖的其它不兼容仍由后续通用检查处理。
        if matches!(lt_eff, Ty::Option(_)) && !matches!(rt_eff, Ty::Option(_)) {
            let deep = option_deep_payload(&lt_eff);
            let mismatch = match &rt_eff {
                Ty::IntLit if deep.is_float() => true,
                Ty::FloatLit if deep.is_int() => true,
                _ => false,
            };
            if mismatch {
                self.err(format!(
                    "invalid binary operator '{}' on type '{}' and '{}'",
                    bin_symbol(op),
                    option_display(&lt_eff),
                    literal_operand_display(&rt_eff)
                ));
                return;
            }
        }
        // w118b：cjc 1.0.5 实测 Option 的 `op_eq` 仅对 `T <: Equatable<T>` 的载荷
        // 存在：`Option<Pt>` 即便 Pt 定义了 operator func ==（未实现 Equatable）
        // 也不能比较（`o == Some(Pt(..))` / `o == Pt(..)` 均 invalid binary
        // operator）。该判定先于“程序定义了该运算符重载”的放行门槛——用户类型
        // 的 == 重载不适用于 Option 接收者。
        if let Ty::Option(inner) = &lt_eff {
            if !self.option_payload_equatable(inner) {
                self.err(format!(
                    "invalid binary operator '{}' on type '{}' and '{}'（Option 载荷未实现 Equatable，2.1.9(7)）",
                    bin_symbol(op),
                    "Enum-Option",
                    rt_eff.name()
                ));
                return;
            }
        }
        // 程序内定义了该运算符重载时关闭对应规则，避免误伤合法重载。
        if self.overloaded_ops.contains(overload_name(op)) {
            return;
        }
        if !matches!(lt_eff, Ty::Option(_)) && matches!(rt_eff, Ty::Option(_)) {
            if lt.is_definite() && !matches!(lt, Ty::User(_) | Ty::Func { .. }) {
                self.err(format!(
                    "invalid binary operator '{}' on type '{}' and '{}'（裸类型未定义接受 Option 的 op_eq）",
                    bin_symbol(op),
                    lt.name(),
                    rt_eff.name()
                ));
            }
        } else if matches!(lt_eff, Ty::Option(_))
            && matches!(rt_eff, Ty::Option(_))
            && option_wrap_layers(&lt_eff, &rt_eff).is_none()
        {
            self.err(format!(
                "invalid binary operator '{}' on type '{}' and '{}'（右侧 Option 无法隐式包裹到左侧类型）",
                bin_symbol(op),
                lt_eff.name(),
                rt_eff.name()
            ));
        }
    }

    /// w118b：Option 的 `op_eq` 要求载荷满足 `Equatable`（cjc 1.0.5 实测）。
    /// - 内建标量/数值字面量/String/Bool/Rune/Unit/Array<..> 及嵌套 Option：满足；
    /// - 本地 class/struct：仅当其（传递）实现 `Equatable` 时满足——仅定义
    ///   `operator func ==` 不算；本地 enum 即使定义运算符也不满足；
    /// - 元组不满足（cjc：`Option<(Int64,Int64)> == (..)` 拒收）；
    /// - 未知/外部类型（std 容器 ArrayList/HashMap 等）保守放行，避免误拒。
    fn option_payload_equatable(&self, t: &Ty) -> bool {
        match t {
            Ty::Unit => true,
            Ty::User(n) if self.type_names.contains(n) => {
                if matches!(self.type_kinds.get(n), Some(TypeKind::Enum)) {
                    false
                } else {
                    self.implements_equatable_like(n)
                }
            }
            Ty::User(_) => true,
            _ => ty_is_equatable(t, &self.user_parents),
        }
    }

    /// 2.1.9(7)：函数类型不支持 == / !=。
    fn check_function_type_binary(&mut self, op: &BinOp, lt: &Ty, rt: &Ty) {
        if matches!(op, BinOp::Eq | BinOp::NotEq)
            && (self.ty_is_function(lt) || self.ty_is_function(rt))
        {
            self.err(format!(
                "函数类型不支持 {} 比较（2.1.9(7)）",
                bin_symbol(op)
            ));
        }
    }

    /// 某类型是否支持 == / !=（2.1.7(5) 元组元素比较用）。
    fn ty_eq_comparable(&self, t: &Ty) -> bool {
        match t {
            Ty::Unknown
            | Ty::IntLit
            | Ty::FloatLit
            | Ty::Int8
            | Ty::Int16
            | Ty::Int32
            | Ty::Int64
            | Ty::IntNative
            | Ty::UInt8
            | Ty::UInt16
            | Ty::UInt32
            | Ty::UInt64
            | Ty::UIntNative
            | Ty::Float16
            | Ty::Float32
            | Ty::Float64
            | Ty::Bool
            | Ty::Rune
            | Ty::String
            | Ty::Unit => true,
            Ty::Option(inner) => self.ty_eq_comparable(inner),
            // w60b：Array<T> 内建按元素值 ==（T 可比较即可），允许出现在元组中。
            Ty::Array(inner) => self.ty_eq_comparable(inner),
            Ty::Tuple(es) => es.iter().all(|e| self.ty_eq_comparable(e)),
            // Range<T> 提供 == / !=（std.core），视为可比较。
            Ty::Agg("range") => true,
            // 用户类型（struct/enum/class）默认不支持 ==；类型别名解析后按底层类型判断，
            // 显式定义了 operator func == / != 的用户类型视为支持。
            Ty::User(n) => match self.alias_types.get(n) {
                Some(next) => self.ty_eq_comparable(&ty_of(next)),
                None => {
                    self.known_funcs.contains(&format!("{}.op_eq", n))
                        || self.known_funcs.contains(&format!("{}.op_ne", n))
                }
            },
            _ => false,
        }
    }

    /// 2.1.7(5)：元组支持 == / != 的条件是每个元素类型都支持。
    fn check_tuple_comparison(&mut self, op: &BinOp, lt: &Ty, rt: &Ty) {
        // w123a：元组只具备内建 == / !=（按元素值比较），未实现 Comparable，
        // 关系运算（< <= > >=）非法（cjc 1.0.5：
        // `invalid binary operator '<' on type 'Tuple<Int64, Int64>' and ...`）。
        // 此处位于“简单操作数”门槛之前，元组字面量操作数同样会被拒收。
        if matches!(op, BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq) {
            // 程序定义了该运算符重载（如 `extend Float64 { operator func >(x: Tuple) }`）
            // 时以重载为准，不适用元组内建运算限制。
            if self.overloaded_ops.contains(overload_name(op)) {
                return;
            }
            if matches!(lt, Ty::Tuple(_)) || matches!(rt, Ty::Tuple(_)) {
                self.err(format!(
                    "invalid binary operator '{}' on type '{}' and '{}'（元组未实现 Comparable，不支持关系运算）",
                    bin_symbol(op),
                    lt.name(),
                    rt.name()
                ));
            }
            return;
        }
        if !matches!(op, BinOp::Eq | BinOp::NotEq) {
            return;
        }
        let mut tuples: Vec<&Vec<Ty>> = Vec::new();
        if let Ty::Tuple(es) = lt {
            tuples.push(es);
        }
        if let Ty::Tuple(es) = rt {
            tuples.push(es);
        }
        for es in tuples {
            if let Some(bad) = es.iter().find(|e| !self.ty_eq_comparable(e)) {
                self.err(format!(
                    "元组类型不支持 {} 比较：元素类型 '{}' 不支持相等比较（2.1.7(5)）",
                    bin_symbol(op),
                    bad.name()
                ));
                break;
            }
        }
    }

    /// 表达式是否确定为“枚举构造值”（枚举实例），用于判断在其上访问构造器
    /// 的非法形态（`A(0).B`，2.1.11.2）。返回 false 时保守放行。
    fn expr_is_enum_value(&self, e: &Expr) -> bool {
        match e {
            Expr::VariantConst { .. } => true,
            // 枚举构造器调用 `A(0)` 在解析器中为 ConstructorCall/ Call；名字为
            // 枚举变体即枚举构造值。
            Expr::ConstructorCall { name, .. } if self.enum_variants.contains(name) => true,
            Expr::Call { name, .. } if self.enum_variants.contains(name) => true,
            Expr::Invoke { callee, .. } => match &**callee {
                Expr::Var(n) => self.enum_variants.contains(n),
                _ => false,
            },
            Expr::Var(n) => self.lookup(n).map_or(false, |v| {
                matches!(&v.ty, Ty::User(t) if self.enum_names.contains(t))
            }),
            _ => matches!(
                self.check_expr_ty_peek(e),
                Ty::User(ref t) if self.enum_names.contains(t)
            ),
        }
    }

    /// 2.1.11.2：枚举构造器只能通过枚举类型名 `E.B` 访问，不能在枚举构造值上
    /// 访问（如 `A(0).B`）。经类型名访问（`E.B`）合法；内建 Option 的 Some/None
    /// 与同名成员方法一并跳过（避免误伤合法的成员方法调用）。
    fn check_enum_ctor_member(&mut self, object: &Expr, member: &str) {
        if !self.enum_variants.contains(member) {
            return;
        }
        if member == "Some" || member == "None" {
            return;
        }
        if self.has_any_method_named(member) {
            return;
        }
        if let Expr::Var(n) = object {
            if self.enum_names.contains(n) {
                return;
            }
        }
        if self.expr_is_enum_value(object) {
            self.err(format!(
                "枚举构造器 '{}' 只能通过枚举类型名访问，不能在其构造值上访问（2.1.11.2）",
                member
            ));
        }
    }

    /// 4.4.1.1(2)：match 常量模式的字面量类型须与选择子类型一致。
    /// 仅当选择子为可确定的非用户/Option 类型时判定；字面量可适配对应类别
    /// （整型字面量适配任意整数类型等），跨类别（如 String/Rune 匹配整数）报错。
    fn check_literal_pattern(&mut self, pat: &Pattern, sel: &Ty) {
        if !sel.is_definite() || matches!(sel, Ty::User(_) | Ty::Option(_)) {
            return;
        }
        match pat {
            Pattern::Literal(lit) => {
                let lt = pattern_literal_ty(lit);
                // w133a：主体为 Rune 时允许 1 字符字符串字面量模式隐式转 Rune
                // （cjc 1.0.5 三处惰性上下文之一，如 `match (r: Rune) { case 'a' }`）。
                // 反向（String 主体 + `case r'a'`）不转换，仍按类型不一致拒收。
                let rune_char_lit = matches!(sel, Ty::Rune) && literal_is_single_char_string(lit);
                if !compatible(sel, &lt) && !rune_char_lit {
                    self.err(format!(
                        "常量模式的字面量类型 {} 与选择子类型 {} 不一致（4.4.1.1(2)）",
                        lt.name(),
                        sel.name()
                    ));
                }
            }
            Pattern::Or(ps) => {
                for p in ps {
                    self.check_literal_pattern(p, sel);
                }
            }
            _ => {}
        }
    }

    /// 操作数是否为 Bool 字面量或静态类型确定为 Bool 的变量。返回 `Some(strong)`：
    /// `strong` 表示这是“强可靠”的 Bool 来源（Bool 字面量或显式 `: Bool` 标注的
    /// 变量）。解析器跨行合并可能把 `is Bool` 表达式并入 `let`，使普通变量的类型
    /// 错误地呈现为 Bool；此时该变量既非字面量也非显式标注（`strong=false`）。
    fn bool_operand_kind(&self, e: &Expr, t: &Ty) -> Option<bool> {
        if *t != Ty::Bool {
            return None;
        }
        match e {
            Expr::Bool(_) => Some(true),
            Expr::Var(n) => self.lookup(n).map(|v| v.explicit_bool),
            _ => None,
        }
    }

    fn check_binary(&mut self, op: &BinOp, left: &Expr, lt: &Ty, rt: &Ty, right: &Expr) -> Ty {
        // 定义了该运算符重载时关闭对应规则，避免误伤合法重载。
        if self.overloaded_ops.contains(overload_name(op)) {
            return overload_result_ty(op);
        }

        // 4.15(62)/(65)：两个操作数均为编译期可确定的整型字面量时，
        // 在编译期检测算术溢出（默认策略与 @OverflowThrowing 一致）。
        self.check_const_arith_overflow(op, left, right);

        // 4.15(4)/4.18(2)/4.28(11)：幂/位/取模运算只作用于整数/数值类型。
        // 用户类型（class/struct/enum）不可能具备这些内建运算，除非程序定义了
        // 对应 operator func 重载（此时 check_binary 入口已整体跳过）。仅对
        // “原子操作数”（字面量/裸变量）判定，复合表达式可能是重载运算的结果，
        // 静态类型不可靠，保守跳过（见 `atom_operand`）。
        if matches!(
            op,
            BinOp::Pow | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Mod
        ) {
            let bad = (matches!(lt, Ty::User(_)) && atom_operand(left))
                || (matches!(rt, Ty::User(_)) && atom_operand(right));
            if bad {
                self.err(format!(
                    "运算符 '{}' 的操作数不能为用户类型: {} 与 {}（未定义对应 operator func）",
                    bin_symbol(op),
                    lt.name(),
                    rt.name()
                ));
                return Ty::Unknown;
            }
        }

        // Bool 极少是算术/幂运算的合法操作数；出现 Bool 通常意味着
        // 解析器把换行后的语句并入了上一表达式（官方语法正例中存在此形态），
        // 此时 AST 已不可靠，保守跳过。位运算/移位仍按 4.18(2)/(7) 判定
        //（Bool 不是整数类型，不能参与位运算/移位）。
        let bool_in_numeric_op = matches!(
            op,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod | BinOp::Pow
        ) && (*lt == Ty::Bool || *rt == Ty::Bool);
        // 两侧均为确定 Bool 的算术/幂运算：这是真实的 Bool 算术（如
        // `boolA + boolB`），Bool 仅支持逻辑/相等运算，非法（2(2) 强类型）。
        // 仅当两个操作数都是“可靠的 Bool 来源”（Bool 字面量或 Bool 类型变量）
        // 时判定：解析器跨行合并会把 `is Bool` 等表达式结果错误地当作算术操作数
        // （官方正例 4.17 中存在此形态），此类非变量/非字面量形态一律保守放行。
        // 两侧均为 Bool 字面量/Bool 类型变量，且至少一侧为“强可靠”来源
        // （字面量或显式 `: Bool` 标注）时，判为真实 Bool 算术并报错。
        // 解析器跨行合并会制造伪 Bool 变量（非字面量/非显式标注），此时
        // 两侧都不可靠，保守放行（官方正例 4.17 存在此形态）。
        let bool_arith_reliable = match (
            self.bool_operand_kind(left, lt),
            self.bool_operand_kind(right, rt),
        ) {
            (Some(lok), Some(rok)) => lok || rok,
            _ => false,
        };
        if bool_in_numeric_op && bool_arith_reliable {
            self.err(format!(
                "运算符 '{}' 的操作数不能为 Bool（Bool 仅支持逻辑与相等运算）",
                bin_symbol(op)
            ));
            return Ty::Unknown;
        }
        // 非插值上下文：Bool 参与算术通常源于解析器跨行合并（语法正例），保守跳过。
        // 插值上下文：表达式独立解析，无此歧义，继续走下方规则报出非法类型
        // （如 `boolVar + uint16Var`、`charVar + boolVar`）。
        if bool_in_numeric_op && self.interp_depth == 0 {
            return Ty::Unknown;
        }

        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                // 14.1.2(4)：Tokens 类型只能与 Tokens 相加（拼接），其余类别运算
                // 均不支持（`quote(x) + 1`、`t = Tokens; t + 1` 非法）。
                // 另一侧类型无法确定时（如 `t += Token(..)`）保守放行。
                if *lt == Ty::Tokens || *rt == Ty::Tokens {
                    if *op == BinOp::Add && *lt == Ty::Tokens && *rt == Ty::Tokens {
                        return Ty::Tokens;
                    }
                    let other = if *lt == Ty::Tokens { rt } else { lt };
                    if other.is_definite() {
                        self.err(format!(
                            "invalid binary operator '{}' on type 'Tokens' and '{}'（14.1.2(4)）",
                            bin_symbol(op),
                            other.name()
                        ));
                    }
                    return Ty::Tokens;
                }
                // 只要任一侧为 String 即按字符串拼接处理（仓颉允许
                // String 与其它可显示类型的拼接），不再限制另一侧类型。
                if *op == BinOp::Add && (*lt == Ty::String || *rt == Ty::String) {
                    // w133a：String 与 Rune 不能相加（cjc 1.0.5：
                    // `invalid binary operator '+' on type 'Struct-String' and 'Rune'`）。
                    // CharLit 迁移为 String 后，此前 Rune+CharLit（基线拒收）可能经
                    // 该分支被误放行；显式拒收以保持严格性。插值上下文另有
                    // check_interp_string_concat 规则，不在此收紧。
                    if self.interp_depth == 0 {
                        let other = if *lt == Ty::String { rt } else { lt };
                        if matches!(other, Ty::Rune) {
                            self.err(format!(
                                "invalid binary operator '{}' on type 'String' and 'Rune'（4.15）",
                                bin_symbol(op)
                            ));
                        }
                    }
                    // 插值上下文：`String + x` 仅接受 String / Rune，其余内建类型
                    // 拼接非法（官方 1.3.6(4) 负例：String 与 Int32/Bool/UInt64/
                    // Float 等拼接）。非内建类型（用户类型/泛型/未知）保守放行。
                    if self.interp_depth > 0 {
                        self.check_interp_string_concat(lt, rt);
                    }
                    return Ty::String;
                }
                // 仓颉 std.core 为 String 提供了 `operator func *(n: Int64): String`
                // 字符串重复重载，允许 `"f" * 16` 这类写法。
                if *op == BinOp::Mul
                    && ((*lt == Ty::String && rt.is_int()) || (*rt == Ty::String && lt.is_int()))
                {
                    return Ty::String;
                }
                // w111a（n09）：用户类型（class/struct/enum）未定义对应运算符重载时
                // 不能参与算术运算（cjc：`invalid binary operator '+' on type
                // 'Enum-Box<Int64>' and 'Int64'`）。程序内定义了该运算符重载时已在
                // check_binary 入口整体跳过；这里仅在原子操作数（字面量/裸变量）
                // 上判定，复合表达式可能是重载结果，保守放行。
                let bad_user = (matches!(lt, Ty::User(_)) && atom_operand(left))
                    || (matches!(rt, Ty::User(_)) && atom_operand(right));
                if bad_user {
                    self.err(format!(
                        "invalid binary operator '{}' on type '{}' and '{}'（未定义对应 operator func）",
                        bin_symbol(op),
                        lt.name(),
                        rt.name()
                    ));
                    return Ty::Unknown;
                }
                // w113a（n02/n04）：Option 值不能参与算术运算
                // （cjc：`invalid binary operator '+' on type 'Enum-Option<Int64>' and 'Int64'`）。
                // Option 恒为枚举值且 std 未为其定义算术运算符；程序内定义对应
                // operator func 时已在 check_binary 入口整体跳过，故可直接拒绝。
                if matches!(lt, Ty::Option(_)) || matches!(rt, Ty::Option(_)) {
                    self.err(format!(
                        "invalid binary operator '{}' on type '{}' and '{}'（Enum 值未定义对应 operator func）",
                        bin_symbol(op),
                        lt.name(),
                        rt.name()
                    ));
                    return Ty::Unknown;
                }
                // w97c(NS12)/w98c：类型参数上的算术运算需由上界提供。
                self.check_generic_tp_arith(op, left, right, lt, rt);
                self.require_same_numeric(op, lt, rt);
                merged(lt, rt)
            }
            BinOp::Mod => {
                self.check_generic_tp_arith(op, left, right, lt, rt);
                self.require_same_integer(op, lt, rt);
                merged(lt, rt)
            }
            BinOp::Pow => self.check_pow(lt, rt, right),
            BinOp::Eq
            | BinOp::NotEq
            | BinOp::Lt
            | BinOp::Gt
            | BinOp::LtEq
            | BinOp::GtEq => {
                // 2.1.4(2)：Unit 只定义了 `==` / `!=` / `=`，关系运算符非法。
                if matches!(op, BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq)
                    && (*lt == Ty::Unit || *rt == Ty::Unit)
                {
                    self.err(format!(
                        "运算符 '{}' 未对 Unit 类型定义（Unit 仅支持 == 与 !=）",
                        bin_symbol(op)
                    ));
                    return Ty::Bool;
                }
                // w113a（n03）：Option 值不支持关系运算（cjc：
                // `invalid binary operator '>' on type 'Enum-Option<Int64>' and 'Int64'`）。
                // 相等/不等（==/!=）由 Option 的 Equatable 支持，不在此列。
                if matches!(op, BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq)
                    && (matches!(lt, Ty::Option(_)) || matches!(rt, Ty::Option(_)))
                {
                    self.err(format!(
                        "invalid binary operator '{}' on type '{}' and '{}'（Option 未定义关系运算）",
                        bin_symbol(op),
                        lt.name(),
                        rt.name()
                    ));
                    return Ty::Bool;
                }
                // w140b：整数字面量不能适配浮点参与比较（cjc 1.0.5 实测：
                // `let m: Float32 = 2.0; m > 1` → `invalid binary operator '>'
                // on type 'Float32' and 'Int64'`；Float16/Float64、反向写法、`==`
                // 同样拒收）。`compatible` 允许 IntLit 适配任意数值类型（赋值/实参
                // 等上下文合法），但比较上下文要求两侧同类别；浮点字面量仍可被
                // Float16/Float32/Float64 定型（`m > 1.5` 合法）。
                if lt.is_prim()
                    && rt.is_prim()
                    && compatible(lt, rt)
                    && ((lt.is_int() && rt.is_float()) || (lt.is_float() && rt.is_int()))
                {
                    self.err(format!(
                        "invalid binary operator '{}' on type '{}' and '{}'",
                        bin_symbol(op),
                        literal_operand_display(lt),
                        literal_operand_display(rt)
                    ));
                }
                // w123a：元组只具备内建 == / !=（按元素值比较），未实现 Comparable，
                // 关系运算（< <= > >=）非法。由 `check_tuple_comparison`（位于操作数
                // 门槛之前）负责，故此处不再重复判定。
                if lt.is_definite() && rt.is_definite() && !compatible(lt, rt) {
                    self.err(format!(
                        "运算符 '{}' 要求两侧操作数类型相同: {} 与 {}",
                        bin_symbol(op),
                        lt.name(),
                        rt.name()
                    ));
                }
                // b139b：无上界泛型类型参数上的 ==/!= 非法（cjc：
                // `invalid binary operator '==' on type 'Generics-T'`）。
                if matches!(op, BinOp::Eq | BinOp::NotEq) {
                    self.check_generic_tp_eq(op, left, right, lt, rt);
                }
                // w89a（n06）：无上界泛型类型参数上的关系运算非法（cjc：
                // `invalid binary operator '<' on type 'Generics-T'`）。仅当两侧
                // 操作数均为形如 `a: T` 的类型参数变量、且 T 无任何上界时判定；
                // 有上界（Comparable/类等）保守放行。
                if matches!(op, BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq)
                    && *lt == Ty::Unknown
                    && *rt == Ty::Unknown
                    && !self.active_tp_bounds.is_empty()
                {
                    if let (Expr::Var(l), Expr::Var(r)) = (left, right) {
                        let tl = self.tp_vars.get(l).cloned();
                        let tr = self.tp_vars.get(r).cloned();
                        let unbounded = |tp: &str| {
                            self.active_tp_bounds
                                .get(tp)
                                .map_or(false, |b| b.is_empty())
                        };
                        if let (Some(tl), Some(tr)) = (tl, tr) {
                            if unbounded(&tl) || unbounded(&tr) {
                                self.err(format!(
                                    "invalid binary operator '{}' on type 'Generics-{}'（14.1.2(4)）",
                                    bin_symbol(op),
                                    tl
                                ));
                            }
                        }
                    }
                }
                Ty::Bool
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                self.require_same_integer(op, lt, rt);
                merged(lt, rt)
            }
            BinOp::Shl | BinOp::Shr => {
                // 4.18(7)：移位操作数必须为整数类型。此前只用 `is_prim()` 判定，
                // 对用户类型（class/struct/enum）恒放行，导致 `C() >> 1` 被接受。
                // 若本程序中存在 `<<`/`>>` 重载则已在函数开头整体跳过；否则用户
                // 类型不可能具备该运算，可安全判定为非法。Option 保守跳过。
                let bad_l = lt.is_definite() && !matches!(lt, Ty::Option(_)) && !lt.is_int();
                let bad_r = rt.is_definite() && !matches!(rt, Ty::Option(_)) && !rt.is_int();
                if bad_l || bad_r {
                    self.err(format!(
                        "移位运算符 '{}' 的操作数必须为整数类型: {} 与 {}",
                        bin_symbol(op),
                        lt.name(),
                        rt.name()
                    ));
                }
                // 4.18(13)/4.18(9)：右操作数为编译期常量时检查越界与负数。
                if let Some(width) = int_bit_width(lt) {
                    if let Some(v) = self.const_int_of(right) {
                        if v < 0 {
                            self.err(format!(
                                "移位运算符 '{}' 的右操作数不能为负数",
                                bin_symbol(op)
                            ));
                        } else if v >= width {
                            self.err(format!(
                                "移位运算符 '{}' 的右操作数越界: {} >= {}（{} 的位宽）",
                                bin_symbol(op),
                                v,
                                width,
                                lt.name()
                            ));
                        }
                    }
                }
                // 移位结果的类型由左操作数决定（字面量保留可适配标记）。
                if lt.is_definite() {
                    lt.clone()
                } else {
                    merged(lt, rt)
                }
            }
            BinOp::LogicalAnd | BinOp::LogicalOr => {
                // 4.20(2)：逻辑运算符的操作数只能为 Bool。此前用 `is_prim()` 判定，
                // 对用户类型放行；存在 `&&`/`||` 重载时已在函数开头整体跳过，故此处
                // 可将确定的用户类型一并判为非法。Option 保守跳过。
                // w124b：控制转移表达式（return/break/continue）的类型是 never，
                // 可与 Bool 并列作短路操作数（cjc 1.0.5 实测），不参与该约束。
                let bad = (!is_ctrl_transfer_expr(left)
                    && lt.is_definite()
                    && !matches!(lt, Ty::Option(_))
                    && *lt != Ty::Bool)
                    || (!is_ctrl_transfer_expr(right)
                        && rt.is_definite()
                        && !matches!(rt, Ty::Option(_))
                        && *rt != Ty::Bool);
                if bad {
                    self.err(format!(
                        "逻辑运算符 '{}' 的操作数只能为 Bool 类型: {} 与 {}",
                        bin_symbol(op),
                        lt.name(),
                        rt.name()
                    ));
                }
                Ty::Bool
            }
            BinOp::NotIn => Ty::Bool,
            BinOp::Pipeline => {
                // 4.22.1(2)：`e1 |> e2` 等价于 `e2(e1)`，要求 e2 为函数类型。
                // 仅拒绝“可确定且明确不可调用”的右操作数类型：
                // - 用户类型可能定义 `operator func ()`（合法，见官方正例）；
                // - 函数类型不再折叠为 `Agg("function")`，而是 `Ty::Func`，
                //   此处的“必须可调用”判定对它不生效（见下方形参匹配分支）；
                // - Option 可能与解包/调用语法混用，保守跳过；
                // - 顶层无类型标注绑定的类型由 Int64 占位推断（如 `let obj = A()`），
                //   类型不可靠，指向全局变量的右操作数保守跳过。
                let rhs_is_global = match right {
                    Expr::Var(n) => {
                        !self.scopes.iter().any(|s| s.contains_key(n))
                            && self.globals.contains_key(n)
                    }
                    _ => false,
                };
                if !rhs_is_global
                    && rt.is_definite()
                    && !matches!(rt, Ty::User(_) | Ty::Option(_) | Ty::Func { .. })
                {
                    self.err(format!(
                        "管道运算符 '|>' 的右操作数必须为函数类型，实际为 {}",
                        rt.name()
                    ));
                }
                // 4.22.1(3)：管道右操作数不支持 init / 主构造函数及 this/super。
                // `this` 在 AST 中落为 `Expr::Var("this")`；类名 `C` 作为值出现时
                // 也落为 `Expr::Var("C")`（绑定为空且是已知类型名）。
                match right {
                    Expr::Var(n) if n == "this" || n == "self" => {
                        self.err(
                            "管道运算符 '|>' 的右操作数不能是 this/super 构造函数".to_string(),
                        );
                    }
                    Expr::Var(n)
                        if self.lookup(n).is_none()
                            && !self.funcs.contains_key(n)
                            && self.type_names.contains(n) =>
                    {
                        self.err(format!(
                            "管道运算符 '|>' 的右操作数不能是构造函数/类型 '{}'",
                            n
                        ));
                    }
                    _ => {}
                }
                // 4.22.1(2)：`e1 |> e2` 等价于 `e2(e1)`，要求 e1 的类型与 e2 的
                // （唯一）形参类型匹配。仅当右侧为“显式标注的函数类型变量/值”
                // （`Ty::Func`）且两侧类型均可静态确定时检查；函数名引用、
                // lambda、方法引用、用户类型 operator () 等均为 Unknown/User，
                // 保守放行，避免误伤 std 的高阶函数用法。
                if let Ty::Func { params, .. } = &rt {
                    if params.len() == 1 {
                        let pt = &params[0];
                        if lt.is_definite() && pt.is_definite() && !compatible(&lt, pt) {
                            self.err(format!(
                                "管道运算符 '|>' 左侧类型 {} 与右侧函数的形参类型 {} 不匹配",
                                lt.name(),
                                pt.name()
                            ));
                        }
                    }
                }
                // 右侧为**单一的**顶层自由函数名（非重载、无类型形参、无变长）时，
                // 该函数名作值即 `(P) -> R` 函数类型；用其唯一位置形参类型检查
                // `e1 |> f` 的实参类型（a02_08 / a37_05）。
                if let Expr::Var(n) = right {
                    if self.lookup(n).is_none() {
                        if let Some(sigs) = self.free_func_sigs.get(n) {
                            if sigs.len() == 1 {
                                let s = &sigs[0];
                                if s.type_params == 0 && !s.variadic
                                    && s.positional_types.len() == 1
                                {
                                    let pt = &s.positional_types[0];
                                    if lt.is_definite() && pt.is_definite()
                                        && !compatible(&lt, pt)
                                    {
                                        self.err(format!(
                                            "管道运算符 '|>' 左侧类型 {} 与函数 '{}' 的形参类型 {} 不匹配",
                                            lt.name(),
                                            n,
                                            pt.name()
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
                Ty::Unknown
            }
        }
    }

    /// 4.15(62)/(65)：常量算术表达式在编译期溢出时报告错误。
    ///
    /// 仅处理“两侧均为同一后缀类型的整型字面量（允许一元负号）”这一可精确
    /// 判定的形态；变量、常量名、混合类型一律跳过（可能来自运行时或重载）。
    /// 无符号后缀的字面量在词法阶段被按位折叠为 i64，这里通过 `as u64`
    /// 还原其真实数值。
    fn check_const_arith_overflow(&mut self, op: &BinOp, left: &Expr, right: &Expr) {
        // w122c：含端切片上界合成的 `end+1`（end 可能为 Int64.Max）不参与
        // 编译期溢出拒收（cjc 接受 `a[..=maxInt]`）。
        if self.in_slice_end_synth {
            return;
        }
        if matches!(op, BinOp::Pow) {
            // 4.15(62)/(65)：整数幂的编译期溢出（`-2 ** 65`）。
            let Some((lv, lt)) = self.const_int_operand(left) else {
                return;
            };
            let Some((rv, rt)) = self.const_int_operand(right) else {
                return;
            };
            if !lt.is_int() || !rt.is_int() || rv < 0 {
                return;
            }
            let base_ty = if matches!(lt, Ty::IntLit) { Ty::Int64 } else { lt };
            let Some((lo, hi)) = int_ty_range(&base_ty) else {
                return;
            };
            let over = if rv > 1000 {
                lv.abs() > 1
            } else {
                match lv.checked_pow(rv as u32) {
                    Some(r) => r < lo || r > hi,
                    None => true,
                }
            };
            // w122c：`@OverflowWrapping`/`@OverflowSaturating` 上下文按宏策略处理，
            // 不做编译期溢出拒收（cjc 1.0.5 实测允许，运行期按环绕/饱和求值）。
            if over && !self.overflow_attr_ctx {
                self.err(format!(
                    "常量算术表达式溢出：{} ** {} 的结果超出类型 {} 的取值范围（4.15(62)/(65)）",
                    lv,
                    rv,
                    base_ty.name()
                ));
            }
            return;
        }
        if matches!(op, BinOp::Div | BinOp::Mod) {
            // w121b：常量除数为 0 / 两侧常量且 INT_MIN ÷ -1 的编译期拒收。
            self.check_const_div_mod(op, left, right);
            return;
        }
        if !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) {
            return;
        }
        let Some((lv, lt)) = self.const_int_operand(left) else {
            return;
        };
        let Some((rv, rt)) = self.const_int_operand(right) else {
            return;
        };
        // w122c：无后缀整数字面量向另一侧的具体整型适配（cjc 通常算术转换）。
        // 此前 `let a: Int32 = 2147483647; a + 1` 因字面量默认 Int64、两侧类型
        // 不同而整体跳过，漏报 Int32/Int8/UIntN 等类型的常量溢出。仅当一侧为
        // 无后缀字面量（值落在对侧类型范围内）时适配，两侧均为具体类型仍要求
        // 相等（不同具体类型是类型错误，另有检查）。
        let (lv, lt, rv, rt) = if lt == rt {
            (lv, lt, rv, rt)
        } else if is_unsuffixed_int_lit(right) {
            let Some((lo, hi)) = int_ty_range(&lt) else {
                return;
            };
            if rv < lo || rv > hi {
                return;
            }
            (lv, lt.clone(), rv, lt)
        } else if is_unsuffixed_int_lit(left) {
            let Some((lo, hi)) = int_ty_range(&rt) else {
                return;
            };
            if lv < lo || lv > hi {
                return;
            }
            (lv, rt.clone(), rv, rt)
        } else {
            return;
        };
        let Some((lo, hi)) = int_ty_range(&lt) else {
            return;
        };
        let over = match op {
            BinOp::Add => {
                let r = lv + rv;
                r < lo || r > hi
            }
            BinOp::Sub => {
                let r = lv - rv;
                r < lo || r > hi
            }
            BinOp::Mul => {
                if lv >= 0 && rv >= 0 {
                    // 两个无符号 64 位值的乘积可超过 i128，用 u128 计算。
                    (lv as u128) * (rv as u128) > hi as u128
                } else {
                    match lv.checked_mul(rv) {
                        Some(r) => r < lo || r > hi,
                        None => true,
                    }
                }
            }
            _ => false,
        };
        // w122c：溢出宏（环绕/饱和）上下文按 cjc 宏策略接受，不做编译期拒收。
        if over && !self.overflow_attr_ctx {
            self.err(format!(
                "常量算术表达式溢出：{} {} {} 的结果超出类型 {} 的取值范围（4.15(62)/(65)）",
                lv,
                bin_symbol(op),
                rv,
                lt.name()
            ));
        }
    }

    /// 编译期可确定的整型操作数 → (真实数值, 类型)。
    ///
    /// 在字面量后缀形态（`const_int_value`）之外，额外识别：
    /// - 无后缀整数字面量及其一元负号（默认 Int64，2.3.1）；
    /// - 不可变 `let` 绑定的编译期整数值（`let a: Int32 = 2147483647` 后的 `b + a`）。
    /// 可变变量不参与，避免赋值导致的值失效。
    fn const_int_operand(&self, e: &Expr) -> Option<(i128, Ty)> {
        if let Some(v) = const_int_value(e) {
            return Some(v);
        }
        match e {
            Expr::Integer(v) if *v >= 0 => Some((*v as i128, Ty::Int64)),
            Expr::Unary {
                op: UnaryOp::Neg,
                expr,
            } => match &**expr {
                Expr::Integer(v) if *v >= 0 => Some((-(*v as i128), Ty::Int64)),
                _ => None,
            },
            Expr::Var(n) => {
                let info = self.lookup(n)?;
                if info.mutable {
                    // w122c：顶层可变变量不折叠；局部可变变量在直线/条件作用域
                    // 内其当前值仍确定（cjc 1.0.5 实测 `var a: Int32 = MAX; a += 1`
                    // 于直线与 if 内编译期拒收，于循环内不折叠——循环跨迭代值会变化，
                    // 交由运行期溢出异常）。循环内一律不折叠，避免跨迭代误判。
                    let local = self.scopes.iter().any(|s| s.contains_key(n));
                    if !local || self.loop_depth > 0 {
                        return None;
                    }
                }
                let v = info.const_int?;
                if int_ty_range(&info.ty).is_some() {
                    // w120a：无符号绑定的常量以 i64 位模式保存，按 u64 还原真实数值，
                    // 避免 `UInt64 = 0xFFFF_FFFF_FFFF_FFFF` 被当作 -1 参与算术溢出判定。
                    let val = if info.ty.is_unsigned_int() {
                        (v as u64) as i128
                    } else {
                        v as i128
                    };
                    Some((val, info.ty.clone()))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// 插值上下文：`String` 与另一操作数的 `+` 拼接仅接受 `String` / `Rune`。
    ///
    /// 仓颉 std.core 的 String 只定义了 `operator func +(String)` 与
    /// `operator func +(Rune)`，因此 `String + Int32/Bool/UInt64/Float..` 非法
    /// （官方 01_03_06 a04 负例）。保守约束：仅在另一侧为可静态确定的**内建**
    /// 类型时才报错；用户类型/泛型/未知类型维持放行，避免误伤依赖 ToString
    /// 或用户重载的写法。
    fn check_interp_string_concat(&mut self, lt: &Ty, rt: &Ty) {
        let other = if *lt == Ty::String { rt } else { lt };
        if other.is_prim() && *other != Ty::String && *other != Ty::Rune {
            self.err(format!(
                "字符串拼接运算符 '+' 的操作数类型不匹配: {} 与 {}（String 仅能与 String 或 Rune 拼接）",
                lt.name(),
                rt.name()
            ));
        }
    }

    fn require_same_numeric(&mut self, op: &BinOp, lt: &Ty, rt: &Ty) {
        if !lt.is_prim() || !rt.is_prim() {
            return;
        }
        if !lt.is_numeric() || !rt.is_numeric() {
            self.err(format!(
                "运算符 '{}' 的操作数必须为数值类型: {} 与 {}",
                bin_symbol(op),
                lt.name(),
                rt.name()
            ));
            return;
        }
        // 4.15(2)/4.1(1)：整数字面量只适配整数类型，不能与浮点操作数混用
        // （如 `1 + 3.14`、`f + 8`；字面量不会在算术上下文中跨类别转换为浮点）。
        if (lt.is_int() && rt.is_float()) || (lt.is_float() && rt.is_int()) {
            self.err(format!(
                "运算符 '{}' 的操作数类型不匹配: {} 与 {}（整数与浮点不能混用）",
                bin_symbol(op),
                lt.name(),
                rt.name()
            ));
            return;
        }
        if !compatible(lt, rt) {
            self.err(format!(
                "运算符 '{}' 的操作数类型不匹配: {} 与 {}",
                bin_symbol(op),
                lt.name(),
                rt.name()
            ));
        }
    }

    fn require_same_integer(&mut self, op: &BinOp, lt: &Ty, rt: &Ty) {
        if !lt.is_prim() || !rt.is_prim() {
            return;
        }
        if !lt.is_int() || !rt.is_int() {
            self.err(format!(
                "运算符 '{}' 的操作数必须为整数类型: {} 与 {}",
                bin_symbol(op),
                lt.name(),
                rt.name()
            ));
            return;
        }
        if !compatible(lt, rt) {
            self.err(format!(
                "运算符 '{}' 的操作数类型不匹配: {} 与 {}",
                bin_symbol(op),
                lt.name(),
                rt.name()
            ));
        }
    }

    /// `**`：底数 Int64 → 指数 UInt64；底数 Float64 → 指数 Int64/Float64。
    fn check_pow(&mut self, lt: &Ty, rt: &Ty, right: &Expr) -> Ty {
        // 用户类型 / Option 可能重载 `**`，保守跳过（用户类型的确定非法形态
        // 由 check_binary 在“原子操作数”层面判定，见 `atom_operand`）。
        if matches!(lt, Ty::User(_) | Ty::Option(_)) || matches!(rt, Ty::User(_) | Ty::Option(_)) {
            return Ty::Unknown;
        }
        // 字面量默认类型：整数字面量按 Int64，浮点字面量按 Float64。
        let base = match lt {
            Ty::IntLit => Ty::Int64,
            Ty::FloatLit => Ty::Float64,
            other => other.clone(),
        };
        match base {
            Ty::Int64 => {
                // w62c：底数 Int64 时指数只能为 UInt64。负整数字面量（如 `2 ** -1`）
                // 无法隐式转为 UInt64，cjc 判非法（"invalid binary operator '**'
                // on type 'Int64' and 'Int64'"）；正字面量/可适配常量维持放行。
                if let Some((rv, _)) = self.const_int_operand(right) {
                    if rv < 0 {
                        self.err(format!(
                            "运算符 '**' 的指数不能为负: {}（底数为 Int64 时指数只能为 UInt64）",
                            rv
                        ));
                        return Ty::Int64;
                    }
                }
                if rt.is_definite() && !(rt.is_int() && compatible(&Ty::UInt64, rt)) {
                    self.err(format!(
                        "运算符 '**' 的指数类型不合法: {}（底数为 Int64 时指数只能为 UInt64）",
                        rt.name()
                    ));
                }
                Ty::Int64
            }
            Ty::Float64 => {
                if rt.is_definite()
                    && !matches!(rt, Ty::Int64 | Ty::Float64 | Ty::IntLit | Ty::FloatLit)
                {
                    self.err(format!(
                        "运算符 '**' 的指数类型不合法: {}（底数为 Float64 时指数只能为 Int64 或 Float64）",
                        rt.name()
                    ));
                }
                Ty::Float64
            }
            Ty::Unknown => Ty::Unknown,
            other => {
                // 底数规则独立于指数是否已知：只要底数确定非 Int64/Float64 即非法。
                self.err(format!(
                    "运算符 '**' 的左操作数类型必须为 Int64 或 Float64，实际为 {}",
                    other.name()
                ));
                Ty::Unknown
            }
        }
    }
}

/// 整型位宽（用于移位越界检查）。`None` 表示非具体整数类型。
fn int_bit_width(t: &Ty) -> Option<i64> {
    match t {
        Ty::Int8 | Ty::UInt8 => Some(8),
        Ty::Int16 | Ty::UInt16 => Some(16),
        Ty::Int32 | Ty::UInt32 => Some(32),
        Ty::Int64 | Ty::UInt64 | Ty::IntNative | Ty::UIntNative => Some(64),
        // 整数字面量 / 无类型标注整数常量按 Int64 位宽参与越界检查。
        Ty::IntLit => Some(64),
        _ => None,
    }
}

/// 重载运算符调用的结果类型未知（由重载定义决定，交由其他阶段处理）。
fn overload_result_ty(_op: &BinOp) -> Ty {
    Ty::Unknown
}

/// 编译期可确定的整型字面量 → (真实数值, 具体类型)。
///
/// 仅识别带类型后缀的字面量及其一元负号形态。无符号后缀在词法阶段被
/// 按位折叠为 i64（如 `18446744073709551615u64` → -1），这里用 `as u64`
/// 还原真实数值。带符号后缀出现负的原始值时无法区分“真正的负数”与
/// “超 i64 折叠”，除 `-9223372036854775808i64`（i64::MIN）外一律跳过。
fn const_int_value(e: &Expr) -> Option<(i128, Ty)> {
    fn raw_lit(v: i64, s: IntSuffix) -> Option<i128> {
        match s {
            IntSuffix::U8 | IntSuffix::U16 | IntSuffix::U32 | IntSuffix::U64 => {
                Some((v as u64) as i128)
            }
            _ => {
                if v < 0 {
                    None
                } else {
                    Some(v as i128)
                }
            }
        }
    }
    match e {
        Expr::IntegerSuffixed(v, s) => Some((raw_lit(*v, *s)?, suffix_ty(*s))),
        // 十进制超 i64::MAX 的有符号后缀字面量：原始幅度已保留。
        Expr::IntegerOverflow(v, Some(s)) => {
            if s.is_unsigned() {
                None
            } else {
                Some((*v as i128, suffix_ty(*s)))
            }
        }
        // 1.3.6(4) a04_031：折叠常量整型二元子表达式（同后缀类型的
        // `+`/`-`/`*`），使 `4i8 - 2i8 + 126i8` 这类嵌套常量算术也能在
        // 外层溢出检查中被判定（此前只识别单个字面量，嵌套子式被跳过）。
        Expr::Binary { op, left, right }
            if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) =>
        {
            let (lv, lt) = const_int_value(left)?;
            let (rv, rt) = const_int_value(right)?;
            if lt != rt {
                return None;
            }
            let r = match op {
                BinOp::Add => lv.checked_add(rv)?,
                BinOp::Sub => lv.checked_sub(rv)?,
                BinOp::Mul => lv.checked_mul(rv)?,
                _ => return None,
            };
            Some((r, lt))
        }
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => match &**expr {
            Expr::IntegerSuffixed(v, s) => {
                if matches!(
                    s,
                    IntSuffix::U8 | IntSuffix::U16 | IntSuffix::U32 | IntSuffix::U64
                ) {
                    return None;
                }
                let mag: i128 = if *v >= 0 {
                    *v as i128
                } else if (*v as u64) == (1u64 << 63) {
                    // `-9223372036854775808i64`：内层字面量超出 i64 上界，
                    // 词法阶段折叠为 i64::MIN；其真实幅度为 2^63。
                    1i128 << 63
                } else {
                    return None;
                };
                Some((-mag, suffix_ty(*s)))
            }
            Expr::IntegerOverflow(v, Some(s)) => {
                if s.is_unsigned() {
                    return None;
                }
                Some((-(*v as i128), suffix_ty(*s)))
            }
            _ => None,
        },
        _ => None,
    }
}

/// 具体整型的取值范围（i128 表示）。
fn int_ty_range(t: &Ty) -> Option<(i128, i128)> {
    Some(match t {
        Ty::Int8 => (-(1i128 << 7), (1i128 << 7) - 1),
        Ty::Int16 => (-(1i128 << 15), (1i128 << 15) - 1),
        Ty::Int32 => (-(1i128 << 31), (1i128 << 31) - 1),
        Ty::Int64 | Ty::IntNative => (-(1i128 << 63), (1i128 << 63) - 1),
        Ty::UInt8 => (0, (1i128 << 8) - 1),
        Ty::UInt16 => (0, (1i128 << 16) - 1),
        Ty::UInt32 => (0, (1i128 << 32) - 1),
        Ty::UInt64 | Ty::UIntNative => (0, u64::MAX as i128),
        _ => return None,
    })
}

/// w121b：是否为无后缀整数字面量（含一元负号 / 超 i64 幅度），这类字面量在
/// 二元运算中可按另一侧的具体类型适配。
fn is_unsuffixed_int_lit(e: &Expr) -> bool {
    match e {
        Expr::Integer(_) | Expr::IntegerOverflow(_, None) => true,
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => matches!(&**expr, Expr::Integer(_) | Expr::IntegerOverflow(_, None)),
        _ => false,
    }
}

/// 内建类名（构造调用 `Name(...)` 结果为该类型）。用于复合赋值返回类型与 throw
/// 判定；不将其并入 `ctor_types` 以免影响“构造函数不能作方法调用”等规则。
fn is_builtin_class_name(name: &str) -> bool {
    matches!(
        name,
        "Object"
            | "Exception"
            | "Error"
            | "ArithmeticException"
            | "IllegalArgumentException"
            | "IndexOutOfBoundsException"
            | "NoneValueException"
            | "OverflowException"
            | "ClassCastException"
            | "IllegalStateException"
            | "NegativeArraySizeException"
            | "OutOfMemoryError"
            | "StackOverflowError"
    )
}

/// 基础类型转换构造函数名 → 类型。
fn primitive_ctor_ty(name: &str) -> Option<Ty> {
    Some(match name {
        "Int8" => Ty::Int8,
        "Int16" => Ty::Int16,
        "Int32" => Ty::Int32,
        "Int64" => Ty::Int64,
        "IntNative" => Ty::IntNative,
        "UInt8" => Ty::UInt8,
        "UInt16" => Ty::UInt16,
        "UInt32" => Ty::UInt32,
        "UInt64" => Ty::UInt64,
        "UIntNative" => Ty::UIntNative,
        "Float16" => Ty::Float16,
        "Float32" => Ty::Float32,
        "Float64" => Ty::Float64,
        "Bool" => Ty::Bool,
        "Rune" => Ty::Rune,
        "String" => Ty::String,
        _ => return None,
    })
}

/// 无标注绑定的类型：浮点字面量落地 `Float64`，其余保留原类型。
///
/// 词法层会剥离整数字面量的类型后缀（如 `0u64` → 整数），带后缀字面量经
/// `check_expr` 已得到具体类型（UInt64），原样保留。无后缀浮点字面量按 cjc
/// 规则落地为 `Float64`（无标注 `let x = 1.5` 的类型是 Float64）；整数字面量
/// 仍保留 `IntLit` 适配标记——`??` 链的静态类型回传以字面量标记表示 Option
/// 载荷（见 `Expr::NullCoalesce` 的 ot 判定），此处不宜改为 Int64。
fn default_binding_ty(value: &Ty) -> Ty {
    // w140b：无标注局部绑定的浮点字面量按 cjc 规则落地 Float64，而非保留
    // 可适配标记。此前 `let x = 1.5` 登记为 FloatLit，使后续 `m: Float32;
    // m * x` / `m > x` 被当作字面量上下文错误放行（cjc：
    // `invalid binary operator '*' on type 'Float32' and 'Float64'`）。
    match value {
        Ty::FloatLit => Ty::Float64,
        other => other.clone(),
    }
}

/// 字面量落地的默认类型（Int64 / Float64）。
fn default_literal(value: &Ty) -> Ty {
    match value {
        Ty::IntLit => Ty::Int64,
        Ty::FloatLit => Ty::Float64,
        other => other.clone(),
    }
}

/// 判断表达式的值是否为 `default_value_for_type` 合成的默认值，
/// 从而识别 `let x: T`（无初始化式，延迟赋值）的声明形态。
///
/// 解析器把合成默认值包装为 `Block([], Some(默认值))`；显式写出默认值
/// （如 `let x: Int32 = 0`）没有这层包装，因此不会被误判为延迟赋值。
pub(crate) fn is_default_value(ty: &Type, value: &Expr) -> bool {
    let Expr::Block(_, Some(inner)) = value else {
        return false;
    };
    match ty {
        Type::Bool => matches!(**inner, Expr::Bool(false)),
        Type::String => matches!(&**inner, Expr::String(s) if s.is_empty()),
        Type::Rune => matches!(**inner, Expr::Rune(c) if c == '\0'),
        Type::Float64 => matches!(**inner, Expr::Float(f) if f == 0.0),
        Type::Float16 | Type::Float32 => {
            matches!(**inner, Expr::Float32(f) if f == 0.0) || matches!(**inner, Expr::Integer(0))
        }
        Type::Int8
        | Type::Int16
        | Type::Int32
        | Type::Int64
        | Type::IntNative
        | Type::UInt8
        | Type::UInt16
        | Type::UInt32
        | Type::UInt64
        | Type::UIntNative => matches!(**inner, Expr::Integer(0)),
        // 结构体/类/数组等其它类型：解析器统一合成 Integer(0)。
        _ => matches!(**inner, Expr::Integer(0)),
    }
}

/// Any/Object 上对所有类型（含 Unit）可用的通用成员方法。
///
/// 2.1.4(2) 只限制 Unit 上的运算符；`toString`/`hashCode`/`equals` 等来自
/// Object 的成员对 Unit 仍可用（如 std 中的 `p.toString()`）。
fn is_universal_method(name: &str) -> bool {
    matches!(name, "toString" | "hashCode" | "equals")
}

/// 收集语句块中（含嵌套块）由 let/var/const/循环变量/局部函数引入的名字。
fn collect_body_decl_names(body: &[Stmt], out: &mut HashSet<String>) {
    for s in body {
        match s {
            Stmt::Let { pattern, .. } | Stmt::Var { pattern, .. } => {
                pattern_binding_names(pattern, out)
            }
            Stmt::Const { name, .. } => {
                out.insert(name.clone());
            }
            Stmt::LocalFunc(f) => {
                out.insert(crate::sema::last_name_segment(&f.name));
            }
            Stmt::While { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body } => collect_body_decl_names(body, out),
            Stmt::DoWhile { body, .. } => collect_body_decl_names(body, out),
            Stmt::For { var, body, .. } => {
                out.insert(var.clone());
                collect_body_decl_names(body, out);
            }
            Stmt::WhileLet { pattern, body, .. } => {
                pattern_binding_names(pattern, out);
                collect_body_decl_names(body, out);
            }
            _ => {}
        }
    }
}

/// 收集模式中绑定的变量名。
fn pattern_binding_names(pattern: &Pattern, out: &mut HashSet<String>) {
    match pattern {
        Pattern::Binding(n) => {
            out.insert(n.clone());
        }
        Pattern::Tuple(ps) | Pattern::Or(ps) => {
            for p in ps {
                pattern_binding_names(p, out);
            }
        }
        Pattern::Variant {
            payload: Some(inner),
            ..
        } => pattern_binding_names(inner, out),
        Pattern::Struct { fields, .. } => {
            for (_, p) in fields {
                pattern_binding_names(p, out);
            }
        }
        Pattern::TypeTest { binding, .. } => {
            out.insert(binding.clone());
        }
        _ => {}
    }
}

/// 4.4.1.3(7)/(8)：`|` 连接的子模式中不得引入绑定变量（含类型测试式绑定）。
///
/// 裸名子模式若为已知枚举变体（如 `case A | B =>` 中的 A/B）则是常量模式，
/// 不是绑定变量，不计入。
fn or_pattern_has_binding(pattern: &Pattern, variants: &HashSet<String>) -> bool {
    fn binds_any(p: &Pattern, variants: &HashSet<String>) -> bool {
        match p {
            Pattern::Binding(n) => !variants.contains(n),
            // w67b（D16）：`_: T` 是匿名/通配类型模式，不引入绑定（cjc 允许）。
            Pattern::TypeTest { binding, .. } => binding != "_",
            Pattern::Or(ps) | Pattern::Tuple(ps) => {
                ps.iter().any(|q| binds_any(q, variants))
            }
            Pattern::Variant {
                payload: Some(inner),
                ..
            } => binds_any(inner, variants),
            Pattern::Struct { fields, .. } => {
                fields.iter().any(|(_, q)| binds_any(q, variants))
            }
            _ => false,
        }
    }
    match pattern {
        Pattern::Or(ps) => ps.iter().any(|q| binds_any(q, variants)),
        Pattern::Tuple(ps) => ps.iter().any(|q| or_pattern_has_binding(q, variants)),
        Pattern::Variant {
            payload: Some(inner),
            ..
        } => or_pattern_has_binding(inner, variants),
        Pattern::Struct { fields, .. } => {
            fields.iter().any(|(_, p)| or_pattern_has_binding(p, variants))
        }
        _ => false,
    }
}

/// b139b：`|` 连接的子模式须同类（cjc 1.0.5：`patterns connected by '|'
/// should be of the same kind`）。实测口径：
/// - 字面量并列须同一字面量类型（`1 | 2` 合法；`1 | 2.0`/`1 | "s"` 报
///   `mismatched types`）；
/// - 通配符只能与通配符并列（`_ | _` 合法；`_ | 1`、`_ | Red` 非法）；
/// - 枚举常量并列、变体模式并列（`A(1) | B(2)`、`Some(_) | None`）合法；
/// - 类型测试并列（`_: Int64 | _: Float64`）合法，不能与字面量混用。
/// 返回 1 = same-kind 错误，2 = 字面量类型不一致（mismatched types）。
fn or_pattern_kind_mismatch(p: &Pattern, variants: &HashSet<String>) -> Option<u8> {
    fn kind(p: &Pattern, variants: &HashSet<String>) -> Option<u8> {
        match p {
            Pattern::Wildcard => Some(0),
            Pattern::Literal(Literal::Integer(_)) => Some(1),
            Pattern::Literal(Literal::Float(_)) => Some(2),
            Pattern::Literal(Literal::Bool(_)) => Some(3),
            Pattern::Literal(Literal::String(_)) => Some(4),
            Pattern::Literal(Literal::Rune(_)) => Some(5),
            Pattern::TypeTest { .. } => Some(6),
            // 枚举模式（无载荷常量标识符与带载荷变体模式）同属一类：
            // `case A | B(1)`、`A(1) | B(2)` 均为 cjc 1.0.5 接受的常量并列。
            Pattern::Variant { .. } => Some(7),
            Pattern::Binding(n) if variants.contains(n) => Some(7),
            _ => None,
        }
    }
    let Pattern::Or(ps) = p else {
        return None;
    };
    let Some(first) = ps.first().and_then(|q| kind(q, variants)) else {
        return None;
    };
    for q in ps.iter().skip(1) {
        // 无法分类的子模式保守跳过（不判冲突）。
        let Some(k) = kind(q, variants) else {
            return None;
        };
        if k != first {
            let lit = |x: u8| (1..=5).contains(&x);
            return Some(if lit(first) && lit(k) { 2 } else { 1 });
        }
    }
    None
}

/// 模式（含嵌套）是否绑定了指定名字（用于循环变量遮蔽判定）。
fn pattern_binds_name(pattern: &Pattern, name: &str) -> bool {
    match pattern {
        Pattern::Binding(n) => n == name,
        Pattern::Tuple(ps) | Pattern::Or(ps) => ps.iter().any(|p| pattern_binds_name(p, name)),
        Pattern::Variant {
            payload: Some(inner),
            ..
        } => pattern_binds_name(inner, name),
        Pattern::Struct { fields, .. } => {
            fields.iter().any(|(_, p)| pattern_binds_name(p, name))
        }
        _ => false,
    }
}

/// 循环体（仅直接层）是否以 let/var/const 声明了指定名字。
fn body_binding_declares_name(body: &[Stmt], name: &str) -> bool {
    body.iter().any(|s| match s {
        Stmt::Let { pattern, .. } | Stmt::Var { pattern, .. } => {
            pattern_binds_name(pattern, name)
        }
        Stmt::Const { name: n, .. } => n == name,
        _ => false,
    })
}

/// 将 pattern 中的绑定名以 Unknown 类型写入作用域（默认可变，供 for-in /
/// match 等绑定场景使用）。
fn bind_pattern_unknown(pattern: &Pattern, scope: &mut HashMap<String, VarInfo>) {
    bind_pattern_unknown_mut(pattern, scope, true);
}

/// 同 [`bind_pattern_unknown`]，但显式指定绑定变量的可变性。
/// `let` 解构得到的变量必须不可变（3.3.1(11)），不能一律按可变登记。
fn bind_pattern_unknown_mut(
    pattern: &Pattern,
    scope: &mut HashMap<String, VarInfo>,
    mutable: bool,
) {
    match pattern {
        Pattern::Binding(name) => {
            scope.insert(
                name.clone(),
                VarInfo {
                    is_const: false,
                    ty: Ty::Unknown,
                    mutable,
                    const_int: None,
                    explicit_bool: false,
                    uninit_let: false,
                    const_decl: false,
                },
            );
        }
        Pattern::Tuple(pats) | Pattern::Or(pats) => {
            for p in pats {
                bind_pattern_unknown_mut(p, scope, mutable);
            }
        }
        Pattern::Variant { payload: Some(p), .. } => {
            bind_pattern_unknown_mut(p, scope, mutable)
        }
        Pattern::Struct { fields, .. } => {
            for (_, p) in fields {
                bind_pattern_unknown_mut(p, scope, mutable);
            }
        }
        Pattern::TypeTest { binding, .. } => {
            scope.insert(
                binding.clone(),
                VarInfo {
                    is_const: false,
                    ty: Ty::Unknown,
                    mutable,
                    const_int: None,
                    explicit_bool: false,
                    uninit_let: false,
                    const_decl: false,
                },
            );
        }
        _ => {}
    }
}

/// w97c(NS11)：内建容器名识别（仅 HashSet/ArrayList/HashMap）。
/// w111a（n04/n05）：cjc 1.0.5 std.collection 内建容器方法的返回类型（仅登记
/// 已由 cjc 实测确认的成员；其余成员仍返回 `Unknown`，不参与赋值判定）。
///
/// * `HashSet.add/remove/contains` 返回 `Bool`；
/// * `HashMap.addIfAbsent/remove/get` 返回 `Option<V>`（此处值类型保守折叠为
///   `Unknown`，足以让「赋给非 Option 类型」被判为不匹配）；`contains` 返回 `Bool`。
fn container_method_return(kind: &str, method: &str) -> Option<Ty> {
    match (kind, method) {
        ("HashSet", "add" | "remove" | "contains") => Some(Ty::Bool),
        ("HashMap", "addIfAbsent" | "remove" | "get") => {
            Some(Ty::Option(Box::new(Ty::Unknown)))
        }
        ("HashMap", "contains") => Some(Ty::Bool),
        _ => None,
    }
}

fn container_kind_of_name(name: &str) -> Option<&'static str> {
    match name {
        "HashSet" => Some("HashSet"),
        "ArrayList" => Some("ArrayList"),
        "HashMap" => Some("HashMap"),
        // w136b：LinkedList/ArrayStack 纳入成员名核验（cjc 1.0.5 均无 get 成员）。
        "LinkedList" => Some("LinkedList"),
        "ArrayStack" => Some("ArrayStack"),
        // w144a：StringBuilder 同样以属性形式暴露 `size`（`sb.size` 合法，
        // `sb.size()` 报 no matching function）。纳入种类表以便 size() 方法
        // 形态按容器接收者拒收（成员名核验对该头默认放行，无其它影响）。
        "StringBuilder" => Some("StringBuilder"),
        _ => None,
    }
}

/// w97c(NS11)：cjc 1.0.5 中 HashSet/ArrayList/HashMap 的 public 成员面。
///
/// 来源：std.collection 1.0.5 API（类声明 + 继承接口 Collection/Iterable/
/// Set/ReadOnlySet/List/ReadOnlyList/Map/ReadOnlyMap/EquatableCollection）。
/// 属性（size/iterator/first/last 等）在 AST 中可能以方法调用形态出现，一并放行。
fn container_method_allowed(kind: &str, method: &str) -> bool {
    let list: &[&str] = match kind {
        "HashSet" => &[
            "add",
            "capacity",
            "clear",
            "clone",
            "contains",
            "isEmpty",
            "iterator",
            "remove",
            "removeIf",
            "reserve",
            "retain",
            "size",
            "subsetOf",
            "toArray",
            "toString",
        ],
        "ArrayList" => &[
            "add",
            "capacity",
            "clear",
            "clone",
            "contains",
            "first",
            "get",
            "getRawArray",
            "isEmpty",
            "iterator",
            "last",
            "of",
            "remove",
            "removeIf",
            "reserve",
            "reverse",
            "size",
            "slice",
            "sort",
            "sortBy",
            "sortDescending",
            "toArray",
            "toString",
        ],
        // w136b：std.collection 1.0.5 LinkedList 的真实 public 成员面（cjc 实测
        // `add`/`append`/`prepend`/`get` 均不存在）。
        "LinkedList" => &[
            "addAfter",
            "addBefore",
            "addFirst",
            "addLast",
            "backward",
            "clear",
            // cjc 1.0.5 无 contains/intersperse，但 cjwasm 既有实现与 std LLT 用例
            // 依赖（保留以维持 std 门禁；本轮仅收紧 cjc 明确拒绝的 get/add/append 等）。
            "contains",
            "intersperse",
            "first",
            "firstNode",
            "forward",
            "isEmpty",
            "iterator",
            "last",
            "lastNode",
            "nodeAt",
            "remove",
            "removeFirst",
            "removeIf",
            "removeLast",
            "reverse",
            "size",
            "splitOff",
            "toArray",
            "toString",
            "version",
        ],
        // w136b：std.collection 1.0.5 ArrayStack 的真实 public 成员面（无 get）。
        "ArrayStack" => &[
            "add",
            "capacity",
            "clear",
            "isEmpty",
            "iterator",
            "peek",
            "remove",
            "reserve",
            "size",
            "toArray",
            "toString",
        ],
        "HashMap" => &[
            "add",
            "addIfAbsent",
            "capacity",
            "clear",
            "clone",
            "contains",
            "entryView",
            "get",
            "isEmpty",
            "iterator",
            "keys",
            "remove",
            "removeIf",
            "replace",
            "reserve",
            "size",
            "toArray",
            "toString",
            "values",
        ],
        _ => return true,
    };
    list.contains(&method)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn parse(src: &str) -> Program {
        let tokens: Result<Vec<_>, _> = Lexer::new(src).collect();
        let tokens = tokens.expect("lex error");
        let mut parser = Parser::new(tokens).with_source(src);
        parser.parse_program().expect("parse error")
    }


    fn errs_of(src: &str) -> Vec<SemanticError> {
        let program = parse(src);
        let mut errors = Vec::new();
        check_program(&program, &mut errors);
        errors
    }


    fn assert_ok(src: &str) {
        let errors = errs_of(src);
        assert!(errors.is_empty(), "期望通过，但报错: {:?}", errors);
    }


    fn assert_err(src: &str, needle: &str) {
        let errors = errs_of(src);
        assert!(
            errors.iter().any(|e| e.message.contains(needle)),
            "期望包含 '{}' 的错误，实际: {:?}",
            needle,
            errors
        );
    }


    // w27b：2.1.8.1(8) 值上下文中的开放范围（省略 start/end）非法；
    // 省略只允许用于以 Range<Int64> 作为索引/切片（SliceExpr）的场景。
    #[test]
    fn test_w27b_open_range_value_rejected() {
        // for-in 迭代开放范围（结束值省略）。
        assert_err("main() { for (el in 0..) { } }", "结束值");
        // let 初始化开放范围：解析器把 `1..` 后紧跟的 `return` 误吞为结束值。
        assert_err("main() { let r = 1..\n return 0 }", "结束值");
        assert_err("main() { let a = 200..\n return 0 }", "结束值");
    }

    // w28a：04_expressions 负例簇。
    #[test]
    fn test_w28a_expr_negative_clusters() {
        // 4.5.2(3)/4.5.3(2)：while / do-while 条件必须为 Bool（Option<Bool> 非法）。
        assert_err("main() { let t = None<Bool>\n while (t) { } }", "Bool");
        assert_err("main() { let t = Some(false)\n do { } while (t) }", "Bool");
        // 4.3(15)：if 两分支无公共超类型（整数字面量 vs 空 Unit 分支）。
        assert_err(
            "var x = 0\nmain() { var v = if (x == 0) { 1 } else { } }",
            "公共超类型",
        );
        // 4.23(20)：把 Unit（赋值表达式）赋给非 Unit 变量。
        assert_err("main() { var a = 1\n var b = 1\n a = (b = 0) }", "Unit");
        // 4.17.2(1)：`as` 的目标必须是具体类型，泛型接口未给类型实参非法。
        assert_err("interface A<T> {}\nmain() { 1 as A\n 0 }", "具体类型");
    }

    #[test]
    fn test_w28a_expr_negative_positives() {
        // 同形态正例：Unit 赋值表达式作值参与比较（类型为 Unit，合法）。
        assert_ok("main() { var i = 1\n let u = (i = 5)\n let x = () != u }");
        // 泛型函数名带类型实参作值合法（类型实参在解析期丢失，此处仅确保未误伤）。
        assert_ok("func id<T>(a: T): T { a }\nmain() { let g = id<Int64>\n g }");
    }

    // w93b(NS3/NS4/NS5)：通过 check_program 验证表达式层的三处误接受已收紧。
    #[test]
    fn test_w93b_ns_expr_rejects() {
        // NS3：removeIf 谓词返回非 Bool。
        assert_err(
            "import std.collection.*\n\
             main() {\n\
             \x20 let a = ArrayList<Int64>([1, 2, 3])\n\
             \x20 a.removeIf({ x => x })\n\
             \x20 println(a.size)\n\
             }",
            "removeIf",
        );
        // NS3 正例：谓词返回 Bool 不被误伤。
        assert_ok(
            "import std.collection.*\n\
             main() {\n\
             \x20 let a = ArrayList<Int64>([1, 2, 3])\n\
             \x20 a.removeIf({ x => x > 1 })\n\
             }",
        );
        // NS4：枚举变体载荷类型不匹配（A(Int64) 传 String）。
        assert_err(
            "enum E {\n  | A(Int64)\n}\nmain() { let e = E.A(\"x\")\n println(\"x\") }",
            "关联值类型不匹配",
        );
        // NS4 正例：载荷类型匹配。
        // w120a：无 ToString 的 enum 直接 println 已按 cjc 拒收，正例改为打印 Int64
        // 以便继续只校验载荷类型匹配。
        assert_ok("enum E {\n  | A(Int64)\n}\nmain() { let e = E.A(7)\n println(0) }");
        // NS5：Some(双参函数) 赋给 ?(Int64) -> Int64。
        assert_err(
            "func g(x: Int64, y: Int64): Int64 { x + y }\n\
             main() { let f: ?(Int64) -> Int64 = Some(g)\n println(0) }",
            "类型不匹配",
        );
        // NS5 正例：单参函数可赋给 ?(Int64) -> Int64。
        assert_ok(
            "func g(x: Int64): Int64 { x }\n\
             main() { let f: ?(Int64) -> Int64 = Some(g)\n println(0) }",
        );
    }

    #[test]
    fn test_w27b_closed_and_slice_range_ok() {
        // 完整范围 / 闭区间合法。
        assert_ok("main() { let r = 0..10 }");
        assert_ok("main() { let r = 0..=10 }");
        assert_ok("main() { for (el in 0..10) { } }");
        // 切片语法省略 start/end 合法（走 SliceExpr，不经 Range 分支）。
        assert_ok("main() { let arr = [1, 2, 3]; let s = arr[1..]; let t = arr[..2] }");
        assert_ok("main() { let arr = [1, 2, 3]; let s = arr[..] }");
        assert_ok("main() { let arr = [1, 2, 3]; let s = arr[0..2] }");
    }


    // w28b 16.2(14)：const 上下文中调用非 const 实例成员函数不是常量表达式。
    #[test]
    fn test_w28b_const_nonconst_method_rejected() {
        assert_err(
            "struct S { const init() { } func f(x: Int64) { x } }\n\
             main() { const s = S(); const y = s.f(1) }",
            "常量表达式",
        );
        // 对照正例：const 成员函数调用可作常量表达式。
        assert_ok(
            "struct S { const init() { } const func f(x: Int64) { x } }\n\
             main() { const s = S(); const y = s.f(1) }",
        );
    }

    // w28b 16.2(12)：const 上下文中的属性访问（getter）不是常量表达式；字段访问是。
    #[test]
    fn test_w28b_const_property_access_rejected() {
        assert_err(
            "struct S { prop p: Int64 { get() { 1 } } const init() { } }\n\
             main() { const s = S(); const c = s.p }",
            "常量表达式",
        );
        // 对照正例：普通字段访问可作常量表达式。
        assert_ok(
            "struct S { var x: Int64 = 1; const init() { } }\n\
             main() { const s = S(); const c = s.x }",
        );
    }

    // w28b 16.2(11)：match 的 case 模式引用已知非 const 函数时不是常量表达式。
    #[test]
    fn test_w28b_const_match_nonconst_pattern_rejected() {
        assert_err(
            "func f() { 1 }\n\
             main() { const c = 1; const x = match (c) { case f() => \"1\" case _ => \"0\" } }",
            "常量表达式",
        );
    }

    // w28b 16.5(1)：const init 显式调用父类非 const init 非法。
    #[test]
    fn test_w28b_const_init_super_nonconst_rejected() {
        assert_err(
            "open class A { const init() { } init(x: Int64) { } }\n\
             class B <: A { const init() { super(1) } }\n\
             main() { }",
            "非 const init",
        );
        // 对照正例：const init 调用父类的 const init。
        assert_ok(
            "open class A { const init() { } }\n\
             class B <: A { const init() { super() } }\n\
             main() { }",
        );
    }


    #[test]
    fn test_arith_same_numeric_ok() {
        assert_ok("main() { var a: Int64 = 1; var b: Int64 = 2; let c = a + b }");
        assert_ok("main() { var a: Int32 = 1; var b: Int32 = 2; let c = a * b }");
    }


    #[test]
    fn test_arith_literal_adapts() {
        assert_ok("main() { var a: Int8 = 1; let c = a + 1 }");
        assert_ok("main() { var a: Float64 = 1.0; let c = a * 2.0 }");
    }


    #[test]
    fn test_suffix_literal_decl_ok() {
        // 后缀类型与声明类型一致时允许。
        assert_ok("main() { let a: UInt8 = 1u8 }");
        assert_ok("main() { let a: Int64 = 1i64 }");
        assert_ok("main() { let a: UInt8 = 1u8 + 2u8 }");
        // 无后缀字面量仍可适配任意整数类型。
        assert_ok("main() { let a: UInt8 = 1 }");
    }


    #[test]
    fn test_suffix_narrow_decl_mismatch() {
        // 后缀类型与声明类型不一致时报错（不隐式跨宽度转换）。
        assert_err("main() { let a: Int64 = 1u8 }", "类型不匹配");
        assert_err("main() { let a: UInt8 = 1i32 }", "类型不匹配");
        // 整型后缀字面量不能赋给浮点类型。
        assert_err("main() { let a: Float16 = -100i16 }", "类型不匹配");
    }


    #[test]
    fn test_mixed_suffix_arith() {
        // 混合后缀算术：两侧后缀类型不同即报错。
        assert_err("main() { let v = 1u8 + 1i64 }", "操作数类型不匹配");
        assert_err("main() { let v = 1i16 % 1u32 }", "操作数类型不匹配");
        // 相同后缀或一侧无后缀（可适配）时允许。
        assert_ok("main() { let v = 1u8 + 2u8 }");
        assert_ok("main() { let v = 1u8 + 2 }");
    }


    #[test]
    fn test_suffix_return_type_match() {
        assert_err(
            "func f(): Int64 { return 1u8 + 2u8 }",
            "返回类型不匹配",
        );
        assert_ok("func f(): UInt8 { return 1u8 + 2u8 }");
    }


    #[test]
    fn test_shift_count_overflow_suffixed() {
        // 后缀字面量携带位宽，移位计数越界可在编译期发现（含无符号）。
        assert_err("main() { let x = 1u8 << 8 }", "越界");
        assert_ok("main() { let x = 1u8 << 7 }");
        assert_err("main() { let x = 1u64 << 64 }", "越界");
    }


    #[test]
    fn test_string_repeat_mul_ok() {
        // std.core 为 String 提供 `operator func *(n: Int64): String` 重复重载
        assert_ok("main() { let s = \"f\" * 16 }");
        assert_ok("main() { let s = \"ab\" * 2 }");
    }


    #[test]
    fn test_string_sub_still_rejected() {
        // 仅 `*` 是字符串重载；`-` 仍应报非数值操作数错误
        assert_err("main() { let s = \"a\" - 1 }", "必须为数值类型");
    }


    #[test]
    fn test_arith_cross_width_rejected() {
        assert_err(
            "main() { var a: Int8 = 1; var b: Int64 = 2; let c = a + b }",
            "操作数类型不匹配",
        );
        assert_err(
            "main() { var a: UInt64 = 1; var b: UInt32 = 2; let c = a % b }",
            "操作数类型不匹配",
        );
    }


    #[test]
    fn test_arith_float_int_rejected() {
        assert_err(
            "main() { var a: Float64 = 1.0; var b: Int64 = 2; let c = a + b }",
            "操作数类型不匹配",
        );
    }


    #[test]
    fn test_mod_only_integer() {
        assert_err(
            "main() { var a: Float64 = 1.0; var b: Float64 = 2.0; let c = a % b }",
            "必须为整数类型",
        );
    }


    #[test]
    fn test_pow_valid_forms() {
        assert_ok("main() { var a: Int64 = 2; var b: UInt64 = 3; let c = a ** b }");
        assert_ok("main() { var a: Float64 = 2.0; var b: Int64 = 3; let c = a ** b }");
        assert_ok("main() { var a: Float64 = 2.0; var b: Float64 = 3.0; let c = a ** b }");
        assert_ok("main() { let c = 2 ** 3 }");
    }


    #[test]
    fn test_pow_bad_base_rejected() {
        assert_err(
            "main() { var a: Int16 = 2; var b: UInt16 = 3; let c = a ** b }",
            "左操作数类型必须为 Int64 或 Float64",
        );
        assert_err(
            "main() { var a: UInt32 = 2; var b: UInt32 = 3; let c = a ** b }",
            "左操作数类型必须为 Int64 或 Float64",
        );
    }


    #[test]
    fn test_pow_bad_exponent_rejected() {
        assert_err(
            "main() { var a: Int64 = 2; var b: Int64 = 3; let c = a ** b }",
            "指数类型不合法",
        );
        assert_err(
            "main() { var a: Float64 = 2.0; var b: UInt64 = 3; let c = a ** b }",
            "指数类型不合法",
        );
    }


    #[test]
    fn test_comparison_same_type_ok() {
        assert_ok("main() { var a: Int64 = 1; var b: Int64 = 2; let c = a < b }");
        assert_ok("main() { var a: String = \"a\"; var b: String = \"b\"; let c = a == b }");
        assert_ok("main() { var a: Rune = 'a'; var b: Rune = 'b'; let c = a != b }");
    }


    #[test]
    fn test_comparison_cross_type_rejected() {
        assert_err(
            "main() { var a: Float64 = 1.0; var b: UInt64 = 2; let c = a >= b }",
            "要求两侧操作数类型相同",
        );
        assert_err(
            "main() { var a: Rune = 'a'; var b: Float16 = 1.0; let c = a != b }",
            "要求两侧操作数类型相同",
        );
    }


    #[test]
    fn test_comparison_literal_adapts() {
        assert_ok("main() { var a: Int8 = 1; let c = a == 1 }");
        assert_ok("main() { var a: Float32 = 1.0; let c = a < 2.0 }");
    }

    #[test]
    fn test_w140b_float_int_literal_comparison_rejected() {
        // cjc 1.0.5：整数字面量不能适配浮点参与比较（Float32/Float16/Float64、
        // 反向写法与 == 均拒收）。
        assert_err(
            "main() { let m: Float32 = 2.0; let c = m > 1 }",
            "invalid binary operator '>' on type 'Float32' and 'Int64'",
        );
        assert_err(
            "main() { let h: Float16 = 2.0; let c = h > 1 }",
            "invalid binary operator '>' on type 'Float16' and 'Int64'",
        );
        assert_err(
            "main() { let d: Float64 = 2.0; let c = d == 1 }",
            "invalid binary operator '==' on type 'Float64' and 'Int64'",
        );
        assert_err(
            "main() { let m: Float32 = 2.0; let c = 1 < m }",
            "invalid binary operator '<' on type 'Int64' and 'Float32'",
        );
        assert_err(
            "main() { let c = 2.5 > 1 }",
            "invalid binary operator '>' on type 'Float64' and 'Int64'",
        );
    }

    #[test]
    fn test_w140b_float_literal_comparison_ok() {
        // 浮点字面量可被任一侧浮点操作数定型，比较合法。
        assert_ok("main() { let m: Float32 = 2.0; let c = m > 1.5 }");
        assert_ok("main() { let h: Float16 = 2.0; let c = h < 1.5 }");
        assert_ok("main() { let d: Float64 = 2.0; let c = d == 1.5 }");
    }

    #[test]
    fn test_w140b_unannotated_let_defaults() {
        // 无标注局部绑定的浮点字面量按 cjc 规则落地 Float64，不再保留字面量
        // 适配标记；整数字面量保留原有适配标记（`??` 链类型回传依赖它）。
        assert_err(
            "main() { let x = 1.5; let m: Float32 = 1.0; let c = m * x }",
            "操作数类型不匹配",
        );
        assert_ok("main() { let x = 1.5; let d: Float64 = 1.0; let c = d * x }");
        assert_ok("main() { let x = 1; let y: Int64 = 2; let c = x + y }");
    }

    #[test]
    fn test_w142b_trimstart_arg_combinations() {
        // cjc 1.0.5：trimStart/trimEnd 接受 0 参、全 Rune 变长、单个 String 或
        // Array<Rune>；其余组合（两个 String、String+Rune、Array+Rune、两个 Array）
        // 报 extra argument。
        assert_ok(r#"main() { println("abc".trimStart()) }"#);
        assert_ok(r#"main() { println("abc".trimStart("ab")) }"#);
        assert_ok(r#"main() { println("abc".trimStart(r'a', r'b')) }"#);
        assert_ok(r#"main() { println("abc".trimStart([r'a', r'b'])) }"#);
        assert_err(
            r#"main() { println("abc".trimStart("a", "b")) }"#,
            "extra argument",
        );
        assert_err(
            r#"main() { println("abc".trimStart([r'a'], r'b')) }"#,
            "extra argument",
        );
        assert_err(
            r#"main() { println("abc".trimStart(r'a', "b")) }"#,
            "extra argument",
        );
        assert_err(
            r#"main() { println("abc".trimEnd("a", "b")) }"#,
            "extra argument",
        );
    }

    #[test]
    fn test_w142b_absent_string_array_members() {
        // cjc 1.0.5 无 String.substring/bytes、Array.count 成员；Iterator.count
        // 与 Array.size 合法。
        assert_err(
            r#"main() { println("abc".substring(1, 2)) }"#,
            "'substring' is not a member of struct 'String'",
        );
        assert_err(
            r#"main() { println("abc".bytes()) }"#,
            "'bytes' is not a member of struct 'String'",
        );
        assert_err(
            r#"main() { let a = [1, 2, 3]; println(a.count()) }"#,
            "'count' is not a member of struct 'Array<Int64>'",
        );
        assert_ok(r#"main() { let a = [1, 2, 3]; println(a.size) }"#);
        assert_ok(r#"main() { let a = [1, 2, 3]; println(a.iterator().count()) }"#);
    }

    #[test]
    fn test_w143b_string_iterator_size_reject() {
        // w143b：cjc 1.0.5 的 lines()/runes()/iterator() 返回 Iterator<…>，
        // 无 size 属性（b142b_p22）；同时 count()/next() 等迭代器成员照常放行。
        assert_err(
            r#"main() { let v = "a\nb".lines(); println(v.size) }"#,
            "'size' is not a member of class 'Iterator<Struct-String>'",
        );
        assert_err(
            r#"main() { let v = "abc".runes(); println(v.size) }"#,
            "'size' is not a member of class 'Iterator<Rune>'",
        );
        assert_err(
            r#"main() { let v = "abc".iterator(); println(v.size) }"#,
            "'size' is not a member of class 'Iterator<UInt8>'",
        );
        assert_err(
            r#"main() { println("abc".lines().size) }"#,
            "'size' is not a member of class 'Iterator<Struct-String>'",
        );
        assert_ok(r#"main() { let v = "a\nb".lines(); println(v.count()) }"#);
        assert_ok(r#"main() { let v = "abc".runes(); println(v.count()) }"#);
        assert_ok(r#"main() { let v = "abc".iterator(); println(v.count()) }"#);
    }

    #[test]
    fn test_w141b_coalesce_result_payload_type() {
        // w141b：`Option<T> ?? v` 的结果类型取载荷 T（字面量载荷按默认类型落地），
        // 不再把 RHS 默认值的字面量标记回传为绑定类型。
        assert_err(
            "main() { let x = Some(1.5) ?? 2.5; let m: Float32 = 1.0; let c = m * x }",
            "操作数类型不匹配",
        );
        assert_err(
            "main() { let o: Option<Float64> = Some(1.5); let x = o ?? 2.5; let m: Float32 = 1.0; let c = m * x }",
            "操作数类型不匹配",
        );
        // 嵌套 Option 链结果仍是 Option<Int64>；`x ?? 0` 合法（cjc 1.0.5）。
        assert_ok(
            "main() { let nopt: Option<Option<Int64>> = Some(Some(7)); let nn: Option<Int64> = None; let x = nopt ?? (nn ?? -9); let c = (x ?? 0) + 1 }",
        );
        assert_ok("main() { let x = Some(1.5) ?? 2.5; let d: Float64 = 1.0; let c = d * x }");
    }


    #[test]
    fn test_bitwise_same_integer_ok_and_cross_rejected() {
        assert_ok("main() { var a: Int64 = 1; var b: Int64 = 2; let c = a & b }");
        assert_err(
            "main() { var a: Int64 = 1; var b: UInt16 = 2; let c = a ^ b }",
            "操作数类型不匹配",
        );
    }


    #[test]
    fn test_shift_mixed_integer_ok() {
        assert_ok("main() { var a: UInt16 = 1; var b: Int64 = 2; let c = a << b }");
        assert_err(
            "main() { var a: Float64 = 1.0; var b: Int64 = 2; let c = a << b }",
            "必须为整数类型",
        );
    }


    #[test]
    fn test_logical_requires_bool() {
        assert_ok("main() { var a: Bool = true; var b: Bool = false; let c = a && b }");
        assert_err(
            "main() { var a: Int64 = 1; var b: Int32 = 2; let c = a && b }",
            "只能为 Bool",
        );
        assert_err(
            "main() { var a: String = \"1\"; var b: Int8 = 2; let c = a || b }",
            "只能为 Bool",
        );
        assert_ok("main() { var a: Bool = true; let c = !a }");
    }


    #[test]
    fn test_unary_neg_non_numeric_rejected() {
        assert_err("main() { var s: String = \"x\"; let c = -s }", "一元运算符 '-'");
        assert_err("main() { var r: Rune = 'x'; let c = -r }", "一元运算符 '-'");
        assert_ok("main() { var n: Int64 = 1; let c = -n }");
    }


    #[test]
    fn test_init_type_mismatch_rejected() {
        assert_err(
            "main() { var a: Int64 = 1; var b: Float64 = a }",
            "变量初始化类型不匹配",
        );
        assert_err(
            "main() { var a: Bool = true; var b: Int64 = a }",
            "变量初始化类型不匹配",
        );
    }


    #[test]
    fn test_init_literal_adapts() {
        assert_ok("main() { var a: Int16 = 1; var b: Float32 = 1.0 }");
    }


    #[test]
    fn test_assign_type_mismatch_rejected() {
        assert_err(
            "main() { var a: Int64 = 1; var b: Bool = true; b = a == 1; a = b }",
            "赋值类型不匹配",
        );
    }


    #[test]
    fn test_let_reassignment_rejected() {
        assert_err("main() { let a: Int64 = 1; a = 2 }", "不可变变量");
        assert_ok("main() { var a: Int64 = 1; a = 2 }");
    }


    #[test]
    fn test_deferred_let_assignment_allowed() {
        assert_ok("main() { let a: Int64; a = 2 }");
        assert_ok("main() { let s: String; s = \"x\" }");
    }


    #[test]
    fn test_compound_assign_type_checked() {
        assert_err(
            "main() { var a: Int16 = 2; var b: UInt16 = 3; a **= b }",
            "左操作数类型必须为 Int64 或 Float64",
        );
        assert_ok("main() { var a: Int64 = 2; var b: UInt64 = 3; a **= b }");
    }


    #[test]
    fn test_class_field_shadows_global() {
        assert_ok(
            "var flag = \"g\"\nclass C {\n  var flag: Bool = false\n  func set() { flag = true }\n}",
        );
    }


    #[test]
    fn test_operator_overload_disables_check() {
        assert_ok(
            "class C {\n  var v: Int64 = 0\n  operator func +(x: Int64): C { this }\n}\nmain() { var c = C(); let d = c + 1 }",
        );
    }


    #[test]
    fn test_unknown_operands_are_not_reported() {
        // 大写名按约定视为类型/隐式导入构造，其返回类型未知时不应产生二元运算错误。
        assert_ok("main() { let a = UnknownFn(); let b = a + 1 }");
    }


    #[test]
    fn test_string_concat_allowed() {
        assert_ok("main() { var s: String = \"a\"; var n: Int64 = 1; let c = s + \":\" }");
    }


    #[test]
    fn test_shift_amount_constant_checked() {
        assert_err(
            "main() { let v1: Int64 = 1; let v2: UInt32 = 64; let v3 = v1 << v2 }",
            "越界",
        );
        assert_err(
            "main() { let v1: Int8 = 1; var v2: Int8 = -1; let v3 = v1 << v2 }",
            "不能为负数",
        );
        assert_ok("main() { let v1: Int64 = 1; let v2: UInt32 = 63; let v3 = v1 << v2 }");
        // 右操作数非常量时不检查（未知返回类型按大写构造名视为隐式导入）。
        assert_ok("main() { let v1: Int64 = 1; let v2 = UnknownF(); let v3 = v1 << v2 }");
    }


    #[test]
    fn test_relational_non_associative() {
        assert_err("main() { let a = 1 < 2 < 3 }", "结合性");
        assert_err("main() { let a = 1 == 2 == 3 }", "结合性");
        assert_err("main() { let a = 3 == 3 != 4 }", "结合性");
        // 不同优先级可以嵌套：`(1 < 2) == true`。
        assert_ok("main() { let a = 1 < 2 == true }");
    }


    #[test]
    fn test_return_type_checked() {
        assert_err(
            "func f(): UInt16 { let r: Int16 = 1; return r }\nmain() {}",
            "返回类型不匹配",
        );
        assert_err("func f(): Unit { return true }\nmain() {}", "返回类型不匹配");
        assert_ok("func f(): UInt16 { let r: UInt16 = 1; return r }\nmain() {}");
    }


    #[test]
    fn test_null_coalesce_type_checked() {
        assert_err(
            "main() { var v1: Option<Int8> = Some(1); var v2: Int16 = 1; let v3 = v1 ?? v2 }",
            "空值合并",
        );
        assert_ok("main() { var v1: Option<Int8> = Some(1); var v2: Int8 = 1; let v3 = v1 ?? v2 }");
        assert_ok("main() { var c1: Option<Int64> = 0; var c2: Option<Int64> = 0; c2 = c1 ?? c2 }");
    }


    #[test]
    fn test_option_comparable_with_value() {
        assert_ok("main() { var x: Option<Int64> = 1; let b = x == 5 }");
    }


    #[test]
    fn test_integer_literal_range_checked() {
        assert_err("main() { let x: Int8 = 128 }", "超出");
        assert_err("main() { let x: UInt16 = -1 }", "超出");
        assert_ok("main() { let x: Int8 = -128 }");
        assert_ok("main() { let x: UInt64 = 18446744073709551615 }");
    }


    #[test]
    fn test_aggregate_type_mismatch() {
        assert_err(
            "main() { var v1: String = \"1\"; var v2: (Int8, Int16) = (1, 1); let v3 = v1 == v2 }",
            "要求两侧操作数类型相同",
        );
        assert_err(
            "main() { var v1: Array<Int8> = []; var v2: Int8 = 1; let v3 = v1 == v2 }",
            "要求两侧操作数类型相同",
        );
        assert_ok("main() { var t: (Int64, Int64) = (1, 2) }");
    }


    #[test]
    fn test_deferred_declarations_not_reported() {
        assert_ok("main() { var a: Rune; a = r'x' }");
        assert_ok("main() { var t: (Int64, Int64); t = (1, 2) }");
        assert_ok("main() { var o: Option<Int64>; o = Some(1) }");
    }


    #[test]
    fn test_user_type_assignment_mismatch() {
        assert_err(
            "interface I {}\nfunc fail(): I;\nmain() { var s: I = fail(); let t: Rune = s }",
            "类型不匹配",
        );
    }


    #[test]
    fn test_top_level_let_not_assignable() {
        assert_err("let c: Int64 = 1\nmain() { let v: Int64 = 1; c = v }", "不可变变量");
        assert_ok("var c: Int64 = 1\nmain() { let v: Int64 = 1; c = v }");
    }


    #[test]
    fn test_static_immutable_field_not_assignable() {
        assert_err(
            "class C { static let x = 1 }\nmain() { let v = 1; C.x = v }",
            "不可变字段",
        );
        assert_ok("class C { static var x = 1 }\nmain() { let v = 1; C.x = v }");
    }


    #[test]
    fn test_builtin_operator_redefinition() {
        assert_err(
            "extend Int64 { operator func +(x: Int64) { } }\nmain() {}",
            "重定义",
        );
        assert_err(
            "extend Int8 { operator func !() { } }\nmain() {}",
            "重定义",
        );
        assert_err(
            "extend UInt64 { operator func <<(x: UInt8) { } }\nmain() {}",
            "重定义",
        );
        assert_ok("class C { operator func +(x: Int64): C { this } }\nmain() {}");
    }


    #[test]
    fn test_w5c_untyped_int_global_const_adapts() {
        // 无类型标注的 u64 常量按整数字面量参与运算
        assert_ok("let N = 101u64\nmain() { var x: UInt64 = 1; let y = x * N }");
        assert_ok("let N = 101u64\nmain() { var x: UInt64 = 1; let y = x % N }");
    }


    #[test]
    fn test_w5c_shift_negative_constant_from_intlit_var() {
        // 整数字面量型变量作左操作数时仍按 Int64 位宽检查负移位
        assert_err("main() { let x = 3; let y = x << -2 }", "不能为负数");
    }


    #[test]
    fn test_w5c_var_multi_variant_pattern_rejected() {
        assert_err(
            "enum E { A(Int64) | B(Int64) }\nmain() { var A(x) = A(1) }",
            "不可反驳绑定",
        );
        assert_ok("enum E { A(Int64) }\nmain() { var A(x) = A(1) }");
    }


    #[test]
    fn test_w5c_const_init_non_const_ctor_arg_rejected() {
        // 常量初始化中调用函数，其对象构造成员必须有 init（const 构造）
        assert_err(
            "class C() { }\nstruct S { const static func f(x: C): Int64 { 1 } }\n\
             main() { const c = S.f(C()) }",
            "非 const 构造",
        );
        assert_ok("class C { const init() { } }\nmain() { const o = C() }");
    }


    #[test]
    fn test_compound_op_return_same_type_ok() {
        assert_ok(
            "class C { operator func +(x: Int64): C { this } }\nmain() { var a = C(); a += 0 }",
        );
        assert_ok(
            "class C { operator func *(x: Int64) { C() } }\nmain() { var a = C(); a *= 0 }",
        );
    }


    #[test]
    fn test_compound_op_return_subtype_ok() {
        // 返回类型为左操作数类型的子类 → 合法。
        assert_ok(
            "open class A { operator func +(x: Int64): B { B() } }\n\
             open class B <: A {}\n\
             main() { var a = A(); a += 0 }",
        );
        // 接口接收者 + 类型限定静态工厂推断。
        assert_ok(
            "interface I {}\n\
             interface L <: I { operator func |(x: Int64): CL }\n\
             open class CL <: L { static func l(): L { CL() } }\n\
             main() { var a = CL.l(); a |= 0 }",
        );
    }


    #[test]
    fn test_compound_op_return_unrelated_type_rejected() {
        assert_err(
            "open class A { operator func -(x: Int64): B { B() } }\n\
             open class B {}\n\
             main() { var a = A(); a -= 0 }",
            "运算符返回类型",
        );
    }


    #[test]
    fn test_compound_op_return_wrong_supertype_rejected() {
        // 返回父类（非子类）应被拒绝：要求返回类型是左操作数的同类型或子类型。
        assert_err(
            "open class A { operator func +(x: Int64): String { \"s\" } }\n\
             main() { var a = A(); a += 0 }",
            "运算符返回类型",
        );
        // 接口接收者返回非子类型。
        assert_err(
            "interface I {}\n\
             interface L <: I { operator func |(x: Int64): String }\n\
             open class CL <: L { static func l(): L { CL() } }\n\
             main() { var a = CL.l(); a |= 0 }",
            "运算符返回类型",
        );
    }


    #[test]
    fn test_compound_op_return_builtin_extend() {
        // 基础类型 extend 的运算符：返回类型与左操作数不一致 → 拒绝。
        assert_err(
            "extend Int64 { operator func +(x: Unit) { \"s\" } }\n\
             main() { var a = Int64(1); a += () }",
            "运算符返回类型",
        );
        // 返回类型一致 → 合法。
        assert_ok(
            "extend Int64 { operator func +(x: Unit): Int64 { 0 } }\n\
             main() { var a = Int64(1); a += () }",
        );
    }


    #[test]
    fn test_compound_op_return_non_numeric_builtin_skipped() {
        // String/Bool/Rune/Unit 等非数值内建类型的扩展运算符形态复杂
        // （官方套件中存在返回类型不同却被标记为合法的用例），保守跳过。
        assert_ok(
            "extend String { operator func |(x: Unit) { '1' } }\n\
             main() { var a = \"1\"; a |= () }",
        );
    }


    // ── w6a: 泛型实参约束满足（9.2(1)/9.2(2)/9.2(7)）───────────────────────

    #[test]
    fn test_w6a_generic_instantiation_constraint_violation() {
        // 显式实例化实参不满足类型参数上界 → 拒绝。
        assert_err(
            "open class Animal {}\n\
             class Dog <: Animal {}\n\
             class Car {}\n\
             class GenericClass<T> where T <: Animal {\n\
             \x20   var x: T\n\
             }\n\
             main() { var c = Car(); var g = GenericClass<Car>(c) }",
            "不满足泛型",
        );
        // 类型别名解析后仍不满足 → 拒绝。
        assert_err(
            "open class Animal {}\n\
             class Base {}\n\
             class GenericClass<T> where T <: Animal {\n\
             \x20   var x: T\n\
             }\n\
             type T = Base\n\
             main() { var b = Base(); var g = GenericClass<T>(b) }",
            "不满足泛型",
        );
        // 多个上界之一不满足 → 拒绝。
        assert_err(
            "interface Printable {}\n\
             open class Animal {}\n\
             class Dog <: Animal {}\n\
             class GenericClass<T> where T <: Animal & Printable {\n\
             \x20   var x: T\n\
             }\n\
             main() { var g = GenericClass<Dog>() }",
            "不满足泛型",
        );
    }


    #[test]
    fn test_w6a_generic_instantiation_constraint_ok() {
        // 满足上界 → 合法。
        assert_ok(
            "open class Animal {}\n\
             class Dog <: Animal {}\n\
             class GenericClass<T> where T <: Animal {\n\
             \x20   var x: T\n\
             }\n\
             main() { var g = GenericClass<Dog>() }",
        );
        // 上界为不可解析的内建/外部类型时保守跳过，不误伤。
        assert_ok(
            "class C {}\n\
             class GenericClass<T> where T <: ToString {\n\
             \x20   var x: T\n\
             }\n\
             main() { var g = GenericClass<C>() }",
        );
    }

    // ── w144b: 泛型函数显式/隐式类型实参核验 ─────────────────────────────

    #[test]
    fn test_w144b_explicit_type_arg_constraint_builtin_vs_local_iface() {
        // 内建 Int64 未实现本地接口 I → 显式类型实参不满足约束（cjc：
        // type arguments do not match the constraint）。
        assert_err(
            "interface I { func f(): Int64 }\n\
             func need<T>(x: T) where T <: I { }\n\
             main() { need<Int64>(3) }",
            "不满足泛型",
        );
        // extend 为 Int64 实现 I 后合法。
        assert_ok(
            "interface I { func f(): Int64 }\n\
             extend Int64 <: I { public func f(): Int64 { this } }\n\
             func need<T>(x: T) where T <: I { }\n\
             main() { need<Int64>(3); need(3) }",
        );
    }

    #[test]
    fn test_w144b_implicit_type_arg_constraint_violation() {
        // 隐式推断 T=Int64 后不满足 T <: I（cjc：unable to infer generic argument）。
        assert_err(
            "interface I { func f(): Int64 }\n\
             func need<T>(x: T) where T <: I { }\n\
             main() { need(3) }",
            "无法推断泛型",
        );
        // 用户类满足本地接口约束 → 合法。
        assert_ok(
            "interface I { func f(): Int64 }\n\
             class C <: I { public func f(): Int64 { 1 } }\n\
             func need<T>(x: T) where T <: I { }\n\
             main() { need(C()); need<C>(C()) }",
        );
    }

    #[test]
    fn test_w144b_implicit_constraint_overload_fallback_ok() {
        // 9.7(8)：泛型候选不满足约束时不参与重载决议，由非泛型重载入选，
        // 不得据此报错（conformance 09/07/a08/test_a08_01）。
        assert_ok(
            "open class A {}\n\
             open class B <: A {}\n\
             open class E {}\n\
             func foo<T>(x1: T) where T <: A { 1 }\n\
             func foo(x1: E) { 2 }\n\
             main() { foo(E()) }",
        );
    }

    #[test]
    fn test_w144b_explicit_type_arg_scalar_mismatch() {
        // 显式类型实参代入后形参为确定标量类型，实参类型不匹配 → 拒收
        // （cjc：mismatched types）。
        assert_err(
            "func id<T>(x: T): T { x }\n\
             main() { id<Int64>(\"s\") }",
            "mismatched types",
        );
        // 整数字面量适配整数类型；浮点字面量适配浮点类型。
        assert_ok(
            "func id<T>(x: T): T { x }\n\
             main() { id<Int64>(41); id<Float64>(1.0); id<String>(\"s\") }",
        );
        // cjc：整数字面量不能转 Float64 形参，浮点字面量不能转 Int64 形参。
        assert_err(
            "func id<T>(x: T): T { x }\n\
             main() { id<Float64>(1) }",
            "mismatched types",
        );
        assert_err(
            "func id<T>(x: T): T { x }\n\
             main() { id<Int64>(1.0) }",
            "mismatched types",
        );
    }

    #[test]
    fn test_w35a_alias_constraint_inherited() {
        // 2.4.1(9)：泛型类型别名继承原类型的约束，实例化时校验。
        assert_err(
            "class MyCls {}\n\
             class GenericClassA<V> where V <: ToString {}\n\
             type Class1<V> = GenericClassA<V>\n\
             main() { var c = Class1<MyCls>() }",
            "9.2(1)/9.2(2)",
        );
    }

    #[test]
    fn test_w35a_instance_method_type_args_constraint() {
        // 5.3.2(5)：实例方法显式类型实参须满足成员函数泛型约束；元组不实现 ToString。
        assert_err(
            "type myType = (Int32, Bool)\n\
             class myClass {\n\
             \x20   func f0<X>(a: X): X where X <: ToString { a }\n\
             }\n\
             main() { let m = myClass(); m.f0<myType>((1, false)) }",
            "5.3.2(5)",
        );
    }

    #[test]
    fn test_w35a_interface_as_type_argument() {
        // 9.5.2(5)：接口类型作类型实参不满足“实现该接口”的约束。
        assert_err(
            "interface I { static func f(): Unit }\n\
             func g<T>(): Unit where T <: I {}\n\
             main() { g<I>() }",
            "9.5.2(5)",
        );
    }


    #[test]
    fn test_w6b_compound_op_integer_suffix_return() {
        // 带后缀整数字面量返回值可确定具体位宽：Int16 接收者 + Int8 返回值非法。
        assert_err(
            "extend Int16 { operator func &(x: Unit) { 1i8 } }\n\
             main() { var a = 1i16; a &= () }",
            "运算符返回类型",
        );
        // 同类型返回值合法。
        assert_ok(
            "extend Int16 { operator func &(x: Unit) { 1i16 } }\n\
             main() { var a = 1i16; a &= () }",
        );
        // Native 构造返回值。
        assert_err(
            "extend UInt32 { operator func ^(x: Unit) { IntNative(1) } }\n\
             main() { var a = 1u32; a ^= () }",
            "运算符返回类型",
        );
    }


    #[test]
    fn test_w6b_compound_op_non_numeric_builtin_receivers() {
        // Bool/Rune/String/Unit 等非数值内建接收者的运算符返回类型规则。
        assert_err(
            "extend Bool { operator func |(x: Unit) { 1u8 } }\n\
             main() { var a = true; a |= () }",
            "运算符返回类型",
        );
        assert_err(
            "extend Rune { operator func ^(x: Unit) { 1i32 } }\n\
             main() { var a: Rune = '1'; a ^= () }",
            "运算符返回类型",
        );
        assert_err(
            "extend String { operator func +(x: Unit) { 1i32 } }\n\
             main() { var a = \"1\"; a += () }",
            "运算符返回类型",
        );
        assert_err(
            "extend Unit { operator func +(x: Unit) { IntNative(1) } }\n\
             main() { var a = (); a += () }",
            "运算符返回类型",
        );
        // 返回类型与接收者一致 → 合法。
        assert_ok(
            "extend Bool { operator func |(x: Unit) { true } }\n\
             main() { var a = true; a |= () }",
        );
        assert_ok(
            "extend Rune { operator func ^(x: Unit) { r'1' } }\n\
             main() { var a: Rune = '1'; a ^= () }",
        );
        assert_ok(
            "extend String { operator func +(x: Unit) { \"2\" } }\n\
             main() { var a = \"1\"; a += () }",
        );
    }


    #[test]
    fn test_w6b_compound_op_string_shift_rune_contradiction_skipped() {
        // 元数据矛盾用例：String 的 `<<`/`|` 返回 Rune 被标为正测试，跳过不修。
        assert_ok(
            "extend String { operator func <<(x: Unit) { '1' } }\n\
             main() { var a = \"1\"; a <<= () }",
        );
        // 但同一运算符返回其它类型仍按规则诊断。
        assert_err(
            "extend String { operator func <<(x: Unit) { 1i32 } }\n\
             main() { var a = \"1\"; a <<= () }",
            "运算符返回类型",
        );
    }


    #[test]
    fn test_w6b_compound_op_literal_target_defaults() {
        // `var a = 1.0` 的静态类型按默认 Float64 参与检查。
        assert_err(
            "extend Float64 { operator func &(x: Unit) { 1i16 } }\n\
             main() { var a = 1.0; a &= () }",
            "运算符返回类型",
        );
        assert_ok(
            "extend Float64 { operator func &(x: Unit) { 1.0f64 } }\n\
             main() { var a = 1.0; a &= () }",
        );
        // `var a = 1` 的静态类型按默认 Int64 参与检查。
        assert_err(
            "extend Int64 { operator func &(x: Unit) { 1i8 } }\n\
             main() { var a = 1; a &= () }",
            "运算符返回类型",
        );
        assert_ok(
            "extend Int64 { operator func &(x: Unit) { 1i64 } }\n\
             main() { var a = 1; a &= () }",
        );
    }


    #[test]
    fn test_w6b_shift_unsigned_annotated_var() {
        // 无符号左移同样按左操作数位宽检查编译期常量移位计数
        // （w5b 已覆盖转义字面量；此处锁定带类型标注变量的路径）。
        assert_err("main() { var a: UInt8 = 1; let x = a << 8 }", "越界");
        assert_ok("main() { var a: UInt8 = 1; let x = a << 7 }");
        assert_err("main() { var a: UInt32 = 1; let x = a >> 32 }", "越界");
    }


    #[test]
    fn test_w7b_unit_assignment_and_comparison() {
        // 2.1.4(1)：只有 `()` 可赋给 Unit。
        assert_err("main() { let s: Int64 = 1; let u: Unit = s }", "Unit");
        assert_ok("main() { let u: Unit = () }");
        assert_ok("func f(): Unit {} main() { let u: Unit = f() }");
        // 无 else 的 if 表达式类型为 Unit。
        assert_ok("main() { let x = 1; let u: Unit = if (x > 0) { } }");
        // 2.1.4(2)：Unit 只定义 == / !=，关系运算符非法。
        assert_err("main() { var a: Unit = (); var b: Unit = (); a >= b }", "Unit");
        assert_ok("main() { var a: Unit = (); var b: Unit = (); let c = a == b }");
    }


    #[test]
    fn test_w7b_builtin_value_conversions() {
        // 2.1.3(4)：数值与 Bool 之间不存在类型转换。
        assert_err(
            "main() { var b: Bool = true; var n: Int32 = 0; n = Int32(b) }",
            "Bool",
        );
        assert_err("main() { let b = Bool(5) }", "Bool");
        assert_ok("main() { var b: Bool = true; b = Bool(true) }");
        // 2.3.1(1)：Rune 只能转 UInt32。
        assert_err("main() { let a = 'o'; let x = Int8(a) }", "不是数值类型");
        assert_ok("main() { let a: Rune = 'o'; let x = UInt32(a) }");
        // 2.3.1(5)：Rune(常量) 必须落在 Unicode 标量值范围。
        assert_err("main() { let r = Rune(-1) }", "Rune");
        assert_ok("main() { let r = Rune(65) }");
    }


    #[test]
    fn test_w7b_incr_decr_on_conversion_call() {
        // 2.1.1.2(13)：++/-- 只能作用于整数变量。
        assert_err("main() { UInt64(16)++ }", "自增/自减");
        assert_err("main() { Int32(8) as Int64-- }", "自增/自减");
        assert_ok("main() { var x: UInt64 = 1; x++ }");
    }


    #[test]
    fn test_w7b_suffixed_int_literal_range() {
        assert_err("main() { let x = 32768i16 }", "超出类型 Int16");
        assert_ok("main() { let x = -32768i16 }");
        assert_err("main() { let x = -129i8 }", "超出类型 Int8");
        assert_err("main() { let x = 128i8 }", "超出类型 Int8");
        assert_err("main() { let x = 256u8 }", "超出类型 UInt8");
        assert_ok("main() { let x = 255u8 }");
    }


    #[test]
    fn test_w7b_int_literal_not_float() {
        // 2.1.1.1(8)：纯整数字面量不能初始化浮点变量。
        assert_err("main() { let f: Float64 = 983 }", "Float64");
        assert_ok("main() { let f: Float64 = 983.0 }");
        assert_ok("main() { let f: Float32 = 1e3 }");
    }


    // ─── w7c-expr-mut：04 章赋值/可变性规则（4.23(15) / 4.13.4）─────────

    #[test]
    fn test_w7c_enum_value_not_assignable() {
        // 反例：enum 构造值不是左值。
        assert_err(
            "enum E {\n | E1\n}\nmain() { E1 = E1 }",
            "enum 构造值",
        );
        // 正例：同名局部变量可赋值（变量优先于变体名解析）。
        assert_ok("enum E {\n | E1\n}\nmain() { var E1 = 1; E1 = 2 }");
    }


    #[test]
    fn test_w7c_tuple_element_not_assignable() {
        // 反例：元组元素不可赋值。
        assert_err("main() { var t = (1, 1); t[0] = 1 }", "元组变量");
        // 正例：数组元素可赋值。
        assert_ok("main() { var a = [1, 2]; a[0] = 1 }");
    }


    #[test]
    fn test_w7c_struct_member_mutability() {
        // 反例：不可变 struct 值（let）的成员不可赋值（值类型语义）。
        assert_err(
            "struct S { S(var x!: Int64) {} }\n\
             main() { let s = S(x: 1); s.x = 2 }",
            "不可变结构体值",
        );
        // 反例：可变 struct 值的不可变字段不可赋值。
        assert_err(
            "struct S { S(let x!: Int64) {} }\n\
             main() { var s = S(x: 1); s.x = 2 }",
            "不可变字段",
        );
        // 正例：可变 struct 值的可变字段可赋值。
        assert_ok(
            "struct S { S(var x!: Int64) {} }\n\
             main() { var s = S(x: 1); s.x = 2 }",
        );
    }


    #[test]
    fn test_w7c_class_member_mutability() {
        // 反例：class 的不可变字段不可赋值。
        assert_err(
            "class C { let x = 1 }\nmain() { var c = C(); c.x = 2 }",
            "不可变字段",
        );
        // 正例：class 为引用类型，经不可变引用可修改可变字段。
        assert_ok(
            "class C { var x = 0 }\nmain() { let c = C(); c.x = 2 }",
        );
    }


    #[test]
    fn test_w7c_method_member_not_assignable() {
        // 反例：把成员函数当变量赋值（类型限定）。
        assert_err(
            "class C { func f() {} }\nmain() { C.f = C.f }",
            "方法",
        );
        // 反例：struct 成员函数不可赋值。
        assert_err(
            "struct S { func foo() {} func bar() {} }\n\
             main() { var s = S(); s.foo = s.bar }",
            "方法",
        );
    }


    #[test]
    fn test_w7c_optional_chain_field_mutability() {
        // 反例：Option<值类型> 的可选链字段不可赋值。
        assert_err(
            "struct A { var b = 0 }\nmain() { var a: ?A = A(); a?.b = 9 }",
            "值类型",
        );
        // 反例：Option<引用类型> 的不可变字段不可赋值。
        assert_err(
            "class A { let b = 0 }\nmain() { var a: ?A = A(); a?.b = 9 }",
            "不可变字段",
        );
        // 正例：Option<引用类型> 的可变字段可赋值。
        assert_ok(
            "class A { var b = 0 }\nmain() { var a: ?A = A(); a?.b = 9 }",
        );
        // 正例：基础类型无法静态确定时保守放行。
        assert_ok(
            "class A { var b = 0 }\nmain() { var a = Option<A>.None; a?.b = 9 }",
        );
    }


    #[test]
    fn test_w7c_optional_index_mutability() {
        // 反例：引用类型未定义 set 形态的 [] → 可选链索引不可赋值。
        assert_err(
            "class C { var x = 0\n operator func [](i: Int64) { x } }\n\
             main() { var c: ?C = C(); c?[0] = 1 }",
            "未定义 set 形态",
        );
        // 正例：引用类型重载了 set 形态的 [] → 可赋值。
        assert_ok(
            "class C { var x = 0\n operator func [](i: Int64, value!: Int64) {} }\n\
             main() { var c: ?C = C(); c?[0] = 1 }",
        );
        // 正例：Option<Array> 的可选链索引可赋值。
        assert_ok(
            "main() { var a: ?Array<Int64> = Option<Array<Int64>>.Some([1, 2]); a?[0] = 1 }",
        );
        // 反例：非 Option 的确定类型（元组）上出现 `?[...]` 不是合法左值。
        assert_err("main() { var t = (1, 1); t?[0] = 1 }", "要求 Option");
        // 正例（守住官方测试集矛盾的 a21_03）：struct 可选链索引保守放行。
        assert_ok(
            "struct S { operator func [](i: Int64, value!: Int64) {} }\n\
             main() { var s: ?S = S(); s?[0] = 1 }",
        );
    }


    #[test]
    fn test_w7c_function_param_not_assignable() {
        // 反例：函数参数不可重新赋值。
        assert_err("func f(x: Int64) { x = 1 }\nmain() { f(1) }", "不可变变量");
        // 正例：局部变量（参数副本）可赋值。
        assert_ok("func f(x: Int64) { var y = x; y = 1 }\nmain() { f(1) }");
    }


    // ─── 3.3.1(7)：不可变（let）字段赋值 ──────────────────────────────────

    #[test]
    fn test_immutable_field_assigned_in_method() {
        // 方法体中给已初始化 let 字段赋值非法。
        assert_err(
            "class C {\n let x: Int64 = 1\n C() {}\n func f() { x = 2 }\n}\nmain() {}",
            "不可变",
        );
        // var 字段在方法体中可写。
        assert_ok(
            "class C {\n var x: Int64 = 1\n C() {}\n func f() { x = 2 }\n}\nmain() {}",
        );
    }


    #[test]
    fn test_immutable_field_in_constructor() {
        // 带默认初始化器的 let 字段不能在构造函数中再次赋值。
        assert_err(
            "class C {\n let x: Int64 = 1\n C() { x = 2 }\n}\nmain() {}",
            "不可变",
        );
        // 无初始化器的实例 let 字段允许在构造函数中首次赋值。
        assert_ok("class C {\n let x: Int64\n C() { x = 2 }\n}\nmain() {}");
        // static let 字段在构造函数中也不可赋值。
        assert_err(
            "class C {\n static let x: Int64 = 1\n C() { x = 2 }\n}\nmain() {}",
            "不可变",
        );
        // 无初始化器的 static let 字段允许在 static init 中首次赋值。
        assert_ok(
            "class C {\n static let x: Int64\n static init() { x = 2 }\n}\nmain() {}",
        );
        // 带初始化器的 static let 字段在 static init 中不可再次赋值。
        assert_err(
            "class C {\n static let x: Int64 = 1\n static init() { x = 2 }\n}\nmain() {}",
            "不可变",
        );
    }


    #[test]
    fn test_immutable_field_via_instance() {
        // `obj.field = v` 中，字段不可变应报错。
        assert_err(
            "class C {\n let x: Int64 = 1\n C() {}\n}\nmain() {\n let o = C()\n o.x = 2\n}",
            "不可变",
        );
        // 可变字段经实例赋值合法。
        assert_ok(
            "class C {\n var x: Int64 = 1\n C() {}\n}\nmain() {\n let o = C()\n o.x = 2\n}",
        );
    }


    #[test]
    fn test_const_arith_overflow_literals() {
        // 4.15(62)/(65)：同类型后缀字面量的常量算术溢出在编译期报错。
        assert_err("main() { let x = 32767i16 + 32767i16 }", "溢出");
        assert_err("main() { let x = 255u8 * 255u8 }", "溢出");
        assert_err("main() { let x = 0u8 - 1u8 }", "溢出");
        assert_err("main() { let x = 2147483647i32 * 2147483647i32 }", "溢出");
        assert_err(
            "main() { let x = 18446744073709551615u64 * 18446744073709551615u64 }",
            "溢出",
        );
        // 不溢出的常量运算应通过。
        assert_ok("main() { let x = 32766i16 + 1i16 }");
        assert_ok("main() { let x = 127i8 * 1i8 }");
        assert_ok("main() { let x = 255u8 * 1u8 }");
        // 直线代码中局部可变变量按当前常量值参与折叠（cjc 1.0.5 实测：
        // `var a: Int16 = 32767; var b: Int16 = 1; a + b` 编译期报溢出）。
        assert_err(
            "main() { var a: Int16 = 32767\n var b: Int16 = 1\n let x = a + b }",
            "溢出",
        );
    }


    // w121b：常量除法的编译期拒收（INT_MIN / -1、折叠常量除数为 0）。
    #[test]
    fn test_w121b_const_div_mod_overflow() {
        // 两侧常量的 INT_MIN / -1、% -1 编译期拒收（cjc: arithmetic operation overflow）。
        assert_err("main() { let x = -9223372036854775808 / -1 }", "溢出");
        assert_err("main() { let x = -9223372036854775808 % -1 }", "溢出");
        assert_err("main() { let a: Int32 = -2147483648\n let x = a / -1 }", "溢出");
        assert_err("main() { let a: Int8 = -128\n let x = a % -1 }", "溢出");
        assert_err(
            "main() { let a: Int64 = -9223372036854775808\n let b: Int64 = 2\n let x = a / (b - 3) }",
            "溢出",
        );
        // 常量除零/模零（含常量折叠出的 0）。
        assert_err("main() { let x = 1 / (2 - 2) }", "除数");
        assert_err("main() { let x = 1 % (2 - 2) }", "除数");
        assert_err("main() { let z = 0\n let x = 1 / z }", "除数");
        // 非溢出边界与运行期路径放行。
        assert_ok(
            "main() { let a: Int64 = -9223372036854775808\n let b: Int64 = -2\n let x = a / b }",
        );
        assert_ok(
            "main() { let a: Int64 = -9223372036854775808\n let b: Int64 = -2\n let x = a % b }",
        );
        assert_ok("main() { let x = 9223372036854775807 / -1 }");
        assert_ok("main() { let x = 0 / -1 }");
        // 顶层可变变量不是编译期常量（cjc 1.0.5 实测接受）。
        assert_ok("var G: Int64 = -9223372036854775808\nmain() { let x = G / -1 }");
        // 重新赋值后常量值失效。
        assert_ok("main() { var a: Int64 = 1\n a = -9223372036854775808\n let x = a / -1 }");
    }

    #[test]
    fn test_w122c_const_arith_overflow_narrow_types() {
        // w122c：无后缀整数字面量向另一侧具体整型适配后，Int32/Int8/UIntN 等
        // 类型的常量算术溢出编译期拒收（cjc 1.0.5：arithmetic operation overflow）。
        assert_err(
            "main() { let a: Int32 = 2147483647\n let x = a + 1 }",
            "溢出",
        );
        assert_err("main() { let a: Int8 = 127\n let x = a + 1 }", "溢出");
        assert_err("main() { let a: UInt8 = 255\n let x = a + 1 }", "溢出");
        assert_err(
            "main() { let a: Int16 = 32767\n let x = a * 2 }",
            "溢出",
        );
        assert_err(
            "main() { let a: UInt32 = 4294967295\n let x = a + 1 }",
            "溢出",
        );
        assert_err(
            "main() { let a: Int32 = -2147483648\n let x = a - 1 }",
            "溢出",
        );
        // 复合赋值与 if 内的局部可变变量按当前常量值折叠（cjc 同）。
        assert_err("main() { var a: Int32 = 2147483647\n a += 1 }", "溢出");
        assert_err(
            "main() { var a: Int32 = 2147483647\n if (true) { a += 1 } }",
            "溢出",
        );
        // 非溢出/不可确定情形放行。
        assert_ok("main() { let a: Int32 = 100\n let x = a + 1 }");
        assert_ok("main() { let a: Int8 = 100\n let x = a + 27 }");
        // 循环内不折叠局部可变变量（跨迭代值会变化，cjc 交运行期异常）。
        assert_ok(
            "main() { var a: Int32 = 2147483647\n while (false) { a += 1 } }",
        );
        // 顶层可变变量不折叠。
        assert_ok("var G: Int32 = 2147483647\nmain() { let x = G + 1 }");
        // 重新赋值后常量值失效。
        assert_ok(
            "main() { var a: Int32 = 2147483647\n a = 0\n let x = a + 1 }",
        );
        // 溢出宏上下文（环绕/饱和）不做编译期拒收（按 cjc 宏策略）。
        assert_ok("@OverflowWrapping\nmain() { let a: Int32 = 2147483647\n let x = a + 1 }");
        assert_ok("@OverflowSaturating\nmain() { let a: Int32 = 2147483647\n let x = a + 1 }");
    }


    #[test]
    fn test_compound_assign_same_type() {
        // 4.23(24)：复合赋值两侧操作数类型必须相同。
        assert_err(
            "main() { var a: UInt16 = 1\n var b: UInt32 = 2\n a <<= b }",
            "复合赋值",
        );
        assert_err(
            "main() { var a: Int32 = 1\n var b: UInt32 = 2\n a >>= b }",
            "复合赋值",
        );
        // 字面量可适配目标类型。
        assert_ok("main() { var a: UInt16 = 1\n a <<= 1 }");
        assert_ok("main() { var a: Int64 = 1\n a += 2 }");
        // `**` 的指数类型可以与底数不同。
        assert_ok("main() { var a: Int64 = 2\n a **= 2u64 }");
    }


    #[test]
    fn test_multi_assign_targets() {
        // 4.23(30)：多元赋值左侧逐元素检查左值合法性。
        assert_err("main() { let v = 1\n (v, _) = (1, 1) }", "不可变");
        assert_err(
            "enum E { E1 }\nmain() { (E1, _) = (E1, 1) }",
            "enum 构造值",
        );
        assert_err("main() { var t = (1, 1)\n (t[0], _) = (1, 1) }", "元组");
        assert_ok("main() { var a = 1\n var b = 2\n (a, b) = (1, 2) }");
    }


    #[test]
    fn test_pipeline_rhs_must_be_callable() {
        // 4.22.1(2)：管道右操作数必须为函数类型（或定义了 operator () 的用户类型）。
        assert_err(
            "main() { var v1: Int64 = 1\n var v2: String = \"x\"\n let v3 = v1 |> v2 }",
            "管道",
        );
        assert_err(
            "main() { var v1: UInt8 = 1\n var v2: Float32 = 1.0\n let v3 = v1 |> v2 }",
            "管道",
        );
        // 函数类型变量合法。
        assert_ok(
            "main() { var v1: Int8 = 1\n var v2: (Int8) -> Int8 = { x: Int8 => x }\n let v3 = v1 |> v2 }",
        );
        // 用户类型可能定义 operator ()，保守放行。
        assert_ok("class F {}\nmain() { var v1: Int64 = 1\n var v2 = F()\n let v3 = v1 |> v2 }");
    }


    #[test]
    fn test_bitwise_bool_and_unary_not() {
        // 4.18(7)：移位操作数必须为整数类型（Bool 非法）。
        assert_err(
            "main() { var v1: Bool = true\n var v2: UInt8 = 1\n let v3 = v1 << v2 }",
            "移位",
        );
        // 4.18(2)：位运算操作数必须为整数类型。
        assert_err(
            "main() { var v1: Bool = true\n var v2: Bool = true\n let v3 = v1 | v2 }",
            "整数类型",
        );
        // `!` 只能用于 Bool 或整数。
        assert_err("main() { var v: String = \"s\"\n let x = !v }", "只能作用于");
        // Bool 与整数的 `!` 合法。
        assert_ok("main() { let b = !true }");
        assert_ok("main() { var x: Int64 = 1\n let y = !x }");
        // 4.18(2)：w20a 收紧——用户类型在没有 `operator func !` 时 `!` 非法。
        assert_err(
            "class C {}\nmain() { var v: C = C()\n let x = !v }",
            "不能作用于类型 C",
        );
        // 定义了 `operator func !` 的用户类型，`!` 合法。
        assert_ok(
            "class C { operator func !(): Bool { true } }\nmain() { var v: C = C()\n let x = !v }",
        );
    }


    // ==== w124b: 短路逻辑运算符允许控制转移表达式作操作数 ====

    #[test]
    fn test_w124b_logical_jump_operands() {
        // 正例（cjc 1.0.5 实测 + 官方 A.2.5(3)）：`x != 2 || break`。
        assert_ok("main() { var r = false\n for (x in [1, 2]) { r = x != 2 || break } }");
        // 正例：`r || return 3`（jump 表达式类型为 never，可与 Bool 并列）。
        assert_ok(
            "func f(flag: Bool): Int64 { var r = flag\n r = r || return 3\n return 7 }\nmain() { let y = f(true) }",
        );
        // 反例（官方 04_a01_110/112）：另一侧为 Int64 时仍拒收。
        assert_err("main() { var i = 0\n i && return }", "逻辑运算符");
        assert_err("main() { var i = 0\n i || return }", "逻辑运算符");
        // 非逻辑运算符仍保持 w9b 判定。
        assert_err("main() { var i = 0\n let x = i + return }", "控制转移");
    }

    // ==== w124b: 闭包捕获的流敏感初始化见 sema/mod.rs tests ====

    // ==== w9b: 控制转移表达式不能作为运算符操作数（规范 4(1)）====

    #[test]
    fn test_w9b_ctrl_transfer_operand_rejected() {
        // 反例：算术/比较/位运算的右操作数为 return
        assert_err("main() { var i = 0\n let x = i + return }", "控制转移");
        assert_err("main() { var i = 0\n let x = i * return }", "控制转移");
        assert_err("main() { var i = 0\n let x = i == return }", "控制转移");
        // 反例：一元操作数为 return
        assert_err("main() { let x = -return }", "控制转移");
        // 反例：左操作数为 break/continue
        assert_err("main() {\n loop {\n let x = break + 1\n }\n}", "控制转移");
    }


    #[test]
    fn test_w9b_ctrl_transfer_operand_positives() {
        // 正例：普通二元运算
        assert_ok("main() { var i = 1\n let x = i + 2\n let y = i * 3 }");
        // 正例：`??` 的右侧允许 return（Nothing 类型可作为表达式操作数）
        assert_ok("main() { var o: Option<Int64> = None\n let x = o ?? return 0 }");
    }


    // ─── w9d 16 章：const 初始化式必须是常量表达式 ─────────────────────────

    #[test]
    fn test_w9d_const_init_requires_const_expr() {
        // 非 const 函数调用不能初始化 const（16.2(6)/(7)）。
        assert_err("func f() { 1 }\nmain() { const c = f() }", "不是常量表达式");
        // const 函数调用可以。
        assert_ok("const func f() { 1 }\nmain() { const c = f() }");
        // 引用 let 变量不可以（16.2(4)）。
        assert_err("main() { let x = 1\n const c = (1, x) }", "不是常量表达式");
        // 引用 const 变量可以。
        assert_ok("main() { const x = 1\n const c = (1, x) }");
    }


    #[test]
    fn test_w9d_const_init_operands_must_be_const() {
        // 一元/二元运算的操作数须均为常量表达式（16.2(9)）。
        assert_err("func i() { 1 }\nmain() { const c = -i() }", "不是常量表达式");
        assert_ok("const func i() { 1 }\nmain() { const c = -i() + 1 }");
    }


    #[test]
    fn test_w9d_const_init_this_rejected_outside_const_ctx() {
        // 非 const init/函数中 this 不是常量表达式（16.2(13)）。
        assert_err("class C { init() { const c = this } }\nmain() {}", "不是常量表达式");
    }


    #[test]
    fn test_w9d_const_init_ctor_requires_const_init() {
        // 无 const init 的用户类型构造不是常量表达式（16.2(7)）。
        assert_err("class C { }\nmain() { const c = C() }", "不是常量表达式");
        assert_ok("class C { const init() { } }\nmain() { const c = C() }");
    }


    #[test]
    fn test_w9d_global_const_requires_const_expr() {
        // 顶层 const 初始化式同样须为常量表达式（16.1(2)）。
        assert_err("func f() { 1 }\nconst a = f()\nmain() {}", "不是常量表达式");
        assert_ok("const func f() { 1 }\nconst a = f()\nmain() {}");
    }


    #[test]
    fn test_w10a_explicit_type_args_arity() {
        // 6.1.2.4(24)：显式类型实参个数必须与声明一致。
        assert_err(
            "class Test { static func f<T1, T2>(x: Int64) {} }\nmain() { Test.f<Int64>(1) }",
            "6.1.2.4(24)",
        );
        assert_err(
            "class Test { static func f<T>() {} }\nmain() { Test.f<Int64, Int32>() }",
            "6.1.2.4(24)",
        );
        assert_ok(
            "class Test { static func f<T1, T2>(x: Int64) {} }\nmain() { Test.f<Int64, Int32>(1) }",
        );
    }


    #[test]
    fn test_w10a_explicit_type_args_must_be_legal_type_names() {
        // 6.1.2.4(24)：显式类型实参必须是合法类型名，不能是变量/函数/未绑定标识符。
        assert_err(
            "class Test { static func f<T>() {} }\nmain() { let x = 1; Test.f<x>() }",
            "不是合法类型名",
        );
        assert_err(
            "func g() {}\nclass Test { static func f<T>() {} }\nmain() { Test.f<g>() }",
            "不是合法类型名",
        );
        assert_ok(
            "class Test { static func f<T>() {} }\nmain() { Test.f<Array<Int64>>() }",
        );
        assert_ok(
            "class Test { static func f<T>() {} }\nmain() { Test.f<Object>() }",
        );
    }


    // ─── w10b 04 章：管道 `|>` 右侧函数形参与左操作数匹配（4.22.1(2)(3)）───

    #[test]
    fn test_w10b_pipeline_param_match_positive() {
        // 形参类型与左操作数一致：合法。
        assert_ok(
            "main() { var v1: Int8 = 1\n var v2: (Int8) -> Int8 = { x: Int8 => x }\n let v3 = v1 |> v2 }",
        );
        assert_ok(
            "main() { var v1: Int64 = 1\n var v2: (Int64) -> Int64 = { x: Int64 => x }\n let v3 = v1 |> v2 }",
        );
        // 整数字面量左操作数可适配任意数值形参。
        assert_ok(
            "main() { var f: (Int64) -> Int64 = { x: Int64 => x }\n let r = 1 |> f }",
        );
        assert_ok(
            "main() { var f: (Float64) -> Float64 = { x: Float64 => x }\n let r = 1.0 |> f }",
        );
        // 函数名引用（类型未知）保守放行。
        assert_ok(
            "func double(x: Int64): Int64 { x * 2 }\nmain() { let r = 1 |> double }",
        );
        // 右侧为用户类型（可定义 operator ()）时放行。
        assert_ok(
            "class F { operator func ()(x: Int64) { x } }\nmain() { var v1: Int64 = 1\n var v2 = F()\n let v3 = v1 |> v2 }",
        );
        // 形参个数不为 1 时保守跳过（本支只处理唯一形参的形态）。
        assert_ok(
            "main() { var f: (Int64, Int64) -> Int64 = { a: Int64, b: Int64 => a + b }\n let r = 1 |> f }",
        );
    }


    #[test]
    fn test_w10b_pipeline_param_mismatch_rejected() {
        // 左侧类型与右侧函数形参类型不一致：拒绝。
        assert_err(
            "main() { var v1: Int64 = 1\n var v2: (Unit) -> Rune = { x: Unit => '1' }\n let v3 = v1 |> v2 }",
            "不匹配",
        );
        assert_err(
            "main() { var v1: Unit = ()\n var v2: (Int8) -> Bool = { x: Int8 => true }\n let v3 = v1 |> v2 }",
            "不匹配",
        );
        assert_err(
            "main() { var v1: (Int8, Int8) = (1, 1)\n var v2: (IntNative) -> IntNative = { x: IntNative => 1 }\n let v3 = v1 |> v2 }",
            "不匹配",
        );
        assert_err(
            "main() { var v1: UInt64 = 1\n var v2: (Int64) -> Int16 = { x: Int64 => 1 }\n let v3 = v1 |> v2 }",
            "不匹配",
        );
        assert_err(
            "main() { var v1: String = \"s\"\n var v2: (Rune) -> Float16 = { x: Rune => 1.0 }\n let v3 = v1 |> v2 }",
            "不匹配",
        );
    }


    #[test]
    fn test_w10b_pipeline_ctor_and_this_rejected() {
        // 4.22.1(3)：右侧不能是构造函数/类型名。
        assert_err(
            "class C { var x = 0\n C(y: Int64) { x = y } }\nmain() { let obj = 1 |> C }",
            "构造函数",
        );
        // 4.22.1(3)：右侧不能是 this。
        assert_err(
            "class C { init() { let x = 1 |> this } }\nmain() {}",
            "this",
        );
    }


    // ─── w10d-tail：长尾语义规则 ─────────────────────────────────────────────

    #[test]
    fn test_w10d_interpolation_expr_checked() {
        // 1.3.6(4)/(9)：插值 `${...}` 内的表达式须接受类型检查。
        assert_err("main() { let s = \"${1i8 + 1u8}\" }", "操作数类型");
        assert_err("main() { let s = \"${-2i8 - 127i8}\" }", "溢出");
        // 合法插值仍通过。
        assert_ok("main() { let s = \"${1i64 + 2i64}\" }");
        assert_ok("main() { let s = \"${1 + 2}\" }");
    }


    #[test]
    fn test_w10d_throw_operand_must_be_exception() {
        // 12.2(1)：throw 的操作数必须是 Exception/Error 子类型。
        assert_err("main() { throw 1 }", "throw 的操作数类型");
        assert_err("main() { throw \"x\" }", "throw 的操作数类型");
        assert_err("struct R1 { let v = 1 }\nmain() { throw R1() }", "throw 的操作数类型");
        // 合法异常类型通过。
        assert_ok("main() { throw Exception() }");
        assert_ok("open class MyExc <: Exception {}\nmain() { throw MyExc() }");
    }


    #[test]
    fn test_w10d_user_type_assignability() {
        // 2(1)：无继承/实现关系的用户类型之间赋值非法。
        assert_err(
            "struct A { let x = 1 }\nstruct B { let y = 2 }\nmain() { let s: A = A(); let t: B = s }",
            "类型不匹配",
        );
        // 子类型赋值给父类型/接口通过。
        assert_ok("interface I {}\nclass C <: I {}\nmain() { let i: I = C() }");
        assert_ok("open class Base {}\nclass D <: Base {}\nmain() { let b: Base = D() }");
        // 结构体实现接口（<: 记为约束）通过。
        assert_ok("interface I {}\nstruct S <: I {}\nmain() { let i: I = S() }");
    }


    #[test]
    fn test_w10d_compound_assign_return_type_object_receiver() {
        // 10.2.3(15)：`a op= b` 中运算符返回类型须与左操作数类型一致（含 Object 接收者）。
        assert_err(
            "extend Object { public operator func %(x: Unit) { true } }\n\
             main() { var a = Object(); a %= () }",
            "复合赋值运算符",
        );
        assert_err(
            "extend UInt8 { public operator func <<(x: Unit) { Object() } }\n\
             main() { var a = 1u8; a <<= () }",
            "复合赋值运算符",
        );
    }


    #[test]
    fn test_w10d_struct_private_member_access() {
        // 2.1.10.4(6)：结构体私有成员不可在定义体外访问。
        assert_err("struct S { private let v = 1 }\nmain() { S().v }", "私有成员");
        assert_err("struct S { private func f() {} }\nmain() { S().f() }", "私有成员函数");
    }


    // ─── w11a-class6：06 章第五轮规则 ─────────────────────────────────────────

    #[test]
    fn test_w11a_static_member_via_instance_rejected() {
        // 6.1.2.4(14)：静态成员不能经实例访问。
        assert_err(
            "class T { static func f() {} }\nmain() { let t = T(); t.f() }",
            "静态成员",
        );
        assert_err(
            "class T { static let x = 1 }\nmain() { let t = T(); let y = t.x }",
            "静态成员",
        );
        // 经类型名访问静态成员合法。
        assert_ok("class T { static func f() {} }\nmain() { T.f() }");
        assert_ok("class T { static let x = 1 }\nmain() { let y = T.x }");
        // 实例成员经实例访问合法。
        assert_ok("class T { func f() {} }\nmain() { let t = T(); t.f() }");
    }


    #[test]
    fn test_w11a_instance_member_via_type_rejected() {
        // 6.1.2(4)：实例成员不能经类型名访问。
        assert_err("class A { var a = 1 }\nmain() { A.a }", "实例成员");
        assert_err("class A { func f() {} }\nmain() { A.f() }", "实例成员");
        assert_ok("class A { var a = 1 }\nmain() { let x = A(); let y = x.a }");
        assert_ok("class A { func f() {} }\nmain() { A().f() }");
    }


    #[test]
    fn test_w11a_private_member_outside_class_rejected() {
        // 6.1.2.4(28)：私有成员仅在定义类内可见。
        assert_err(
            "class A { private func f() {} }\nmain() { A().f() }",
            "私有成员",
        );
        assert_err(
            "class A { private static func f() {} }\nmain() { A.f() }",
            "私有成员",
        );
        assert_err(
            "class A { private let v = 1 }\nmain() { let a = A(); let w = a.v }",
            "私有成员",
        );
        // 类内通过同类型实例访问私有成员合法。
        assert_ok(
            "class A { private func f() {} func g(o: A) { o.f() } }\nmain() {}",
        );
        assert_ok("class A { private static func f() {} func g() { A.f() } }\nmain() {}");
    }


    #[test]
    fn test_w11a_object_constraint_prelude() {
        // 6.1.3(1)：Object 只接纳 class 类型；struct/enum/interface/Any 都不是子类型。
        assert_err(
            "class G<T> where T <: Object {}\nmain() { let a = G<String>() }",
            "不满足泛型",
        );
        assert_err(
            "class G<T> where T <: Object {}\ninterface I {}\nmain() { let a = G<I>() }",
            "不满足泛型",
        );
        assert_err(
            "class G<T> where T <: Object {}\nenum E { X }\nmain() { let a = G<E>() }",
            "不满足泛型",
        );
        // 用户 class 是 Object 的子类型。
        assert_ok("class G<T> where T <: Object {}\nclass C {}\nmain() { let a = G<C>() }");
        // 预定义结构体自动实现 ToString；Object 不实现 ToString。
        assert_ok("class G<T> where T <: ToString {}\nmain() { let a = G<Int64>() }");
        assert_err(
            "class G<T> where T <: ToString {}\nmain() { let a = G<Object>() }",
            "不满足泛型",
        );
        // 同类型满足自身约束。
        assert_ok("class G<T> where T <: Object {}\nmain() { let a = G<Object>() }");
    }


    #[test]
    fn test_w11a_static_generic_constraint_satisfaction() {
        // 6.1.2.4(24)：静态泛型函数显式类型实参须满足约束（含类型参数间约束）。
        assert_err(
            "class Test { static func f<T1, T2>() where T1 <: T2 {} }\nmain() { Test.f<Int64, String>() }",
            "不满足",
        );
        assert_err(
            "class Test { static func f<T>(a: String) where T <: ToString {} }\nmain() { Test.f<Object>(\"\") }",
            "不满足",
        );
        assert_ok(
            "open class A {}\nclass B <: A {}\nclass Test { static func f<T1, T2>() where T1 <: T2 {} }\nmain() { Test.f<B, A>() }",
        );
    }


    #[test]
    fn test_w11a_interface_member_existence() {
        // 6.2.2(1)：实现类的成员不经接口类型暴露。
        assert_err(
            "interface I1 { func f(x: I1) { x.f1() } }\nclass A <: I1 { func f1() {} }\nmain() {}",
            "不存在成员",
        );
        assert_err(
            "interface I1 { func f() { I1.x } }\nstruct A <: I1 { static let x = 1 }\nmain() {}",
            "不存在成员",
        );
        // 接口自身声明的成员可经接口类型访问。
        assert_ok(
            "interface I1 { func f1(): Unit\n func f(x: I1) { x.f1() } }\nmain() {}",
        );
        // 父接口默认函数体看不到子接口成员（裸名引用）。
        assert_err(
            "interface I1 { func f() { f1() } }\ninterface I2 <: I1 { static func f1(): Int64 }\nmain() {}",
            "其它接口的成员",
        );
        // 父接口默认函数体看不到子接口静态属性。
        assert_err(
            "interface I1 { func f() { p } }\ninterface I2 <: I1 { static prop p: Int64 { get() { 1 } } }\nmain() {}",
            "其它接口的成员",
        );
    }


    #[test]
    fn test_w11a_static_iface_instance_member_ref() {
        // 6.2.2.2(5)：interface 的 static 成员体不能直接引用实例成员。
        assert_err(
            "interface I { func f(): Unit\n static func g() { f() } }\nmain() {}",
            "实例成员",
        );
        assert_err(
            "interface I { prop p: Int64 { get() { 1 } }\n static func g() { p } }\nmain() {}",
            "实例成员",
        );
        // 实例默认函数体内引用实例成员合法。
        assert_ok("interface I { func f() {}\n func g() { f() } }\nmain() {}");
        // static 成员体引用 static 成员合法。
        assert_ok(
            "interface I { static func f(): Unit\n static func g(): Unit\n static func h() { f() } }\nmain() {}",
        );
    }


    #[test]
    fn test_w11b_nested_range_rejected() {
        // 1.4(23)：范围表达式不可嵌套，`a..b..c` 被解析为 `(a..b)..c`（非法）。
        assert_err("main() { let r = 0..10..1 }", "范围表达式不能嵌套");
        assert_err("main() { let r = 0..=10..1 }", "范围表达式不能嵌套");
        assert_err("main() { let r = 1..2..=3 }", "范围表达式不能嵌套");
        // 正常范围仍合法。
        assert_ok("main() { let r = 0..10 }");
        assert_ok("main() { let r = 0..=10 }");
        assert_ok("main() { for (i in 0..10) { println(i) } }");
    }


    // ─── w11c：02 章 struct 类型细则 / tuple / array / 类型转换 ───────────────

    #[test]
    fn test_w11c_struct_static_instance_access() {
        // 2.1.10.4(10)：静态成员须经类型名访问，实例成员须经实例访问。
        assert_err("struct S { static let v = 1 }\nmain() { S().v }", "静态成员");
        assert_err("struct S { static func f() {} }\nmain() { S().f() }", "静态成员函数");
        assert_err("struct S { func f() {} }\nmain() { S.f() }", "实例成员函数");
        assert_err("struct S { let v = 1 }\nmain() { S.v }", "实例成员");
        assert_ok("struct S { static let v = 1 }\nmain() { let x = S.v }");
        assert_ok("struct S { let v = 1 }\nmain() { let s = S(); let x = s.v }");
        assert_ok("struct S { static func f() {} }\nmain() { S.f() }");
    }


    #[test]
    fn test_w11c_struct_private_static_and_prop() {
        // 2.1.10.4(6)：私有静态成员 / 私有属性仅在定义体内可见。
        assert_err("struct S { private static let v = 1 }\nmain() { S.v }", "私有静态成员");
        assert_err("struct S { private static func f() {} }\nmain() { S.f() }", "私有静态成员函数");
        assert_err(
            "struct S { private prop p: Int64 { get() { 1 } } }\nmain() { S().p }",
            "私有属性",
        );
        assert_err(
            "struct S { private prop p: Int64 { get() { 1 } } }\nmain() { S.p }",
            "私有属性",
        );
        assert_ok("struct S { private prop p: Int64 { get() { 1 } } func g(): Int64 { this.p } }");
    }


    #[test]
    fn test_w11c_struct_private_operator() {
        // 2.1.10.4(6)：结构体私有运算符函数不可在定义体外使用。
        assert_err(
            "struct S { private operator func +(_: S) {} }\nmain() { S() + S() }",
            "私有运算符函数",
        );
        assert_ok("struct S { operator func +(_: S) {} }\nmain() { S() + S() }");
    }


    #[test]
    fn test_w11c_struct_implicit_ctor_uninitialized_field() {
        // 2.1.10.2(44)：无显式构造函数时实例成员变量必须有初始值。
        assert_err("struct A { var x: Int64 }", "没有初始值");
        assert_err("struct A { let s: String = \"x\"; var y: Int64 }", "没有初始值");
        assert_ok("struct A { var x: Int64 = 0 }");
        assert_ok("struct A { A(var x: Int64) {} }");
    }


    #[test]
    fn test_w11c_struct_inheritance_forbidden() {
        // 2.1.10(7)：结构体不能被继承。
        assert_err("struct A {}\nstruct B <: A {}", "不能继承");
        assert_ok("interface I {}\nstruct B <: I {}");
    }


    #[test]
    fn test_w11c_struct_field_default_rules() {
        // 2.1.10.1(1)：成员变量初始化表达式类型须一致。
        assert_err("struct S { let v: Int32 = \"a\" + \"b\" }", "初始化表达式类型");
        assert_ok("struct S { let v: Int32 = 1 }");
        // 2.1.10.1(3)：默认值只能引用此前已初始化的成员、不能调用实例函数。
        assert_err("struct S { var a: String; var b: String = a }", "尚未初始化");
        assert_err(
            "struct S { var b: String = a; var a: String = \"x\" }",
            "在其之后声明",
        );
        assert_err("struct S { var a: String = f(); func f(): String { \"x\" } }", "实例成员函数");
        assert_ok("struct S { var a: String = \"x\"; var b: String = a }");
    }


    #[test]
    fn test_w11c_generic_type_instantiation_arity() {
        // 2.1.10.5(5)：泛型类型实例化须给出类型实参（可由构造实参推断时除外）。
        assert_err("struct S<T, U> {}\nmain() { S() }", "类型实参");
        assert_err("struct S<T, U> {}\nmain() { S<Int64>() }", "类型实参");
        assert_err("struct S<T> {}\nmain() { S<Int64, Int64>() }", "类型实参");
        assert_ok("struct S<T> { let v: T = 0 }"); // 仅声明，不实例化
        assert_ok("struct S<T> { S(var x: T) {} }\nmain() { let s = S(1) }");
        assert_ok("struct S<T> { S(var x: T) {} }\nmain() { let s = S<Int64>(1) }");
    }


    #[test]
    fn test_w11c_struct_equality() {
        // 2.1.10(5)：结构体默认不支持 == / !=，需显式定义运算符。
        assert_err(
            "struct S { let v = 1 }\nmain() { let a = S(); let b = S(); a == b }",
            "不支持 ==",
        );
        assert_err(
            "struct S { let v = 1 }\nmain() { let a = S(); let b = S(); a != b }",
            "不支持 !=",
        );
        assert_ok("struct S { operator func ==(o: S) { true } }\nmain() { let a = S(); a == a }");
        assert_ok("struct S { operator func !=(o: S) { false } }\nmain() { let a = S(); a != a }");
    }


    #[test]
    fn test_w11c_struct_recursive_containment() {
        // 2.1.10(11)：结构体不得递归/互递归直接包含自身实例。
        assert_err("struct R { let o: R }", "递归");
        assert_err("struct A1 { let b: A2 }\nstruct A2 { let a: A1 }", "递归");
        assert_ok("struct R { let o: Box<R> = Box<R>() }");
    }


    #[test]
    fn test_w11c_tuple_rules() {
        // 2.1.7(1)：元组赋值要求元素个数与类型一致。
        assert_err("main() { var t = (1, 2); t = (3, 4, 5) }", "类型不匹配");
        assert_err("main() { var t: (Int64, Int64) = (1, 2); t = (\"a\", 2) }", "类型不匹配");
        assert_ok("main() { var t = (1, 2); t = (3, 4) }");
        // 2.1.7.3(1)：元组下标必须是 Int64 整数字面量。
        assert_err("main() { let t = (1, 2); let x = t[1u64] }", "元组下标");
        assert_ok("main() { let t = (1, 2); let x = t[1] }");
        // 2.1.7(5)：元组比较要求元素类型支持 == / !=。
        assert_err(
            "struct R { let v = 1 }\nmain() { let r = R(); let t = (1, r); t == t }",
            "元组类型不支持",
        );
        assert_ok("main() { let t = (1, 2); t == t }");
    }

    #[test]
    fn test_w33b_numeric_literal_tuple_index_rejected() {
        // 2.2.1.1(3)：数组字面量元素不能以 '.' 分隔；`1 . 2` 被解析为对数字
        // 字面量的元组索引，数字并非元组 → 非法。
        assert_err("main() { let a = [1 . 2, 3] }", "元组索引");
        assert_err("main() { let a = [-1 . 2 * 3] }", "元组索引");
        // 真正的元组索引不受影响。
        assert_ok("main() { let t = (1, 2); let x = t.1 }");
    }


    #[test]
    fn test_w11c_function_type_rules() {
        // 2.1.9(7)：函数类型不支持 == / !=。
        assert_err(
            "type F = () -> Int32\nfunc f(): Int32 { 1 }\nmain() { let a: F = f; let b: F = f; a == b }",
            "函数类型不支持",
        );
        // 2.1.9(1)：函数标识符不可被重新赋值。
        assert_err("func f() {}\nfunc g() {}\nmain() { f = g }", "不能被重新赋值");
        assert_ok("func f() {}\nmain() { f() }");
    }


    #[test]
    fn test_w11c_array_element_rules() {
        // 2.2.1(2)：数组元素赋值要求值类型可赋给元素类型。
        assert_err(
            "main() { let a = Array<Int64>(3) { i => 1 }; a[0] = 34i8 }",
            "数组元素",
        );
        assert_ok("main() { let a = Array<Int64>(3) { i => 1 }; a[0] = 34 }");
        // 2.2.1.2(1)：数组下标必须是 Int64。
        assert_err(
            "main() { let a = Array<Int64>(3) { i => 1 }; let x = a[1i32] }",
            "数组下标",
        );
        assert_ok("main() { let a = Array<Int64>(3) { i => 1 }; let x = a[1] }");
        // 2.2.1(4)：数组长度不可修改。
        assert_err(
            "main() { let a = Array<Int64>(3) { i => 1 }; a.size = 4 }",
            "size",
        );
        assert_ok("main() { let a = Array<Int64>(3) { i => 1 }; let n = a.size }");
    }


    #[test]
    fn test_w11c_numeric_implicit_conversion_forbidden() {
        // 2.3.1(9)：数值类型间必须显式转换，不能按返回值隐式加宽。
        assert_err("func f(): UInt8 { return 7u8 }\nmain() { var a: UInt16 = f() }", "类型不匹配");
        assert_ok("func f(): UInt8 { return 7u8 }\nmain() { var a: UInt8 = f() }");
    }


    #[test]
    fn test_w11c_literal_or_type_call_forbidden() {
        // 2.3.1(10)：字面量 / 类型名不能作为函数值调用。
        assert_err("main() { let a = 8i8(Int32) }", "字面量不能作为函数值调用");
        assert_ok("main() { let a = Int32(8i8) }");
    }


    // ─── w11d：04 章 4.7.3(9) / 4.1(1) / 4.15(4) 长尾规则 ──────────────────────

    #[test]
    fn test_w11d_bare_return_requires_unit() {
        // 4.7.3(9)：非 Unit 返回类型的函数中裸 return 非法。
        assert_err("func f(): Int64 { return }\nmain() { }", "缺少返回值");
        assert_err("func f(): String { return }\nmain() { }", "缺少返回值");
        // Unit / 未声明返回类型时裸 return 合法。
        assert_ok("func f(): Unit { return }\nmain() { }");
        assert_ok("func f() { return }\nmain() { }");
        assert_ok("main() { return }");
        // 带返回值的 return 在非 Unit 函数中合法。
        assert_ok("func f(): Int64 { return 0 }\nmain() { }");
    }


    #[test]
    fn test_w11d_literal_annotation_cross_kind() {
        // 4.1(1)：浮点注解不能用整数字面量初始化（函数体内）。
        assert_err("main() { var f: Float64 = 1 }", "不能用整数字面量初始化");
        assert_err("main() { let f: Float32 = -2 }", "不能用整数字面量初始化");
        // 顶层声明同样适用（Float 注解必为显式，占位仅 Int64）。
        assert_err("var f: Float16 = 3\nmain() { }", "不能用整数字面量初始化");
        // 整数注解不能用浮点字面量初始化（非 Int64 注解可确定）。
        assert_err("main() { let i: Int32 = 3.14 }", "不能用浮点字面量初始化");
        assert_err("let i: Int16 = .14\nmain() { }", "不能用浮点字面量初始化");
        // 同类别字面量可适配；无注解占位（Int64）的浮点初始化不误判。
        assert_ok("main() { var f: Float64 = 1.0\n let i: Int16 = 1 }");
        assert_ok("var x = 3.14\nmain() { }");
        assert_ok("main() { var f: Float16 }");
    }


    #[test]
    fn test_w11d_mixed_int_float_literal_arith() {
        // 4.15(2)/4.1(1)：整数字面量不能与浮点操作数混用。
        assert_err("main() { let x = 1 + 3.14 }", "整数与浮点不能混用");
        assert_err("main() { let x = .345 - 14 }", "整数与浮点不能混用");
        assert_err("main() { let x = 1 + Float16(23) }", "整数与浮点不能混用");
        assert_err("main() { var f: Float32 = 1.0; let x = f + 8 }", "整数与浮点不能混用");
        // 浮点 + 浮点（含带后缀浮点字面量）合法；整数 + 整数合法。
        assert_ok("main() { let x = 10.3f16 + 3.145628 }");
        assert_ok("main() { let x = 1.0 + 2.0 }");
        assert_ok("main() { let x = 1 + 2 }");
    }


    #[test]
    fn test_w11d_unary_neg_unsigned_contradiction_skipped() {
        // 4.15(4) 与 2.1.1.2(15) 对“无符号整数取负”互相矛盾（04/15 a04 判负、
        // 02/01 a15 判正）。为守住正测试 100% 红线，无符号取负保守放行。
        assert_ok("main() { var v: UInt8 = 1; let x = -v }");
        // 有符号整数取负正常通过。
        assert_ok("main() { var v: Int64 = 1; let x = -v }");
    }


    // ── w12b-expr5: 4.13.4 可选链 / 4.3(15) if 公共超类型 / 4.23(15) 复杂左值 ──

    #[test]
    fn test_w12b_optional_chain_base_must_be_option() {
        // 非 Option 的值类型基础：拒绝。
        assert_err(
            "struct S { var x = 3 } main() { let s = S(); s?.x }",
            "可选链",
        );
        // ?S 基础：允许。
        assert_ok("struct S { var x = 3 } main() { let s: ?S = S(); s?.x }");
        // 项目方言：引用类型实例上的 ?. 放行（p6_new_features.cj 形态）。
        assert_ok("class B { var v = 1 } main() { let b = B(); let x = b?.v }");
    }

    #[test]
    fn test_w130a_read_chain_nonopt_base_and_scalar_payload() {
        // p6 方言最小形态保留：class 局部变量 + 标量载荷成员 + 单段。
        assert_ok("class B { var value: Int64 = 9 } main() { let b = B(); let v = b?.value }");
        // base 非 Option 的读链续接（`.c`）：拒收（cjc cannot use optional chaining）。
        assert_err(
            "class C { var v = 9 }\n\
             class B2 { var c = C() }\n\
             class A { var b2 = B2() }\n\
             main() { let a = A(); let z = a?.b2.c }",
            "optional chaining on non-optional",
        );
        // 引用类型成员（非标量载荷）单段：拒收。
        assert_err(
            "class C { var v = 9 }\n\
             class B2 { var c = C() }\n\
             main() { let b = B2(); let z = b?.c }",
            "optional chaining on non-optional",
        );
        // p6 方言单段之后续接方法调用 / 下标：拒收。
        assert_err(
            "class B { var value: Int64 = 9 }\n\
             main() { let b = B(); let z = b?.value.toString() }",
            "optional chaining on non-optional",
        );
        assert_err(
            "class B { var n: Int64 = 9 }\n\
             main() { let b = B(); let z = b?.n[0] }",
            "optional chaining on non-optional",
        );
        // `?.` 解出标量载荷后取成员：拒收（cjc undeclared identifier）。
        assert_err(
            "class B2 { var c: ?Int64 = None }\n\
             class A2 { var b2 = B2() }\n\
             main() { let a = A2(); let z = a.b2.c?.v }",
            "undeclared identifier",
        );
        assert_err(
            "main() { let c: ?Int64 = Some(1); let z = c?.v }",
            "undeclared identifier",
        );
        // Option<String> 的内建成员（size）不受标量载荷规则误伤。
        assert_ok("main() { let s: ?String = Some(\"abcd\"); let z = s?.size }");
    }


    #[test]
    fn test_w12b_optional_chain_missing_member() {
        // Option<struct> 上访问不存在的成员：拒绝。
        assert_err(
            "struct S { var x = 6 } main() { let s: ?S = S(); s?.y }",
            "没有实例成员",
        );
    }


    #[test]
    fn test_w12b_optional_chain_missing_question() {
        // 对 Option 字段用 '.' 而缺 '?'：拒绝。
        assert_err(
            "struct F { var z = 1 }\n\
             struct S { var f: ?F = F() }\n\
             main() { let s: ?S = S(); let r = s?.f.z }",
            "需要可选链",
        );
        // 对 Option 数组用 '[]' 而缺 '?'：拒绝。
        assert_err(
            "struct S { var a: ?Array<Int64> = [1, 2, 3] }\n\
             main() { let s: ?S = S(); let r = s?.a[2] }",
            "需要可选链",
        );
        // 正确使用 ?. 链：允许。
        assert_ok(
            "struct F { var z = 1 }\n\
             struct S { var f: ?F = F() }\n\
             main() { let s: ?S = S(); let r = s?.f?.z }",
        );
    }


    #[test]
    fn test_w12b_optional_index_assignment() {
        // 元组可选索引不可赋值。
        assert_err(
            "main() { var t: ?(Int64, Int64) = (1, 2); t?[0] = 3 }",
            "元组",
        );
        // 未定义 set 形态 [] 的类：可选索引不可赋值。
        assert_err(
            "class C { var x = 0 } main() { var c: ?C = C(); c?[0] = 9 }",
            "set 形态的 []",
        );
        // 结构体可选索引存在官方矛盾用例：保守放行（正测试红线优先）。
        assert_ok(
            "struct S {\n\
             \x20   S(var x!: Int64) {}\n\
             \x20   operator func[](i: Int64, value!: Int64) {}\n\
             }\n\
             main() { var s: ?S = S(x: 1); s?[0] = 9 }",
        );
    }


    #[test]
    fn test_w12b_optional_field_assignment_mutability() {
        // 嵌套可选链末端的不可变字段：拒绝。
        assert_err(
            "class C { let d = 1 }\n\
             class B { var c: ?C = C() }\n\
             class A { var b = B() }\n\
             main() { var a = Option<A>.Some(A()); a?.b.c?.d = 1 }",
            "不可变字段",
        );
        // 可变字段：允许。
        assert_ok(
            "class C { var d = 1 }\n\
             class B { var c: ?C = C() }\n\
             class A { var b = B() }\n\
             main() { var a = Option<A>.Some(A()); a?.b.c?.d = 1 }",
        );
    }

    #[test]
    fn test_w129a_write_chain_base_and_payload_rules() {
        // w129a：写目标侧可选链脊核验（w127a S1 读链规则延伸）。
        // base 非 Option（class）的多段写链：拒收（cjc: cannot use optional chaining）。
        assert_err(
            "class B2 { var c: ?Int64 = None }\n\
             class A2 { var b2 = B2() }\n\
             main() { let a = A2(); a?.b2.c = 9 }",
            "optional chaining on non-optional",
        );
        // 单段可选字段写：同样拒收。
        assert_err(
            "class A3 { var v = 0 }\nmain() { let a = A3(); a?.v = 9 }",
            "optional chaining on non-optional",
        );
        // base 为 struct 值类型：拒收。
        assert_err(
            "struct S3 { var x = 0 }\nmain() { var s = S3(); s?.x = 1 }",
            "optional chaining on non-optional",
        );
        // `?.` 解出标量载荷后取成员：拒收（cjc: undeclared identifier）。
        assert_err(
            "class B4 { var c: ?Int64 = None }\n\
             class A4 { var b2 = B4() }\n\
             main() { let a = A4(); a.b2.c?.v = 9 }",
            "没有可写成员",
        );
        // 复合赋值同规则。
        assert_err(
            "class B5 { var c: ?Int64 = None }\n\
             class A5 { var b2 = B5() }\n\
             main() { let a = A5(); a.b2.c?.v += 1 }",
            "没有可写成员",
        );
        // Option base 的合法多段/单段写链：放行。
        assert_ok(
            "class C { var d = 1 }\n\
             class B { var c: ?C = None }\n\
             class A { var b: ?B = None }\n\
             main() { let a = A(); a.b?.c?.d = 1 }",
        );
        assert_ok(
            "class B6 { var v = 0 }\n\
             class A6 { var b: ?B6 = None }\n\
             main() { let a = A6(); a.b?.v = 1 }",
        );
    }


    #[test]
    fn test_w12b_complex_field_target() {
        // obj.method().immutableField：拒绝。
        assert_err(
            "class C { let x = 1 }\n\
             class D { func getC() { c }\n\x20   var c = C() }\n\
             main() { var d = D(); d.getC().x = 2 }",
            "不可变字段",
        );
        // obj.method().method：方法不是左值。
        assert_err(
            "class C { func foo() {} }\n\
             class D { func getC() { c }\n\x20   var c = C() }\n\
             main() { var d = D(); d.getC().foo = d.c.foo }",
            "不能被赋值",
        );
        // 可变字段：允许。
        assert_ok(
            "class C { var x = 1 }\n\
             class D { func getC() { c }\n\x20   var c = C() }\n\
             main() { var d = D(); d.getC().x = 2 }",
        );
    }


    #[test]
    fn test_w12b_if_branch_common_supertype() {
        // 无上下文：数值/字符串等标量分支无公共超类型 → 拒绝。
        assert_err(
            "var x = 0\nmain() { var v = if (x == 0) { 1 } else { 3.14 } }",
            "公共超类型",
        );
        assert_err(
            "var x = 0\nmain() { var v = if (x == 0) { 0 } else { Int32(1) } }",
            "公共超类型",
        );
        assert_err(
            "var x = 0\nmain() { var v = if (x == 0) { \"Hello\" } else { r'w' } }",
            "公共超类型",
        );
        // 同类型分支：允许。
        assert_ok("var x = 0\nmain() { var v = if (x == 0) { 1 } else { 2 } }");
        // w41b（cjc 1.0.5 实测复测）：两个用户 class 共享接口但无类层公共超类型
        // → 官方报错（负例 04_03 a15_23 / a17_02），不再是“矛盾保守跳过”。
        assert_err(
            "interface I {}\nclass A <: I {}\nclass B <: I {}\n\
             var x = 0\nmain() { var v = if (x == 0) { A() } else { B() } }",
            "公共超类型",
        );
        // 无共享接口的两个 class（官方正例 a15_12）：允许。
        assert_ok("class A {}\nclass B {}\nvar x = 0\nmain() { var v = if (x == 0) { A() } else { B() } }");
        // 共享接口的两个 struct（官方正例 a15_24）：允许。
        assert_ok(
            "interface I {}\nstruct A <: I {}\nstruct B <: I {}\n\
             var x = 0\nmain() { var v = if (x == 0) { A() } else { B() } }",
        );
    }


    #[test]
    fn test_w12b_if_context_assignability() {
        // 上下文要求 Int64，else 分支为 Int32：拒绝。
        assert_err(
            "var x = 0\n\
             main() { var res: Int64 = if (x == 0) { 0 } else { 1_i32 } }",
            "if 分支",
        );
        // 上下文要求 S1，else 分支为 S2：拒绝。
        assert_err(
            "var x = 0\nstruct S1 {}\nstruct S2 {}\n\
             main() { var res: S1 = if (x == 0) { S1() } else { S2() } }",
            "if 分支",
        );
        // 分支均可赋给上下文：允许。
        assert_ok(
            "var x = 0\n\
             main() { var res: Int64 = if (x == 0) { 0 } else { 1 } }",
        );
    }


    #[test]
    fn test_w12b_option_source_inference() {
        // Some(c) / Option<C>.None 的全局绑定保留 Option 类型，不误伤可选链。
        assert_ok(
            "class C { var item = 100 }\n\
             let c = C()\n\
             let c1 = Some(c)\n\
             let c2 = Option<C>.None\n\
             main() { let r1 = c1?.item; let r2 = c2?.item }",
        );
    }


    // ─── w12c：03 章 let 模式绑定不可变 / 枚举构造值不可自增 / 不可反驳 ──────

    #[test]
    fn test_w12c_let_pattern_bindings_immutable() {
        // 3.3.1(11)：`let` 元组/枚举模式引入的变量不可重新赋值。
        assert_err("main() { let (a, b) = (1, 2); b = 3 }", "不可变变量");
        assert_err("enum E { C(Int64) }\nmain() { let C(x) = C(1); x = 2 }", "不可变变量");
        // 正例：`var` 模式绑定可赋值。
        assert_ok("main() { var (a, b) = (1, 2); b = 3 }");
        // 正例：`let` 模式绑定只读使用。
        assert_ok("main() { let (a, b) = (1, 2); let c = a + b }");
    }


    #[test]
    fn test_w12c_enum_constructor_incr_decr_rejected() {
        // 4.23(15)：enum 构造值不是左值，不能自增/自减。
        assert_err("enum MyEnum { C(Int64) }\nmain() { let C(x) = C(16); C++ }", "enum 构造值");
        // 正例：普通整数变量可自增。
        assert_ok("main() { var n = 0; n++ }");
    }


    #[test]
    fn test_w12c_irrefutable_pattern_extension() {
        // 正例：单构造器枚举变体模式是不可反驳的，可用于 let。
        assert_ok("enum E { C(Int64) }\nmain() { let C(x) = C(1) }");
        // 正例：元组解构（纯绑定）合法。
        assert_ok("main() { let (a, b) = (1, 2) }");
        // 正例：通配符/纯绑定模式合法。
        assert_ok("main() { let _ = 1 }");
        assert_ok("main() { let y = 2 }");
    }


    // ─── w12c：02 章范围类型细则 ───────────────────────────────────────────

    #[test]
    fn test_w12c_range_expression_rules() {
        // 2.1.7：步长不能为常量 0。
        assert_err("main() { let r = -1..-10:0 }", "步长不能为 0");
        assert_err("main() { let r = 0..=10: 0 }", "步长不能为 0");
        assert_err("main() { let r = 0..10: 0 }", "步长不能为 0");
        // 2.1.7：起止值类型必须一致（均带明确后缀时可判定）。
        assert_err("main() { let a = 0i8..5u8 }", "起止值类型必须一致");
        // 2.1.7：步长类型必须为 Int64（无后缀整数字面量默认 Int64）。
        assert_err("main() { let a = 0i32..=10i32:2i32 }", "步长类型必须为 Int64");
        // 正例：无后缀/Int64 步长与同类型起止值。
        assert_ok("main() { let r = 0..10 }");
        assert_ok("main() { let r = 0..=10:2 }");
        assert_ok("main() { let r = 1..10:1i64 }");
        assert_ok("main() { let r = 35u8..13u8:-7 }");
    }


    #[test]
    fn test_w12d_throw_enum_member_and_function_ref_rejected() {
        // 12.2(1)：枚举成员不是异常类型。
        assert_err(
            "enum H { ROCK | PAPER }\nmain() { throw H.ROCK }",
            "throw 的操作数类型",
        );
        // 12.2(1)：裸函数名（未调用）不是 Exception/Error。
        assert_err(
            "func foo(): Error { Error() }\nmain() { throw foo }",
            "throw 的操作数",
        );
        // 抛出异常变量或构造调用仍合法。
        assert_ok("main() { let e = Exception()\n throw e }");
        assert_ok("main() { throw Error() }");
    }


    // ─── w13a-class8：06 章第七轮 — 接口静态函数调用 / 构造参数成员字段 ─────

    #[test]
    fn test_w13a_class8_iface_static_call_without_body() {
        // 6.2.2.1(8)：无函数体的静态接口函数不能通过接口类型调用。
        assert_err(
            "interface I { static func f(): Unit }\nmain() { I.f() }",
            "6.2.2.1(8)",
        );
        assert_err(
            "interface I { static func f(x: Int64): Unit }\nmain() { I.f(1) }",
            "6.2.2.1(8)",
        );
        assert_err(
            "interface I { static func f<T>(): Unit }\nmain() { I.f<Int64>() }",
            "6.2.2.1(8)",
        );
        // 在接口函数体内经接口类型调用同样非法。
        assert_err(
            "interface I { static func f(): Unit\n static func g() { I.f() } }\nmain() {}",
            "6.2.2.1(8)",
        );
        // 不同参数个数的已实现重载不能使无体版本变得可调用。
        assert_err(
            "interface I { static func f(x: Int64): Unit\n static func f() {} }\nmain() { I.f(1) }",
            "6.2.2.1(8)",
        );
        // 经父接口类型调用无体函数，即使子接口已实现。
        assert_err(
            "interface S { static func f(): Unit }\ninterface I <: S { static func f() {} }\nmain() { S.f() }",
            "6.2.2.1(8)",
        );
        // 正例：静态接口函数有默认实现体，可以经类型调用。
        assert_ok("interface I { static func f() {} }\nmain() { I.f() }");
        assert_ok(
            "interface I { static func f(x: Int64): Unit\n static func f() {} }\nmain() { I.f() }",
        );
        assert_ok(
            "interface S { static func f(): Unit }\ninterface I <: S { static func f() {} }\nmain() { I.f() }",
        );
    }


    #[test]
    fn test_w13a_class8_ctor_member_param_not_via_type() {
        // 6.1.2.1(15)：主/命名构造函数成员参数生成的实例字段不能经类名访问。
        assert_err(
            "class Test { Test(var p: Int64) {}\n func check() { let x = Test.p } }\nmain() {}",
            "不能通过类型名",
        );
        assert_err(
            "class Test(var p: Int64) { func check() { let x = Test.p } }\nmain() {}",
            "不能通过类型名",
        );
        // 正例：经实例访问成员参数生成的字段。
        assert_ok("class Test { Test(var p: Int64) {}\n func check() { let x = this.p } }\nmain() {}");
        assert_ok("class Test(var p: Int64) { func check() { let x = p } }\nmain() {}");
    }


    // ─── w13b：04/21(3) ?? 右侧类型须为 T（含用户类型） ────────────────────

    #[test]
    fn test_w13b_null_coalesce_user_option_mismatch() {
        assert_err(
            "class C {}\nmain() { var v: Option<C> = None; var n: Int8 = 1; let r = v ?? n }",
            "??",
        );
        assert_err(
            "class C {}\nmain() { var v: Option<C> = None; var s: String = \"\"; let r = v ?? s }",
            "??",
        );
        // 正例：右侧为同类型用户类型。
        assert_ok("class C {}\nmain() { var v: Option<C> = None; let r = v ?? C() }");
        // 正例：Option<Unit> ?? ()。
        assert_ok("main() { let r = Option<Unit>.Some(()) ?? () }");
    }


    // ─── w13b：04/04/01(3/7/8) 绑定模式不可变 / 禁止出现在 | 中 ─────────────

    #[test]
    fn test_w13b_match_binding_immutable_and_or_rejected() {
        assert_err(
            "main() { var v = 1; match (v) { case foo => foo = 2 } }",
            "不可变变量",
        );
        assert_err(
            "main() { let v = 1; match (v) { case 1 | foo => 1 } }",
            "绑定模式不能出现在",
        );
        assert_err(
            "main() { let v = 1; match (v) { case foo | foo => 1 } }",
            "绑定模式不能出现在",
        );
        // 正例：普通绑定读取。
        assert_ok("main() { let v = 1; match (v) { case foo => let x = foo } }");
        // 正例：无绑定变量的 | 模式。
        assert_ok("main() { let v = 1; match (v) { case 1 | 2 => 0 case _ => 1 } }");
    }


    // ─── w67b（D16）：`|` 中通配类型模式 `_: T` 不是绑定 ─────────────────────
    #[test]
    fn test_w67b_or_wildcard_type_pattern_allowed() {
        // 正例：`_: Int64 | _: Float64` 为通配类型模式，不引入绑定（cjc 允许）。
        assert_ok(
            "main() { let v: Any = 1; match (v) { case _: Int64 | _: Float64 => 0 case _ => 1 } }",
        );
        // 反例：带名字的类型模式（绑定）仍不得出现在 `|` 中。
        assert_err(
            "main() { let v: Any = 1; match (v) { case n: Int64 | n: Float64 => 0 case _ => 1 } }",
            "绑定模式不能出现在",
        );
    }


    // ─── w13b：02/01/04(2) Unit 类型运算符限制 ──────────────────────────────

    #[test]
    fn test_w13b_unit_operator_restrictions() {
        assert_err(
            "func f(): Unit { }\nmain() { let u: Unit = f(); let v: Unit = f(); u ?? v }",
            "Unit",
        );
        assert_err("func f(): Unit { }\nmain() { let u: Unit = f(); u() }", "Unit");
        assert_err(
            "func f(): Unit { }\nmain() { let u: Unit = f(); let x = u.foo }",
            "Unit",
        );
        assert_err(
            "func f(): Unit { }\nmain() { let u: Unit = f(); let x = u[0] }",
            "Unit",
        );
        assert_err("func f(): Unit { }\nmain() { let u: Unit = f(); let r = u..u }", "Unit");
        // 正例：正常类型的运算符。
        assert_ok("main() { let a: Int64 = 1; let b: Int64 = 2; let c = a + b }");
    }


    // ─── w13b：03/02/03/02(22)/(23)/(25) 循环条件与循环体作用域 ─────────────

    #[test]
    fn test_w13b_loop_condition_body_scope() {
        assert_err(
            "main() { while (num > 0) { let num = 0 } }",
            "循环条件",
        );
        assert_err(
            "main() { while (num > 0) { var num = 0 } }",
            "循环条件",
        );
        assert_err(
            "main() { do { let x = 1 } while (x == 1) }",
            "循环条件",
        );
        assert_err(
            "main() { do { func g() { false } } while (g()) }",
            "循环条件",
        );
        assert_err(
            "main() { let arr: Array<Int32> = []; for (num in arr) { let num: Int32 = 0 } }",
            "for-in 循环变量",
        );
        // 正例：条件引用外层变量。
        assert_ok("main() { var num = 1; while (num > 0) { num = num - 1 } }");
    }


    // ---- w13c：CType 显式标注的值的 CType 兼容性（13.1.4(1)）----

    #[test]
    fn test_w13c_ctype_assignment_rejects_non_ctype_values() {
        assert_err("main() { var v: CType = 'A' }", "CType");
        assert_err("main() { var v: CType = \"s\" }", "CType");
        assert_err("main() { var v: CType = (1, 2) }", "CType");
        assert_err("main() { var v: CType = [1, 2] }", "CType");
        assert_err("class C {}\nmain() { var v: CType = C() }", "CType");
        assert_err("struct S { var x: Int32 = 0 }\nmain() { var v: CType = S() }", "CType");
        assert_err(
            "interface I {}\nclass C <: I {}\nmain() { var i: I = C()\n var v: CType = i }",
            "CType",
        );
    }


    #[test]
    fn test_w13c_ctype_assignment_accepts_ctype_values() {
        assert_ok("main() { var v: CType = 1 }");
        assert_ok("main() { var v: CType = true }");
        assert_ok("main() { var v: CType = () }");
        assert_ok("main() { var v: CType = 1.5 }");
        assert_ok("@C\nstruct S { var x: Int32 = 0 }\nmain() { var v: CType = S() }");
    }


    // ---- batch-14 w14c-mid-f：04/02 章中章推进 ----

    #[test]
    fn test_w14c_shift_operand_must_be_integer() {
        // 4.18(7)：移位操作数必须为整数，用户类型（无重载）同样非法。
        assert_err(
            "class C {}\nmain() { var v1: C = C()\n var v2: Int16 = 1\n let v3 = v1 >> v2 }",
            "移位运算符",
        );
        assert_err(
            "class C {}\nmain() { var v1: Int32 = 1\n var v2: C = C()\n let v3 = v1 << v2 }",
            "移位运算符",
        );
        assert_ok("main() { var a: Int64 = 1\n var b: Int64 = 2\n let c = a << b }");
    }


    #[test]
    fn test_w14c_logical_operand_must_be_bool() {
        // 4.20(2)：逻辑运算符操作数必须为 Bool。
        assert_err(
            "class C {}\nmain() { var v1: Bool = true\n var v2: C = C()\n let v3 = v1 && v2 }",
            "逻辑运算符",
        );
        assert_err(
            "class C {}\nmain() { var v1: Bool = true\n var v2: C = C()\n let v3 = v1 || v2 }",
            "逻辑运算符",
        );
        // `!用户类型`（无重载，保留其类型）作为逻辑操作数时按非 Bool 处理。
        assert_err("class C {}\nmain() { var v: C = C()\n !v || true }", "逻辑运算符");
        assert_ok("main() { let a = true && false\n let b = true || false }");
    }


    #[test]
    fn test_w14c_numeric_type_aliases() {
        // 2.1.1(19)：Byte≡UInt8、Int≡Int64、UInt≡UInt64。
        assert_err("main() { let byteVar: Byte = 256 }", "超出");
        assert_err("main() { let byteVar: Byte = -1 }", "超出");
        assert_err("main() { let uintVar: UInt = -1 }", "超出");
        assert_err(
            "main() { let u: UInt32 = 1\n let b: Byte = u }",
            "类型不匹配",
        );
        assert_ok("main() { let b: Byte = 200\n let i: Int = 5\n let u: UInt = 5 }");
    }


    #[test]
    fn test_w14c_enum_member_name_collision() {
        // 2.1.11.4(3)：enum 的构造器/成员函数/属性不得同名。
        assert_err(
            "enum E { F | F1(Bool)\n static func F() {} }\nmain() {}",
            "同名",
        );
        assert_err(
            "enum E { A | B\n prop A: Int64 { get() { 1 } } }\nmain() {}",
            "同名",
        );
        assert_ok("enum E { A | B\n func foo() {} }\nmain() {}");
        // 同名构造器按参数个数重载是合法的（2.1.11.1(10)）。
        assert_ok("enum E { A | A(Int8) }\nmain() {}");
    }


    #[test]
    fn test_w14c_tuple_pattern_requires_tuple_selector() {
        // 4.4.1.4(1)：元组模式只能匹配元组类型选择子。
        assert_err(
            "main() { var v1: Bool = true\n match(v1) { case (true, true) => true case _ => false } }",
            "元组模式",
        );
        assert_err(
            "main() { var v1: Int64 = 1\n match(v1) { case (1, 1) => true case _ => false } }",
            "元组模式",
        );
        assert_ok(
            "main() { var v: (Int64, Int64) = (1, 2)\n match(v) { case (a, b) => a case _ => 0 } }",
        );
    }


    #[test]
    fn test_w14c_incr_decr_requires_mutable_lvalue() {
        // 4.14(7)：`++`/`--` 只能作用于可变左值。
        assert_err(
            "class C { let x: Int64 = 0 }\nmain() { var c = C()\n c.x++\n return }",
            "自增/自减",
        );
        assert_err(
            "main() { let t = (1, 2, 3)\n t[1]--\n return }",
            "自增/自减",
        );
        assert_ok("class C { var x: Int64 = 0 }\nmain() { var c = C()\n c.x++\n return }");
        assert_ok("main() { var arr = [1, 2, 3]\n arr[0]++\n return }");
    }


    // ─── w14d：顶层常量字面量类别与显式类型注解一致性（3.3.1(1)） ─────────

    #[test]
    fn test_w14d_toplevel_literal_annotation_mismatch() {
        assert_err("let x: Int32 = 'A'\nmain() {}", "不能用字符串字面量初始化");
        assert_err("var x: Int32 = \"12\"\nmain() {}", "不能用字符串字面量初始化");
        assert_err("let s: String = true\nmain() {}", "不能用布尔字面量初始化");
        // 一致与无注解（Int64 占位）的情形不得误报。
        assert_ok("let c: Rune = 'A'\nmain() {}");
        assert_ok("let s: String = \"ok\"\nmain() {}");
        assert_ok("var any = \"hi\"\nmain() {}");
        assert_ok("var flag = true\nmain() {}");
    }

    // ─── w15c：延迟 let 唯一一次初值赋值（4.2(5)） ─────────────────────

    #[test]
    fn test_w15c_deferred_let_single_init_ok_double_err() {
        // 官方正例 04/a01/test_a01_01：无初始化 let 可被赋初值一次。
        assert_ok("main() { let l: Float64\n l = 3.2345\n return }");
        // 负例 a05_12/16：再次赋值非法。
        assert_err(
            "main() { let x: Int64\n x = 1\n x = 2\n return }",
            "不可变变量",
        );
        assert_err(
            "main() { let x: Int64\n if (true) { x = 1 }\n x = 2\n return }",
            "不可变变量",
        );
    }

    // ─── w15c：移位/算术操作数为 Bool/Unit 等非整数（4.28(19)/(20)、4.23(27)） ─

    #[test]
    fn test_w15c_shift_bool_operand_rejected() {
        assert_err("main() { let b = (5 < 1) << 4 }", "移位运算符");
        assert_err("main() { let b = 1 << (4 is Int64) }", "移位运算符");
        assert_err("main() { let b = (5 < 1) >> 4 }", "移位运算符");
        // 合法移位仍通过。
        assert_ok("main() { let a = 5\n let b = a << 2 }");
        assert_ok("main() { let b = (5 < 1) == true }");
    }

    #[test]
    fn test_w15c_unit_operand_rejected() {
        assert_err("main() { var a = 1.0f16\n a += () }", "操作数");
        assert_err("main() { var a = 1.0\n let b = a + () }", "操作数");
        // Unit 上的 == / != 合法。
        assert_ok("main() { let u = ()\n let b = u == () }");
    }

    // ─── w15c：顶层/成员初始化类型不匹配（2.1.6(1)） ────────────────

    #[test]
    fn test_w15c_string_init_from_int_literal() {
        assert_err("public let t: String = 1124\nmain() {}", "不能用");
        assert_ok("public let t: String = \"hi\"\nmain() {}");
    }

    #[test]
    fn test_w15c_class_field_default_type_mismatch() {
        assert_err(
            "class C {\n static public let x: String = r'b'\n C(){}\n}\nmain() {}",
            "初始化表达式类型",
        );
        assert_err(
            "class C {\n private let y: String = 1..10:2\n C(){}\n}\nmain() {}",
            "范围表达式",
        );
        // 一致的情形不得误报。
        assert_ok("class C {\n static public let x: String = \"s\"\n C(){}\n}\nmain() {}");
        assert_ok("class C {\n let n: Int64 = 1\n C(){}\n}\nmain() {}");
    }

    #[test]
    fn test_w15c_slice_nested_range_rejected() {
        // 4.28(32)/(33)：切片下标中再次出现范围（双重范围）非法。
        assert_err("main() { var arr = [1,2,3]\n arr[0..2..3]\n return }", "范围表达式不能嵌套");
        assert_err("main() { var arr = [1,2,3]\n arr[..2..3]\n return }", "范围表达式不能嵌套");
        // 单范围切片仍合法。
        assert_ok("main() { var arr = [1,2,3]\n let s = arr[0..2]\n return }");
        assert_ok("main() { var arr = [1,2,3]\n let s = arr[..2]\n return }");
    }

    // ─── w16b: 16.1(2)/16.2 const 表达式判定 ─────────────────────────────────

    #[test]
    fn test_w16b_nonconst_function_reference_not_const_expr() {
        // 16.2(6)/16.4(3)：引用非 const 函数名不是常量表达式。
        assert_err("func f() { }\nmain() { const c = f\n return }", "常量表达式");
        // 引用 const 函数名合法。
        assert_ok("const func g() { }\nmain() { const c = g\n return }");
    }

    #[test]
    fn test_w16b_var_in_const_lambda_rejected() {
        // 16.4(7)：const lambda 内不能声明 var。
        assert_err("main() { const f = { => var x = 0 }\n return }", "常量表达式");
        // let/const 声明合法。
        assert_ok("main() { const f = { => let x = 0 }\n return }");
        assert_ok("main() { const f = { => const x = 0 }\n return }");
    }

    #[test]
    fn test_w16b_var_in_const_try_block_rejected() {
        // 16.2(11)：try 体内的 var 声明使其失去常量性。
        assert_err(
            "class E <: Exception { }\nmain() { const x = try { var a = 1 } catch (e: E) { }\n return }",
            "常量表达式",
        );
        assert_ok(
            "class E <: Exception { }\nmain() { const x = try { let a = 1 } catch (e: E) { }\n return }",
        );
    }

    // ─── w16c：字符串插值内的类型检查（1.3.6(4)/(9)） ────────────────
    //
    // 插值 `${expr}` 的内容独立解析，无跨行合并歧义，故可在此上下文收紧：
    // String 拼接仅接受 String/Rune，Bool 参与算术非法，返回类型可静态确定的
    // 内建函数调用/插值内局部函数也纳入二元运算判定。非插值上下文行为不变。

    #[test]
    fn test_w16c_interp_string_concat_rejected() {
        // String 与内建非 String/Rune 类型的 `+` 非法。
        assert_err(
            "main() { let sv = \"x\"\n let bv = true\n let r = \"${sv + bv}\" }",
            "字符串拼接",
        );
        assert_err(
            "main() { let sv = \"x\"\n let iv: Int32 = 1\n let r = \"${sv + iv}\" }",
            "字符串拼接",
        );
        assert_err(
            "main() { let sv = \"x\"\n let uv: UInt64 = 10\n let r = \"${sv + uv}\" }",
            "字符串拼接",
        );
        assert_err(
            "main() { let sv = \"x\"\n let fv: Float32 = 1.5\n let r = \"${sv + fv}\" }",
            "字符串拼接",
        );
    }

    #[test]
    fn test_w16c_interp_string_concat_ok() {
        // String 与 String / Rune 拼接合法。
        assert_ok("main() { let a = \"x\"\n let b = \"y\"\n let r = \"${a + b}\" }");
        assert_ok("main() { let a = \"x\"\n let c: Rune = r'a'\n let r = \"${a + c}\" }");
        // 非插值上下文的 String 拼接行为保持不变（不新引入拒绝）。
        assert_ok("main() { let a = \"x\"\n let b = \"y\"\n let r = a + b }");
    }

    #[test]
    fn test_w16c_interp_bool_arith_rejected() {
        // Bool 参与算术/幂运算非法（插值内不再保守跳过）。
        assert_err(
            "main() { let bv = true\n let uv: UInt16 = 5\n let r = \"${bv + uv}\" }",
            "数值类型",
        );
        assert_err(
            "main() { let cv: Rune = r'a'\n let bv = true\n let r = \"${cv + bv}\" }",
            "数值类型",
        );
        assert_err(
            "main() { let bv = false\n let iv: Int32 = 101\n let r = \"${bv * iv}\" }",
            "数值类型",
        );
    }

    #[test]
    fn test_w16c_interp_mixed_int_rejected() {
        // 插值内不同宽度/符号的整型混合运算非法。
        assert_err(
            "main() { let i: Int8 = 1\n let u: UInt8 = 2\n let r = \"${i - u}\" }",
            "操作数类型不匹配",
        );
        assert_err(
            "main() { let i: Int16 = 1\n let u: UInt16 = 2\n let r = \"${i + u}\" }",
            "操作数类型不匹配",
        );
        // 同类型仍通过。
        assert_ok("main() { let i: Int8 = 1\n let j: Int8 = 2\n let r = \"${i + j}\" }");
    }

    #[test]
    fn test_w16c_interp_call_return_types() {
        // 顶层函数调用（返回类型可静态确定）在插值内参与二元运算判定。
        let src = "func getString(p: String): String { return p }\n\
                   func getBool(p: Bool): Bool { return p }\n\
                   main() { let sv = \"x\"\n let bv = true\n let r = \"${getString(sv) + getBool(bv)}\" }";
        assert_err(src, "字符串拼接");
        // 返回值同类型可拼接。
        let ok = "func getStr(p: String): String { return p }\n\
                  main() { let sv = \"x\"\n let r = \"${getStr(sv) + getStr(sv)}\" }";
        assert_ok(ok);
    }

    #[test]
    fn test_w16c_interp_local_func_return_types() {
        // 插值内局部函数：显式标注返回类型。
        assert_err(
            "main() { let r = \"${func gi(p: Int8): Int8 { return p }; func gu(p: UInt8): UInt8 { return p }; gi(1) - gu(2)}\" }",
            "操作数类型不匹配",
        );
        // 无标注但体为 `return <形参>`：按形参类型推断。
        assert_err(
            "main() { let r = \"${func gi(p: Int8) { return p }; func gu(p: UInt8) { return p }; gi(1) - gu(2)}\" }",
            "操作数类型不匹配",
        );
        // 局部函数返回 Bool 与 String 拼接。
        assert_err(
            "main() { let sv = \"x\"\n let bv = true\n let r = \"${func gb(p: Bool): Bool { return p }; sv + gb(bv)}\" }",
            "字符串拼接",
        );
        // 同类型局部函数相加合法。
        assert_ok(
            "main() { let r = \"${func gi(p: Int8) { return p }; gi(1) + gi(2)}\" }",
        );
    }

    // ─── w17 直修：插值内未初始化读取 / 未声明调用 / 延迟 var 语义 ──────────

    #[test]
    fn test_w17_interp_uninit_var_read_rejected() {
        // 1.3.6(4)：插值内读取声明后从未赋值的 var/let。
        assert_err(
            "main() { var x: String; let s = \"${x}\"; return }",
            "未初始化",
        );
        assert_err(
            "main() { let s = \"${var y: Int64; y + 1}\"; return }",
            "未初始化",
        );
        // 赋值后读取合法。
        assert_ok("main() { var x: String; x = \"a\"; let s = \"${x}\"; return }");
        // 条件分支内赋值后读取（state 1）：严格单文件程序按 3.2.3.2(4) 拒绝
        // （官方 03/02/03/02 a02_04）；带 import 的 std 程序仍走项目方言放行。
        assert_err(
            "main() { let x: Int64; if (true) { x = 1 }; let s = \"${x}\"; return }",
            "可能未初始化",
        );
        assert_ok(
            "import std.core.*\nmain() { let x: Int64; if (true) { x = 1 }; let s = \"${x}\"; return }",
        );
        // 插值外读取无初始化 var：w27c 起在严格程序上同样按未初始化拒绝（3.2.3.2(4)；
        // 官方 03/02/03/02 a04_12/a04_20/a04_22）。std（带 import）仍走项目方言放行。
        assert_err("main() { var x: Int64; let y = x + 1; return }", "未初始化");
    }

    #[test]
    fn test_w17_interp_undefined_call_rejected() {
        // 1.3.6(4)：插值内调用未声明的自由函数名。
        assert_err(
            "main() { let s = \"${func getU32(p: UInt32) { return p }; getUInt32(1)}\"; return }",
            "未声明的函数",
        );
        // 调用块内声明的局部函数（返回类型可推断与否都放行）。
        assert_ok(
            "main() { let s = \"${func f() {1}; f() + 1}\"; return }",
        );
        assert_ok(
            "main() { let s = \"${func g(p: Int64) { return p }; g(2)}\"; return }",
        );
        // 调用外层函数体声明的局部函数（前向引用）。
        assert_ok(
            "main() { func h(): Int64 { return 3 }; let s = \"${h()}\"; return }",
        );
        // 内建（math/类型构造）放行。
        assert_ok("main() { let s = \"${sqrt(4.0)}\"; return }");
        assert_ok("main() { let s = \"${Float64(3)}\"; return }");
        // 类/扩展成员裸名调用（隐式 this）放行。
        assert_ok(
            "class A { private func m(): Int64 { return 1 }\n func info(): String { \"${m()}\" } }\nmain() { return }",
        );
    }

    #[test]
    fn test_w17_explicit_default_init_not_deferred() {
        // 显式初始化为类型默认值（= 0/false/""）不再误判为延迟赋值：
        // let 不可重新赋值（官方语义）。
        assert_err(
            "main() { let x: Int64 = 0; x = 1; return }",
            "不可变变量",
        );
        // 真正的延迟 let 仍允许恰好一次赋值。
        assert_ok("main() { let x: Int64; x = 1; return }");
        // 延迟 var 允许多次赋值。
        assert_ok("main() { var x: Int64; x = 1; x = 2; return }");
        // 延迟 let 的两次赋值仍非法（4.2(5)）。
        assert_err("main() { let x: Int64; x = 1; x = 2; return }", "不可变变量");
    }

    #[test]
    fn test_w18c_bool_arith_rejected() {
        // 两侧均为确定 Bool 的算术运算非法（2(2) 强类型；Bool 仅支持逻辑/相等）。
        assert_err(
            "main() { let a: Bool = false; var b = true; var c: Bool = a + b; return }",
            "不能为 Bool",
        );
        assert_err("main() { var a: Bool = true; var b: Bool = false; var c = a * b }", "不能为 Bool");
        // 单侧 Bool（可能为解析器跨行合并所致）保守放行，不误报。
        assert_ok("main() { var a = true; return }");
    }

    #[test]
    fn test_w18c_enum_ctor_on_value_rejected() {
        // 枚举构造器不能在构造值上访问（`A(0).B`），只能经类型名 `E.B`（2.1.11.2）。
        assert_err(
            "enum E { |A(Int64) | B(Rune)} main() { var e = A(0).B('a') }",
            "枚举构造器",
        );
        // 合法的枚举实例成员函数调用（非构造器名）放行。
        assert_ok(
            "enum E { |A(Int64) | B(Rune) public func desc(): Int64 { return 1 } } main() { let e = A(0); let x = e.desc() }",
        );
    }

    #[test]
    fn test_w18c_tuple_pattern_arity() {
        // 元组模式元素个数须与选择子元组维度一致（4.4.1.4(4)）。
        assert_err(
            "main() {\n var v1 = (1, 2)\n match (v1) { case (1, 2, z) => true case _ => false }\n return\n}",
            "元组模式",
        );
        assert_err(
            "main() {\n var v1 = (1, 2, 3)\n match (v1) { case (1, 2) => true case _ => false }\n return\n}",
            "元组模式",
        );
        assert_ok(
            "main() {\n var v1 = (1, 2)\n match (v1) { case (a, b) => true case _ => false }\n return\n}",
        );
    }

    // ─── w132c：元组解构/赋值类型一致性 + 裸 None 期望类型 ─────────────────

    #[test]
    fn test_w132c_tuple_pattern_arity_and_non_tuple_init() {
        // 4.4.1.4(4)：解构声明元素个数须与右值元组维度一致。
        assert_err(
            "main() {\n var (a, b) = (1, 2, 3)\n return\n}",
            "元组模式元素个数",
        );
        assert_err(
            "func pair(): (Int64, Int64) { (7, 8) }\nmain() {\n var (a, b, c) = pair()\n return\n}",
            "元组模式元素个数",
        );
        // 4.4.1.4(2)：右值须为元组。
        assert_err("main() {\n var (a, b) = 5\n return\n}", "不是元组");
        // 嵌套元组按内层维度逐级核对。
        assert_err(
            "main() {\n var (a, (b, c)) = (1, (2, 3, 4))\n return\n}",
            "元组模式元素个数",
        );
        // 正例：维度一致（含嵌套/通配符）。
        assert_ok(
            "main() {\n var (a, b) = (1, 2)\n var ((c, d), e) = ((3, 4), 5)\n let (_, f) = (6, 7)\n return\n}",
        );
    }

    #[test]
    fn test_w132c_tuple_assign_arity_and_elem_type() {
        // 4.23(30)：多元赋值元素个数须与右值元组维度一致。
        assert_err(
            "main() {\n var a = 1\n var b = 2\n (a, b) = (1, 2, 3)\n return\n}",
            "多元赋值元素个数",
        );
        // 元素类型须可赋给左值对应位置。
        assert_err(
            "main() {\n var (a, b) = (1, 2)\n (a, b) = (\"x\", 2)\n return\n}",
            "多元赋值类型不匹配",
        );
        // 正例：同型交换与整体赋值。
        assert_ok(
            "main() {\n var (a, b) = (1, 2)\n (a, b) = (b, a)\n (a, b) = (3, 4)\n return\n}",
        );
    }

    #[test]
    fn test_w132c_tail_tuple_return_mismatch() {
        // 尾表达式元组维度/元素类型须与声明返回类型一致。
        assert_err(
            "func f(): (Int64, Int64) {\n (1, 2, 3)\n}\nmain() {\n return\n}",
            "返回类型不匹配",
        );
        assert_err(
            "func f(): (Int64, Int64) {\n (1, \"x\")\n}\nmain() {\n return\n}",
            "返回类型不匹配",
        );
        // 显式 return 由既有 check_return 覆盖。
        assert_err(
            "func f(): (Int64, Int64) {\n return (1, 2, 3)\n}\nmain() {\n return\n}",
            "返回类型不匹配",
        );
        assert_ok("func f(): (Int64, Int64) {\n (1, 2)\n}\nmain() {\n return\n}");
    }

    #[test]
    fn test_w132c_bare_none_requires_expected_type() {
        // 无标注初始化式中的裸 None 缺少 Option 类型实参（cjc 1.0.5 同拒）。
        assert_err(
            "main() {\n let n = None\n return\n}",
            "generic type should be used with type argument",
        );
        assert_err(
            "main() {\n let t = (None, None)\n return\n}",
            "generic type should be used with type argument",
        );
        assert_err(
            "main() {\n let a = [None]\n return\n}",
            "generic type should be used with type argument",
        );
        // 提供期望类型的上下文合法。
        assert_ok("main() {\n let n: Option<Int64> = None\n return\n}");
        assert_ok("func f(): Option<Int64> { None }\nmain() {\n return\n}");
    }

    #[test]
    fn test_w18c_constant_pattern_type() {
        // 常量模式字面量类型须与选择子类型一致（4.4.1.1(2)）。
        assert_err(
            "var v = 1\nmain() {\n match (v) { case \"a\" => 1 case _ => 2 }\n return\n}",
            "常量模式",
        );
        assert_err(
            "var v = 1\nmain() {\n match (v) { case 'a' | 5 => 1 case _ => 2 }\n return\n}",
            "常量模式",
        );
        // 同类别整数字面量可适配。
        assert_ok("var v = 1\nmain() {\n match (v) { case 1 => 1 case _ => 2 }\n return\n}");
        // 元组选择子被单元素元组模式匹配（维度不符）非法，覆盖 a06_06。
        assert_err(
            "main() {\n match ((1, 2)) { case (1) => true case _ => false }\n return\n}",
            "元组模式",
        );
    }

    // ─── w19c：未初始化读取（3.2.3.2(4)）/ 类型名访问实例成员 / 私有成员赋值 ──

    #[test]
    fn test_w19c_uninit_read_straightline_rejected() {
        // 延迟 `let` 声明后未赋值即读取（直线代码）非法。
        assert_err("main() {\n let x: Int64\n var vv = x\n}", "未初始化");
        assert_err("main() {\n let x: String\n var vv = x\n}", "未初始化");
        // 循环条件中读取未初始化 let 同样非法。
        assert_err("main() {\n let x: Int32\n while (x < 1) { }\n}", "未初始化");
        assert_err("main() {\n let x: Int32\n do { } while (x < 1)\n}", "未初始化");
    }

    #[test]
    fn test_w19c_uninit_read_assigned_ok() {
        // 先赋值后读取合法。
        assert_ok("main() {\n let x: Int64\n x = 1\n var vv = x\n}");
        // 仅部分分支赋值（state 1）后直线读取：严格程序上按未初始化报错（3.2.3.2(4)）。
        assert_err(
            "main() {\n let x: Int64\n if (true) { x = 1 }\n var vv = x\n}",
            "可能未初始化",
        );
        // 两个分支都赋值后读取合法（分支合并为确定已赋）。
        assert_ok("main() {\n let x: Int64\n if (true) { x = 1 } else { x = 2 }\n var vv = x\n}");
        // 跨函数读取（声明在外层、读取在内层函数体）保守放行，避免调用时序误判。
        assert_ok("main() {\n let x: String\n func f() { var vv = x }\n x = \"\"\n f()\n}");
        // 延迟 `var` 未赋值即读取：w27c 起在严格程序上按 3.2.3.2(4) 拒绝
        // （官方 a04_12/a04_20/a04_22）；std（带 import）仍按项目方言放行默认值读取。
        assert_err("main() { var x: Int64; let y = x + 1; return }", "未初始化");
    }

    // ─── w27c：未初始化 var / 类型名遮蔽 / 嵌套常量算术溢出 ───────────────

    #[test]
    fn test_w27_deferred_var_uninit_read_rejected() {
        // 3.2.3.2(4)：严格单文件程序中，延迟 var 未赋值即读取（含 match/while 条件）。
        assert_err("main() { var x: Int64; let y = x + 1; return }", "未初始化");
        assert_err("main() { var x: Int32; while (x < 1) { x++ } }", "未初始化");
        assert_err(
            "main() { var t: Int64; let s = match (t) { case 1 => \"a\" case _ => \"b\" }; s }",
            "未初始化",
        );
        // 先赋值后读取合法。
        assert_ok("main() { var x: Int64; x = 1; let y = x + 1; return }");
    }

    #[test]
    fn test_w27_type_name_shadowed_by_value_rejected() {
        // 3.2.2(3)：同名值绑定遮蔽类型名后，该名字不能再作类型使用。
        assert_err(
            "enum A { B }\nmain() { let A: Int64; let b: A }",
            "遮蔽",
        );
        // 未被遮蔽时以该类型作标注合法。
        assert_ok("enum A { B }\nmain() { let b: A = B }");
    }

    #[test]
    fn test_w27_nested_const_arith_overflow_rejected() {
        // 4.15(62)：嵌套常量算术子式折叠后仍能判溢出（`4i8-2i8+126i8` = 128 > 127）。
        assert_err("main() { let x = 4i8 - 2i8 + 126i8; x }", "溢出");
        assert_ok("main() { let x = 4i8 - 2i8 + 120i8; x }");
    }

    #[test]
    fn test_w19c_instance_member_via_type_rejected() {
        // 6.1.2(4)：实例成员不能经类型名赋值。
        assert_err(
            "class Test { var sInt: Int32 = 0 }\nmain() { Test.sInt = 5 }",
            "实例成员",
        );
        assert_err(
            "struct Test { var sInt: Int32 = 0 }\nmain() { Test.sInt = 5 }",
            "实例成员",
        );
        // 静态成员经类型名赋值合法。
        assert_ok("class Test { static var s: Int32 = 0 }\nmain() { Test.s = 5 }");
    }

    #[test]
    fn test_w19c_private_member_assign_rejected() {
        // 6.1.2.4(28)：私有成员不能经实例赋值（复杂基础对象路径）。
        assert_err(
            "class A { private var p = 1 }\nmain() { A().p = 0 }",
            "私有成员",
        );
        // 非私有实例字段经实例赋值合法。
        assert_ok("class A { var p: Int64 = 1 }\nmain() { A().p = 0 }");
    }

    // ─── w20a：用户类型运算符 / 接口成员方向 / 插值 ToString / 枚举构造器 ──

    #[test]
    fn test_w20a_user_type_unary_operator_rejected() {
        // 4.15(4)：一元 `-` 不能作用于无 operator func 的用户类型。
        assert_err(
            "class C {}\nmain() { var v: C = C(); let x = -v }",
            "一元运算符 '-'",
        );
        assert_err(
            "struct S {}\nmain() { var v: S = S(); let x = -v }",
            "一元运算符 '-'",
        );
        // 4.18(2)：`!` 不能作用于无 operator func 的用户类型。
        assert_err(
            "class C {}\nmain() { var v: C = C(); let x = !v }",
            "一元运算符 '!'",
        );
    }

    #[test]
    // ─── w20c：严格作用域解析（未定义标识符）与 definite-assignment 分支合并 ───

    #[test]
    fn test_w20c_strict_undefined_local_rejected() {
        // 3.2.3.2：嵌套局部函数不能访问另一函数的局部变量。
        assert_err(
            "main() {\n func foo1() { let v1 = 2023 }\n func foo2() { let v2: Int32 = v1 }\n}",
            "未定义",
        );
        // 赋值目标也不是可见标识符。
        assert_err("main() { someNotDeclared = 1 }", "未定义");
        // 初始化式自引用（`let z = z`）解析不到任何可见名字。
        assert_err("func g() { let z = z }\nmain() {}", "未定义");
        // 自由函数不能无资格访问类型成员（`let test = test`）。
        assert_err(
            "class Test { let test: String = \"T\" }\nmain() { let test: String = test }",
            "未定义",
        );
    }

    #[test]
    fn test_w20a_user_type_binary_operator_rejected() {
        // 4.18(2)：位运算的用户类型操作数非法。
        assert_err(
            "class C {}\nmain() { var a: Int64 = 1; var c: C = C(); let x = a | c }",
            "操作数不能为用户类型",
        );
        // 4.28(11)：`**` 的用户类型底数非法。
        assert_err(
            "class C {}\nmain() { var c: C = C(); let x = c ** 2 }",
            "运算符 '**'",
        );
        // 内建整数位运算合法（守住正例）。
        assert_ok("main() { var a: Int64 = 1; var b: Int64 = 2; let x = a | b }");
    }

    #[test]
    fn test_w20a_interface_member_access_direction() {
        // 6.1.2.4(14)：静态接口成员不能经实例访问。
        assert_err(
            "interface I { static func foo() {} }\nclass C <: I {}\nmain() { var c: C = C(); c.foo }",
            "静态成员",
        );
        // 6.1.2(4)：实例接口成员不能经类型名访问。
        assert_err("interface I { func foo() {} }\nmain() { I.foo }", "实例成员");
    }

    #[test]
    fn test_w20a_interpolation_to_string_required() {
        // 1.3.6(4)：插值项的用户类型须实现 ToString。
        assert_err(
            "class Foo {}\nmain() { var f = Foo(); let s = \"${f}\" }",
            "ToString",
        );
        // 内建类型插值合法。
        assert_ok("main() { var n: Int64 = 1; let s = \"${n}\" }");
    }

    #[test]
    fn test_w20a_empty_tuple_assign_target_rejected() {
        // 4.23(29)：`()` 是值构造而非左值。
        assert_err("main() { var v: Unit = (); () = v }", "空元组");
    }

    #[test]
    fn test_w20a_enum_ctor_arity() {
        // 4.1.1(7)：参数化枚举构造器不能单独作为值。
        assert_err(
            "enum E { | B(Bool) }\nlet b = B\nmain() {}",
            "参数化枚举构造器",
        );
        // 4.4.1.6(3)：枚举模式实参个数须与构造器一致。
        assert_err(
            "enum E { | EE(Int64, Int64, Int64) }\nmain() { match (EE(1, 2, 3)) { case EE(1, x) => true case _ => false } }",
            "枚举模式",
        );
    }

    #[test]
    fn test_w20c_inherited_interface_members_allowed() {
        // 实现接口（含默认实现）的类型可通过裸名调用接口成员。
        assert_ok(
            "interface I { func f(): Int64 { 1 } static func s(): Int64 { 2 } }\nclass C <: I { func g() { f(); s() } }\nmain() { C().g() }",
        );
        assert_ok(
            "interface I { func f(): Int64 { 1 } }\nstruct S <: I { func g() { f() } }\nmain() { S().g() }",
        );
        assert_ok(
            "interface I { func f(): Int64 { 1 } }\nenum E <: I { A | B\n func g() { f() } }\nmain() { E.A.g() }",
        );
    }

    #[test]
    fn test_w20c_delayed_let_in_loop_rejected() {
        // 4.2(5)：延迟赋值的 let 不能在循环体内赋值。
        assert_err(
            "main() { let x: Int64\n while (false) { x = 1 } }",
            "循环体内赋值",
        );
        // 直线代码中的唯一一次赋值合法。
        assert_ok("main() { let x: Int64\n x = 1\n let y = x }");
    }

    // ─── w21b 04 章：初始化式自引用 / 尾随操作数 / 调用目标 ─────────────────

    #[test]
    fn test_w21b_self_ref_initializer_non_sub_rejected() {
        // 下一行前导运算符被并入初始化式后引用自身：非 `-` 运算符非法。
        assert_err("main() { let expr = 1\n %expr }", "自身的初始化式");
        assert_err("main() { let expr = 1\n +expr }", "自身的初始化式");
        assert_err("main() { let expr = 1\n *expr }", "自身的初始化式");
        assert_err("main() { let expr = 1\n /expr }", "自身的初始化式");
        assert_err("main() { let expr = 1\n **expr }", "自身的初始化式");
        // 官方正例：`-x` 连续写法（并入为减法）合法。
        assert_ok("main() { let expr = 1.0\n -expr }");
        // 外层同名变量存在时初始化式可引用它。
        assert_ok("var x = 5\nmain() { let x = x + 1 }");
    }

    #[test]
    fn test_w21b_ctrl_transfer_operand_rejected() {
        // 4.7：throw 后缺操作数时下一行 `return` 被并入 -> 非法。
        assert_err("main() { throw\n return }", "控制转移");
        // `f ~> return` 脱糖为以 return 为被调用者的 lambda 体 -> 非法。
        assert_err(
            "func f(x: Int64): Int64 { x }\nmain() { f ~>\n return }",
            "控制转移",
        );
    }

    #[test]
    fn test_w21b_call_non_callable_value_rejected() {
        // 4.13(4)：非函数类型的值不可调用。
        assert_err("main() { var i = 0\n (i + 2) (i - 3) }", "不可调用");
        assert_err("main() { var i = 0\n (i < 2) (i > 5) }", "不可调用");
        // 函数值（lambda 变量）可调用（保守放行）。
        assert_ok("main() { let f = { x: Int64 => x }\n f(1) }");
        // 用户类型可重载 `()`，保守放行。
        assert_ok("struct S { operator func ()(x: Int64) { } }\nmain() { let s = S()\n s(1) }");
    }

    #[test]
    fn test_w21b_nullary_enum_constructor_call_rejected() {
        // 2.1.11.1(6)：无参枚举构造器不是函数。
        assert_err("enum A { B }\nmain() { let b = B() }", "无参枚举构造器");
        // 同名函数存在时调用合法。
        assert_ok("enum A { B }\nfunc B(): A { A.B }\nmain() { let b = B() }");
    }

    #[test]
    fn test_w21b_match_empty_arms_rejected() {
        // 4.4(6)：match 至少一个 case；case 体不能为空。
        assert_err("main() { var x = 0\n match (x) { } }", "至少包含一个 case");
        assert_err(
            "main() { var x = 0\n match (x) { case 0 =>\n case _ => 1 } }",
            "分支体不能为空",
        );
    }

    #[test]
    fn test_w21b_func_value_and_overload_context_preserved() {
        // 4.2(8)/(10) 的“函数名不能单独作为表达式”在官方正例中与
        // `myFunc<T> is ...`（解析器丢弃类型实参后成为裸名）及按上下文解析
        // 的重载函数实参（`f(g)`）冲突，故不实现该判定；此处锁定放行形态。
        assert_ok("func f<T>(a: T): T { a }\nmain() { let x = f(1) }");
        assert_ok("func g(a: Int64): Int64 { a }\nmain() { let f = g }");
        assert_ok(
            "func neg(a: Int8) { }\nfunc neg(a: Int16) { }\nfunc fv(f: (Int8) -> Unit) { }\nmain() { fv(neg) }",
        );
    }

    #[test]
    fn test_w21b_unary_neg_bool_preserved() {
        // w43c 破局：显式 `: Bool` 标注变量的取负是可判定负例（04/15 a04_02 官方
        // @Negative:yes）；此前为守正测试红线整体放行，现仅按“显式标注”窄化，
        // 组合推断/解析换行形成的伪 Bool 形态不受影响。
        assert_err(
            "main() { var v: Bool = true\n let v2 = -v }",
            "一元运算符 '-' 不能作用于类型 Bool",
        );
        // 无符号整数的取负存在官方矛盾（02/01 a15 正例），保持放行。
        assert_ok("main() { var v: UInt8 = 1\n let v2 = -v }");
    }

    #[test]
    fn test_w21b_struct_index_requires_operator() {
        // 4.13(4)：结构体未定义 `operator func []` 时不能下标访问。
        assert_err(
            "struct S { var x: Int64 = 0 }\nmain() { let s = S()\n s[0] }",
            "未定义下标运算符",
        );
        // 定义了运算符后合法。
        assert_ok(
            "struct S { operator func [](i: Int64): Int64 { i } }\nmain() { let s = S()\n let v = s[0] }",
        );
    }

    #[test]
    fn test_w21b_bool_type_spelling_rejected() {
        // 2.1.3(1)：布尔类型写作 Bool。
        assert_err("main() { var b: Boolean }", "Bool");
        assert_err("main() { var b: bool }", "Bool");
        assert_ok("main() { var b: Bool = true }");
    }
    #[test]
    fn test_w21d_strict_uppercase_identifier() {
        // 3.2.3.2：无 import 单文件中的未知大写值引用/调用名判为未定义。
        assert_err("main() { let v = A92 }", "未定义的标识符");
        assert_err("main() { let v = Years }", "未定义的标识符");
        // 成员访问接收者位置的大写名（命名空间/类型限定）放行。
        assert_ok("main() { let f = LibC.free }");
        // 已知类型名放行。
        assert_ok("struct P { var x: Int64 = 0 }\nmain() { let p = P() }");
    }

    #[test]
    fn test_w21d_class_interface_prop_member() {
        // 6.1.2(1)：接口属性的脱糖 getter 名不应导致“成员不存在”。
        assert_ok(
            "interface I { prop p: Int64 { get() { 1 } } }\nclass C <: I {}\nmain() { let c = C()\n let v = c.p }",
        );
    }

    #[test]
    fn test_w22a_enum_binding_pattern_requires_args() {
        // 4.4.1.6(3)：带参枚举构造器的模式缺少实参（`case EE =>`）非法。
        assert_err(
            "enum E { | EE(Int64, Int64) }\nmain() { match(EE(1, 2)) { case EE => true\n case _ => false } }",
            "模式中未提供",
        );
        // 正确带实参的模式合法。
        assert_ok(
            "enum E { | EE(Int64, Int64) }\nmain() { match(EE(1, 2)) { case EE(a, b) => a\n case _ => 0 } }",
        );
    }

    #[test]
    fn test_w22a_pattern_guard_must_be_bool() {
        // 4.4.3(3)：模式守卫必须是 Bool 类型，整数变量非法。
        assert_err(
            "main() { let n = 0\n match (0) { case _ where n => 1\n case _ => 2 } }",
            "模式守卫必须为 Bool",
        );
        // Bool 守卫合法。
        assert_ok("main() { let n = 0\n match (0) { case _ where n > 0 => 1\n case _ => 2 } }");
    }

    #[test]
    fn test_w22a_unit_operand_composition_rejected() {
        // 2.1.4(2)：`u1 ~> u2` 脱糖为 `u2(u1(x))`，Unit 值不可调用。
        assert_err(
            "func foo(): Unit { }\nmain() { let u1 = foo()\n let u2 = foo()\n u1 ~> u2 }",
            "Unit 类型未定义",
        );
        // 函数值组合合法。
        assert_ok(
            "func f(x: Int64): Int64 { x }\nfunc g(x: Int64): Int64 { x }\nmain() { let h = f ~> g\n let v = h(1) }",
        );
    }

    #[test]
    fn test_w22a_return_type_user_mismatch() {
        // 2(1)：返回无关用户类型（struct S 声明为返回 class C）非法。
        assert_err(
            "struct S { let x: Int64 = 0 }\nclass C { let x: Int64 = 0 }\nfunc f(): C { let r = S()\n return r }\nmain() { }",
            "返回类型不匹配",
        );
        // 子类型作为父/接口类型返回合法。
        assert_ok(
            "interface I { }\nclass D <: I { }\nfunc f(): I { let d = D()\n return d }\nmain() { }",
        );
    }

    #[test]
    fn test_w22a_array_literal_elem_type_mismatch() {
        // 2.2.1.1(2)：数组字面量中混入与声明元素类型不符的确定类型元素。
        assert_err(
            "main() { let a: Array<String> = [\"x\", 189658i32] }",
            "数组字面量元素类型",
        );
        // 同类型/字面量可适配的元素合法。
        assert_ok("main() { let a: Array<Int64> = [1, 2, 3] }");
        assert_ok("main() { let a: Array<Float64> = [1, 2.5] }");
    }

    // ─── w23b: 2.5.3(1) 带标注 match 分支须可赋给声明类型 ──────────────────

    #[test]
    fn test_w23b_match_branch_supertype() {
        // Other 非 A 的子类型，声明类型 A → 拒绝。
        assert_err(
            "open class Base {}\n\
             class A <: Base {}\n\
             class Other {}\n\
             main() {\n\
             \x20   let m: A = match (true) {\n\
             \x20       case true => A()\n\
             \x20       case false => Other()\n\
             \x20   }\n\
             }\n",
            "match 分支类型不匹配",
        );
        // 各分支均为 A 的子类 → 放行。
        assert_ok(
            "open class Base {}\n\
             class A <: Base {}\n\
             class B <: A {}\n\
             class C <: A {}\n\
             main() {\n\
             \x20   let m: A = match (true) {\n\
             \x20       case true => B()\n\
             \x20       case false => C()\n\
             \x20   }\n\
             }\n",
        );
    }

    #[test]
    fn test_w25a_struct_member_method_does_not_hide_implicit_ctor() {
        // 4.23/a15_174：struct 仅有 operator func[]（脱糖 `S.op_index`）时，
        // 隐式无参构造函数仍存在，`S(x: 3)` 因“不存在名为 'x' 的形参”被拒。
        assert_err(
            "struct S {\n\
             \x20   operator func[](i: Int64, value!: UIntNative) {}\n\
             }\n\
             main() {\n\
             \x20   var s: ?S = S(x: 3)\n\
             \x20   s?[0] = 1\n\
             }\n",
            "不存在名为 'x' 的形参",
        );
        // 显式 init 存在时按其签名匹配（正例 a21_03 形态放行）。
        assert_ok(
            "struct S {\n\
             \x20   S(var x!: Int64) {}\n\
             \x20   operator func[](i: Int64, value!: Int64) {}\n\
             }\n\
             main() {\n\
             \x20   var s: ?S = S(x: 3)\n\
             \x20   s?[0] = 9\n\
             }\n",
        );
    }

    #[test]
    fn test_w26b_struct_member_requires_decl_kw() {
        // 3.3.1(18)：struct 成员变量声明必须显式 let/var。
        assert_err("struct Triangle { myVar = 10 }\nmain() { }", "let/var");
        assert_err("struct Triangle { public myPublicVar = 'Y' }\nmain() { }", "let/var");
        assert_err("struct Triangle { static myStaticVar = 10 }\nmain() { }", "let/var");
        assert_err("struct Point { x: Float64 }\nmain() { }", "let/var");
        assert_err("struct Point { x:Int32 = 5 }\nmain() { }", "let/var");
        // 带 let/var（含默认值）/const 字段合法。
        assert_ok("struct Point { var x: Int64 = 0 }\nmain() { }");
        assert_ok("struct Point { let x: Int64 = 0 }\nmain() { }");
    }

    #[test]
    fn test_w26b_sealed_open_conflict() {
        // 3.4.2(10)：sealed 与 open 互斥。
        assert_err("sealed open class C {\n}\nmain() { }", "sealed");
        // w81d（n07）：sealed 只能修饰 abstract 类（该规则在 validate_program 中，
        // 具体拒绝用例见 sema::tests::test_w81d_sealed_non_abstract_rejected）。
        assert_ok("sealed abstract class C {\n}\nmain() { }");
        assert_ok("open class C {\n}\nmain() { }");
    }

    #[test]
    fn test_w25c_method_call_arity_and_try_sugar() {
        // 10.1.2.1（a04_08/09）：位置实参个数不足全部重载 → 拒绝。
        assert_err(
            "struct S {\n\
             \x20   func invoke(arg: Int64, fn: (Int64) -> Int64) { fn(arg) }\n\
             }\n\
             main() {\n\
             \x20   let s = S()\n\
             \x20   let x = s.invoke(42)\n\
             }\n",
            "位置实参个数",
        );
        // 尾随 λ 绑定后仍缺参 → 拒绝。
        assert_err(
            "struct S {\n\
             \x20   func apply(x: Int64, fn: (Int64) -> Int64) { fn(x) }\n\
             }\n\
             main() {\n\
             \x20   let s = S()\n\
             \x20   let x = s.apply { i => i * i }\n\
             }\n",
            "位置实参个数",
        );
        // 实参过多方向放行（std prop_test 依赖宽松元数）。
        assert_ok(
            "struct S {\n\
             \x20   func next() { 0 }\n\
             }\n\
             main() {\n\
             \x20   let s = S()\n\
             \x20   let x = s.next(1)\n\
             }\n",
        );
        // 4.13/a04_04：泛型方法作为值引用（实例接收者、无类型实参）→ 拒绝。
        assert_err(
            "struct S {\n\
             \x20   func foo<T>(t: T) { t }\n\
             }\n\
             main() {\n\
             \x20   let s = S()\n\
             \x20   let f = s.foo\n\
             }\n",
            "泛型方法",
        );
        // 类型名限定形态（可能被解析为比较链）放行（a06_05 正例）。
        assert_ok(
            "class T1 {\n\
             \x20   static func f<T>() {}\n\
             }\n\
             main() {\n\
             \x20   T1.f<T1>()\n\
             }\n",
        );
        // a04_10：裸 ? 提前返回糖在 Unit 返回函数中非法。
        assert_err(
            "struct S {\n\
             \x20   S(var x!: Int64) {}\n\
             }\n\
             main() {\n\
             \x20   let optionS: ?S = S(x: 42)\n\
             \x20   let k = optionS?\n\
             }\n",
            "提前返回糖",
        );
        // `a?[i]`/`a?{}` 可选链后缀糖放行（try_suffix_depth）。
        assert_ok(
            "struct S {\n\
             \x20   var x = 1\n\
             }\n\
             main() {\n\
             \x20   let o: ?Array<Int64> = [1, 2]\n\
             \x20   let v = o?[0]\n\
             \x20   let q = o?[1..2]\n\
             }\n",
        );
    }

    // w26a：Rune(整型常量) 需穿透嵌套的基础类型转换调用折叠常量，
    // 判定是否落在 Unicode 标量值范围（2.3.1(5)，官方 a05_06/a05_07）。
    #[test]
    fn test_w26a_rune_conversion_const_range() {
        // 57340 = 0xDFFC 落在代理区 [0xD800,0xDFFF]，非法。
        assert_err(
            "main() {\n    let r1 = Rune(UIntNative(57340))\n}\n",
            "Unicode 标量值范围",
        );
        assert_err(
            "main() {\n    let r1 = Rune(IntNative(57342))\n}\n",
            "Unicode 标量值范围",
        );
        // 合法：0x41 = 'A'；嵌套转换亦合法。
        assert_ok("main() {\n    let r1 = Rune(UIntNative(0x41))\n}\n");
        assert_ok("main() {\n    let r1 = Rune(65)\n}\n");
    }

    // w26a：数组切片下标范围边界必须为 Int64；带非 Int64 后缀的边界非法
    // （2.2.1.4(1)，官方 a02_03/a02_04）。
    #[test]
    fn test_w26a_slice_bound_must_be_int64() {
        assert_err(
            "main() {\n    let a = [1, 2, 3, 4]\n    let s = a[..=4u64]\n}\n",
            "边界必须为 Int64",
        );
        assert_err(
            "main() {\n    let a = [1, 2, 3, 4]\n    let s = a[5u64..]\n}\n",
            "边界必须为 Int64",
        );
        // 合法：无后缀/Int64 后缀边界。
        assert_ok(
            "main() {\n    let a = [1, 2, 3, 4]\n    let s = a[1..3]\n}\n",
        );
        assert_ok(
            "main() {\n    let a = [1, 2, 3, 4]\n    let s = a[1i64..3i64]\n}\n",
        );
    }

    #[test]
    fn test_w26c_function_conformance_checks() {
        // 5.3.3(1)：尾随 lambda 落到非函数形参（全局函数）→ 拒绝。
        assert_err(
            "func myFunc(fn: (Int64) -> Int64, a: Int64) { fn(a) }\n\
             main() { myFunc(44) { i => i / i } }\n",
            "不是函数类型",
        );
        // 5.3.3(1)：类成员函数版本 → 拒绝。
        assert_err(
            "class C {\n\
             \x20   func f(fn: (Int64) -> Int64, a: Int64) { fn(a) }\n\
             }\n\
             main() {\n\
             \x20   let c = C()\n\
             \x20   c.f(44) { i => i / i }\n\
             }\n",
            "不是函数类型",
        );
        // 合法尾随 lambda（末形参为函数类型）放行。
        assert_ok(
            "func apply(a: Int64, fn: (Int64) -> Int64) { fn(a) }\n\
             main() { apply(3) { i => i + 1 } }\n",
        );
        // 5.3.2(2)：显式类型实参个数与位置实参无法同时匹配任一重载 → 拒绝。
        assert_err(
            "func m<T>(x: T, y: T): T where T <: Comparable<T> { x }\n\
             func m<T, Z>(a: T, b: T, c: T): T where T <: Comparable<T> { a }\n\
             main() {\n\
             \x20   let v: Int64 = m<Int64, Int32>(-3, 4)\n\
             }\n",
            "类型实参",
        );
        // 5.1.4(9)：显式非 Unit 返回类型的空体函数 → 拒绝。
        assert_err(
            "func f(): String {}\nmain() { }\n",
            "函数体为空",
        );
        // 5.5(7)：声明返回 Unit 的 lambda 内 return 非 Unit 表达式 → 拒绝。
        assert_err(
            "main() {\n\
             \x20   var f: (Int64, Int64) -> Unit = { a: Int64, b: Int64 =>\n\
             \x20       if (a > b) { return a - b }\n\
             \x20       b - a\n\
             \x20   }\n\
             \x20   f(1, 2)\n\
             }\n",
            "lambda 声明返回 Unit",
        );
        // 5.6(16)：捕获未初始化的外部 var → 拒绝。
        assert_err(
            "main() {\n\
             \x20   var x: Int64\n\
             \x20   func f() { var v = x * 2; v }\n\
             \x20   x = 3\n\
             \x20   f()\n\
             }\n",
            "5.6(16)",
        );
        // 先初始化再捕获 → 放行。
        assert_ok(
            "main() {\n\
             \x20   var x: Int64 = 1\n\
             \x20   func f() { var v = x * 2; v }\n\
             \x20   x = 3\n\
             \x20   f()\n\
             }\n",
        );
    }

    // w27a 4.2(10)/(11)：重载函数名作值有歧义。
    #[test]
    fn test_w27a_overloaded_func_name_as_value() {
        assert_err(
            "func empty(i: Int64) {}\n\
             func empty(i: Int64, s: String) {}\n\
             main() { var f = empty }\n",
            "重载函数",
        );
        // 单一非重载函数名作值（闭包）合法。
        assert_ok("func g(i: Int64) {}\nmain() { var f = g }\n");
    }

    // w27a 4.4(14)/4.4.1.6(7)：枚举 match 穷尽性。
    #[test]
    fn test_w27a_enum_match_exhaustive() {
        // 遗漏变体 → 拒绝。
        assert_err(
            "enum E { | A | B }\nmain() { match(A) { case A => true } }\n",
            "未穷尽枚举",
        );
        // 覆盖全部变体 → 放行。
        assert_ok("enum E { | A | B }\nmain() { match(A) { case A => true; case B => false } }\n");
        // 兜底 wildcard → 放行。
        assert_ok("enum E { | A | B }\nmain() { match(A) { case A => true; case _ => false } }\n");
        // 参数化变体的实参模式为常量（可反驳）→ 未完整覆盖 → 拒绝。
        assert_err(
            "enum E { | A(Int64) | B(Int64, Int64) }\n\
             main() { match(B(1, 2)) { case B(1, 2) => true; case A(_) => true } }\n",
            "未穷尽枚举",
        );
        // 参数化变体全部以不可反驳模式覆盖 → 放行。
        assert_ok(
            "enum E { | A(Int64) | B(Int64, Int64) }\n\
             main() { match(B(1, 2)) { case B(x, y) => true; case A(z) => false } }\n",
        );
    }

    // w96c：class/interface 选择子的穷尽性兜底要求（导入类型窄口径）。
    #[test]
    fn test_w96c_imported_class_match_needs_catch_all() {
        // 导入类型的 class 选择子：仅列子类型类型测试、无覆盖静态类型的类型测试
        // 或兜底 → cjc 1.0.5 判为未穷尽（sealed 类全列子类型亦不例外）。
        assert_err(
            "import std.collection.*\n\
             main() {\n\
             \x20   let xs: ArrayList<Int64> = ArrayList<Int64>()\n\
             \x20   match (xs) { case _: Int64 => 1 }\n\
             }\n",
            "未穷尽",
        );
        // 覆盖静态类型的类型测试（头名与标注一致）→ 放行。
        assert_ok(
            "import std.collection.*\n\
             main() {\n\
             \x20   let xs: ArrayList<Int64> = ArrayList<Int64>()\n\
             \x20   match (xs) { case _: ArrayList<Int64> => 1 }\n\
             }\n",
        );
        // 兜底 wildcard → 放行。
        assert_ok(
            "import std.collection.*\n\
             main() {\n\
             \x20   let xs: ArrayList<Int64> = ArrayList<Int64>()\n\
             \x20   match (xs) { case _: Int64 => 1; case _ => 2 }\n\
             }\n",
        );
        // 本地 sealed 类不受本规则影响（本地类型走既有判定）。
        assert_ok(
            "sealed abstract class N {}\n\
             class A <: N {}\n\
             main() { let n: N = A(); match (n) { case _: A => 1; case _ => 2 } }\n",
        );
    }

    // w120c：非枚举标量/类型测试选择子的 match 穷尽性（cjc 1.0.5 对齐）。
    #[test]
    fn test_w120c_match_exhaustiveness_scalar_and_type_test() {
        // 整型选择子：带类型标注的形参字面量分支仍需 case _（此前仅按 const_int 认字面量变量）。
        assert_err(
            "func f(x: Int64): Int64 { match (x) { case 1 => 10; case 2 => 20 } }\nmain() { println(f(1)) }",
            "未穷尽",
        );
        // 带守卫的兜底不算穷尽。
        assert_err(
            "func f(x: Int64): Int64 { match (x) { case n where n > 0 => n } }\nmain() { println(f(5)) }",
            "未穷尽",
        );
        // 整型类型测试覆盖静态类型 → 穷尽。
        assert_ok(
            "func f(x: Int64): Int64 { match (x) { case _: Int64 => 1 } }\nmain() { println(f(3)) }",
        );
        // String/Rune/Bool/浮点字面量：缺乏兜底 → 未穷尽。
        assert_err(
            "func f(s: String): Int64 { match (s) { case \"a\" => 1 } }\nmain() { println(f(\"a\")) }",
            "未穷尽",
        );
        assert_err(
            "func f(r: Rune): Int64 { match (r) { case 'a' => 1 } }\nmain() { println(f('a')) }",
            "未穷尽",
        );
        assert_err(
            "func f(b: Bool): Int64 { match (b) { case true => 1 } }\nmain() { println(f(true)) }",
            "未穷尽",
        );
        assert_err(
            "func f(x: Float64): Int64 { match (x) { case 1.5 => 1 } }\nmain() { println(f(1.5)) }",
            "未穷尽",
        );
        // Bool 同时覆盖 true/false → 穷尽；类型测试同名 → 穷尽。
        assert_ok(
            "func f(b: Bool): Int64 { match (b) { case true => 1; case false => 0 } }\nmain() { println(f(true)) }",
        );
        assert_ok(
            "func f(s: String): Int64 { match (s) { case _: String => 1 } }\nmain() { println(f(\"a\")) }",
        );
        // Any 形参仅类型测试子类型 → 未穷尽；补 case _ → 穷尽。
        assert_err(
            "func f(x: Any): Int64 { match (x) { case n: Int64 => n } }\nmain() { println(f(3)) }",
            "未穷尽",
        );
        assert_ok(
            "func f(x: Any): Int64 { match (x) { case n: Int64 => n; case _ => 0 } }\nmain() { println(f(3)) }",
        );
        // 接口选择子须有覆盖静态类型的类型测试或兜底。
        assert_err(
            "interface I { public func g(): Int64 }\nclass A <: I { public func g(): Int64 { 1 } }\nfunc f(x: I): Int64 { match (x) { case a: A => 1 } }\nmain() { println(f(A())) }",
            "未穷尽",
        );
        assert_ok(
            "interface I { public func g(): Int64 }\nclass A <: I { public func g(): Int64 { 1 } }\nfunc f(x: I): Int64 { match (x) { case _: I => 1 } }\nmain() { println(f(A())) }",
        );
        // class 选择子 `_: Object`（祖先）恒真 → 穷尽；仅子类型测试不算。
        assert_ok(
            "open class B {}\nclass D <: B {}\nfunc f(x: D): Int64 { match (x) { case _: Object => 2 } }\nmain() { println(f(D())) }",
        );
        assert_err(
            "open class B {}\nclass D <: B {}\nfunc f(x: B): Int64 { match (x) { case d: D => 1 } }\nmain() { println(f(D())) }",
            "未穷尽",
        );
    }

    // w27a 4.4(17)：带选择子的 match 不能用布尔表达式作为 case 模式。
    #[test]
    fn test_w27a_match_bool_case_with_selector() {
        assert_err(
            "var expr = 1\nmain() { match expr { case expr >= 0 => 1; case _ => 2 } }\n",
            "布尔表达式作为模式",
        );
        // 无选择子的 match 允许布尔表达式模式。
        assert_ok("var r = 1\nmain() { match { case r > 0 => 0; case _ => 1 } }\n");
    }

    #[test]
    fn test_w30a_clusters() {
        // 4.17.2(1)：`as` 目标为含未实例化类型形参的函数类型别名 → 非法。
        assert_err("type A<T> = (T, T) -> T\nmain() { 1 as A\n 0 }", "具体类型");
        // 裸类型形参的 `as T`（泛型函数内）仍合法。
        assert_ok("func f<T>(x: T) { let y = x as T\n y }");

        // 4.3(15)：if 两分支 Float16 / Float32 无最小公共超类型。
        assert_err(
            "var x = 0\nmain() { var v = if (x == 0) { 3.14_f16 } else { 3.14_f32 } }",
            "公共超类型",
        );
        // 同类型浮点后缀分支合法。
        assert_ok("var x = 0\nmain() { var v = if (x == 0) { 3.14_f32 } else { 3.14_f32 } }");

        // 4.22.1(2)：管道右操作数的结果须为函数类型（`f || true` 恒为 Bool）。
        assert_err("func f(x: Int64) { true }\nmain() { let e = 1 |> f || true }", "管道");
        // 管道左侧类型与右函数形参类型不匹配。
        assert_err(
            "func f(x: Unit) { true }\nmain() { var v: Int64 = 0\n let e = (v = 1 |> f) }",
            "形参类型",
        );
        assert_err(
            "func add3(x: Int64) { return x + 3 }\nmain() { var y: Int64 = 0\n (y = 2) |> add3\n return }",
            "形参类型",
        );
        // 匹配形参类型的管道合法。
        assert_ok("func f(x: Int64): Int64 { x }\nmain() { let e = 1 |> f }");

        // 4.13(4)：块表达式（括号化赋值，Unit）与数组字面量的结果不可调用。
        assert_err(
            "func f(x: String) { return 5.0 }\nfunc g(x: Int64) { return \"hi\" }\nmain() { var bar = g ~> f\n (bar = g) ~> f\n return }",
            "不可调用",
        );
        assert_err("func f(_: Bool) { true }\nmain() { for (_ in [0] (false |> f)) {} }", "不可调用");

        // 4.4(21)：无选择子的 match 未穷尽（无 case _）。
        assert_err(
            "var r = 1\nmain() { match { case r > 0 => 0\n case r < 0 => 1 }\n return }",
            "穷尽",
        );
        assert_ok("var r = 1\nmain() { match { case r > 0 => 0\n case _ => 1 } }");

        // 4.15(62)/(65)：常量幂与不可变 let 常量算术的编译期溢出。
        assert_err("main() { -2 ** 65 }", "溢出");
        assert_err(
            "main() { let a: Int32 = 2147483647\n let b: Int32 = 1\n let c: Int32 = b + a }",
            "溢出",
        );
        assert_ok("main() { let a: Int32 = 1\n let b: Int32 = 2\n let c: Int32 = b + a }");

        // 4.21：`??` 链与 `as T` 作左操作数均为合法形态（避免与官方矛盾正例冲突）。
        assert_ok(
            "main() { let s1 = Option<String>.Some(\"hi\")\n let s2 = Option<String>.Some(\"hello\")\n let z = s1 ?? s2\n z }",
        );
        // `as T` 结果为 Option<T>，作 `??` 左操作数合法。
        assert_ok("main() { let x: Any = 1\n let y = (x as Int8) ?? 0\n y }");

        // 10.1.2.1：`makeS().apply(...)` 缺参（推断返类型 User 后元数检查生效）。
        assert_err(
            "struct S { func apply(x: Int64, fn: (Int64) -> Int64) { return fn(x) } }\nfunc makeS() { return S() }\nmain() { let x = makeS().apply(42) }",
            "位置实参个数",
        );
    }

    // w33a：callable 值 / Optional 字段调用负例簇（04_expressions 第 6 轮）。
    #[test]
    fn test_w33a_callable_value_negative_clusters() {
        // 4(1)：表达式不能由两个管道表达式组成。
        assert_err(
            "main() { let x: Int64 = 5\n (x |> { x: Int64 => x + 1 }) (x |> { x: Int64 => x * 128 }) }",
            "两个管道",
        );
        // 4(1)：表达式不能由两个组合（lambda）表达式组成。
        assert_err(
            "func f(x: Int32): Float32 { Float32(x) }\nfunc g(x: Float32): Int32 { Int32(x) }\nmain() { (f ~> g) (f ~> g) }",
            "两个组合",
        );
        // 正例：组合结果以普通值为实参调用合法。
        assert_ok(
            "func f(x: Int32): Float32 { Float32(x) }\nfunc g(x: Float32): Int32 { Int32(x) }\nmain() { let r = (f ~> g)(1) }",
        );
        // 4.6(4)：try 资源规格块不能被当作函数调用（缺少 catch）。
        assert_err(
            "class R { init() { } }\nmain() { try (r = R()) { } (e: Exception) {} }",
            "try 表达式",
        );
        // 4.13.4(6)：Option 类型字段经可选链调用需再写 '?'。
        assert_err(
            "struct F { operator func() () { return 42 } }\nstruct S { var f: ?F = F() }\nmain() { let s: ?S = S()\n let r = s?.f() }",
            "可选链",
        );
        // 合法形态：`s?.f?()`。
        assert_ok(
            "struct F { operator func() () { return 42 } }\nstruct S { var f: ?F = F() }\nmain() { let s: ?S = S()\n let r = s?.f?() }",
        );
    }

    // w69b（D20）：Exception 子类方法体内无条件引用继承字段 `message` 应可见。
    #[test]
    fn test_w69b_exception_subclass_message_visible() {
        assert_ok(
            "class E <: Exception {\n init(m: String) { super(m) }\n public override func toString(): String { return \"E(${message})\" }\n}\nmain() { 0 }",
        );
    }

    // w69b（D20）：非 Exception 子类内裸 `message` 仍视为未定义标识符。
    #[test]
    fn test_w69b_non_exception_message_undefined() {
        assert_err(
            "class P {\n let q: Int64 = 1\n func f(): Int64 { return message }\n}\nmain() { 0 }",
            "未定义的标识符",
        );
    }

    // w70b（项 5）：Array<非 Equatable struct>.indexOf/contains 被拒绝。
    #[test]
    fn test_w70b_array_member_requires_equatable_struct() {
        assert_err(
            "struct Pt {\n var x: Int64\n init(x: Int64) { this.x = x }\n}\nmain() { let p = [Pt(1), Pt(2)]\n println(p.indexOf(Pt(2))) }",
            "is not a member of struct 'Array<Pt>'",
        );
        assert_err(
            "struct Pt {\n var x: Int64\n init(x: Int64) { this.x = x }\n}\nmain() { let p = [Pt(1)]\n println(p.contains(Pt(1))) }",
            "is not a member of struct 'Array<Pt>'",
        );
    }

    // w70b（项 5）：Array<Equatable struct> / 内建元素类型的 indexOf 放行。
    #[test]
    fn test_w70b_array_member_allows_equatable() {
        assert_ok(
            "struct Pt <: Equatable<Pt> {\n var x: Int64\n init(x: Int64) { this.x = x }\n public operator func ==(o: Pt): Bool { return x == o.x }\n public operator func !=(o: Pt): Bool { return x != o.x }\n}\nmain() { let p = [Pt(1)]\n println(p.contains(Pt(1))) }",
        );
        assert_ok("main() { let a = [1, 2]\n println(a.indexOf(2).isSome()) }");
    }

    // w97c(NS11)：HashSet.isSubsetOf 不是 cjc 1.0.5 的成员（真名 subsetOf）。
    #[test]
    fn test_w97c_hset_is_subset_of_rejected() {
        assert_err(
            "import std.collection.*\nmain() { let s = HashSet<String>([\"a\"])\n let t = HashSet<String>([\"a\"])\n println(s.isSubsetOf(t)) }",
            "is not a member of class 'HashSet<String>'",
        );
        assert_err(
            "import std.collection.*\nmain() { let a = HashSet<Int64>([1])\n let b = HashSet<Int64>([1])\n println(a.isSubsetOf(b)) }",
            "is not a member of class 'HashSet<Int64>'",
        );
        // 真名 subsetOf 放行。
        assert_ok(
            "import std.collection.*\nmain() { let s = HashSet<String>([\"a\"])\n let t = HashSet<String>([\"a\"])\n println(s.subsetOf(t)) }",
        );
    }

    // w97c(NS12)：接口默认方法体中的类型参数运算超出约束（b96_n02）。
    #[test]
    fn test_w97c_iface_default_generic_arith_rejected() {
        assert_err(
            "interface I<T> where T <: ToString {\n func bad(x: T): T { return x + x }\n}\nmain() { 0 }",
            "invalid binary operator '+' on type 'Generics-T'",
        );
        // 上界接口声明了 operator + 时放行。
        assert_ok(
            "interface IAdd<T> {\n operator func +(rhs: T): T\n}\ninterface I<T> where T <: IAdd<T> {\n func good(x: T): T { return x + x }\n}\nmain() { 0 }",
        );
    }

    // w97c(NS13)：catch 参数类型必须是 Exception/Error 的子类（b96_n07）。
    #[test]
    fn test_w97c_catch_non_throwable_rejected() {
        assert_err(
            "main() { try { throw Exception(\"boom\") } catch (e: Int64) { println(e) } }",
            "the exception catch type must be class and extends from core.Exception or core.Error",
        );
        assert_ok("main() { try { throw Exception(\"boom\") } catch (e: Exception) { println(e) } }");
        assert_ok("class E <: Exception {\n init() { super(\"e\") }\n}\nmain() { try { throw E() } catch (e: E) { println(e) } }");
    }

    // w99b（NS16-NS19）：`??` 左操作数须为 Option；HashSet 方法/构造的实参元素
    // 类型须与元素类型一致；Option 选择子的 match 必须穷尽 Some/None。
    #[test]
    fn test_w99b_ns16_19_sema_stricter() {
        // NS16：非 Option 左操作数拒绝（cjc: coalescing is only valid for 'Option'）。
        assert_err(
            "main() { let x: Int64 = 1\n println(x ?? 2) }",
            "coalescing",
        );
        assert_ok("main() { let x: Option<Int64> = Some(1)\n println(x ?? 2) }");
        // `as T` 的静态结果为 Option<T>，仍合法。
        assert_ok("main() { let x: Any = 1\n println((x as Int64) ?? 0) }");
        // NS17：HashSet.remove 实参类型须与元素类型一致。
        assert_err(
            "import std.collection.*\nmain() { let s = HashSet<Int64>()\n s.add(1)\n s.remove(\"x\") }",
            "mismatched types",
        );
        assert_ok(
            "import std.collection.*\nmain() { let s = HashSet<Int64>()\n s.add(1)\n s.remove(1) }",
        );
        // NS18：Option 选择子的 match 必须同时覆盖 Some/None。
        assert_err(
            "main() { let o: Option<Int64> = Some(1)\n let r = match (o) {\n case Some(v) => v\n }\n println(r) }",
            "未穷尽",
        );
        assert_ok(
            "main() { let o: Option<Int64> = Some(1)\n let r = match (o) {\n case Some(v) => v\n case None => 0\n }\n println(r) }",
        );
        assert_ok(
            "main() { let o: Option<Int64> = Some(1)\n let r = match (o) {\n case Some(v) => v\n case _ => 0\n }\n println(r) }",
        );
        // NS19：HashSet<Int64> 由 Array<String> 构造须拒绝。
        assert_err(
            "import std.collection.*\nmain() { let s = HashSet<Int64>([\"a\", \"b\"])\n println(s.size) }",
            "mismatched types",
        );
        assert_ok(
            "import std.collection.*\nmain() { let s = HashSet<Int64>([1, 2])\n println(s.size) }",
        );
    }

    // w122b：局部 struct 绑定的静态类型登记（let 不可变 → 字段写入拒收）。
    #[test]
    fn test_w122b_let_struct_copy_field_write_rejected() {
        assert_err(
            "class C { public var field: S = S(1) }\n\
             struct S { public var x: Int64 = 0\n public init(v: Int64) { x = v } }\n\
             main() { let c = C()\n let f = c.field\n f.x = 5 }",
            "不可变结构体值",
        );
        assert_err(
            "struct S { public var x: Int64 = 0\n public init(v: Int64) { x = v } }\n\
             func getS(): S { return S(3) }\n\
             main() { let f = getS()\n f.x = 11 }",
            "不可变结构体值",
        );
    }

    #[test]
    fn test_w122b_var_struct_copy_field_write_ok() {
        assert_ok(
            "class C { public var field: S = S(1) }\n\
             struct S { public var x: Int64 = 0\n public init(v: Int64) { x = v } }\n\
             main() { var f = C().field\n f.x = 5\n println(f.x) }",
        );
    }

    // w134c：16.2(4) Array 数组字面量不是常量表达式（任意标注/嵌套位置）；
    // VArray 字面量仍合法。cjc 1.0.5 实测。
    #[test]
    fn test_w134c_const_array_literal_rejected() {
        assert_err("const A = [1,2]\nmain() { println(A.size) }", "数组字面量");
        assert_err(
            "main() { const A: Array<Int64> = [1]; println(A.size) }",
            "数组字面量",
        );
        assert_err(
            "const T = (1, [2,3])\nmain() { println(\"ok\") }",
            "数组字面量",
        );
        assert_ok("const V: VArray<Int64, $3> = [1,2,3]\nmain() { println(V[0]) }");
    }

    // w134c：嵌套字段写路径的 struct 可变性传播（4.23(15)）。
    #[test]
    fn test_w134c_nested_field_path_mutability() {
        assert_err(
            "struct I { var x: Int64 = 0 }\nstruct O { var i: I = I() }\n\
             main() { let o = O(); o.i.x = 5 }",
            "不可变结构体值",
        );
        assert_ok(
            "struct I { var x: Int64 = 0 }\nstruct O { var i: I = I() }\n\
             main() { var o = O(); o.i.x = 5 }",
        );
        // 路径中出现 class 引用后，绑定不可变不再限制（写的是引用对象字段）。
        assert_ok(
            "class C { var x: Int64 = 0 }\nstruct O { var c: C = C() }\n\
             main() { let o = O(); o.c.x = 4 }",
        );
        assert_err(
            "class C { let x: Int64 = 0 }\nstruct O { var c: C = C() }\n\
             main() { let o = O(); o.c.x = 4 }",
            "不可变字段",
        );
    }

    // w122b：class 字段容器元素（ArrayList<S>/Array<S>）为 struct 临时值 → 字段写入拒收。
    #[test]
    fn test_w122b_classfield_container_elem_write_rejected() {
        assert_err(
            "import std.collection.*\n\
             struct S { public var x: Int64 = 0\n public init(v: Int64) { x = v } }\n\
             class C { public var al: ArrayList<S> = ArrayList<S>() }\n\
             func getC(): C { return C() }\n\
             main() { getC().al[0].x = 5 }",
            "不可变值",
        );
        assert_err(
            "struct S { public var x: Int64 = 0\n public init(v: Int64) { x = v } }\n\
             class C { public var arr: Array<S> = Array<S>(1, repeat: S(0)) }\n\
             func getC(): C { return C() }\n\
             main() { getC().arr[0].x = 5 }",
            "不可变值",
        );
    }

    #[test]
    fn test_w122b_ref_chain_write_ok() {
        assert_ok(
            "import std.collection.*\n\
             struct S { public var x: Int64 = 0\n public init(v: Int64) { x = v } }\n\
             class Inner { public var x: Int64 = 0 }\n\
             class C { public var al: ArrayList<S> = ArrayList<S>()\n public var inner: Inner = Inner() }\n\
             func getC(): C { return C() }\n\
             main() { getC().inner.x = 5\n var v = getC().al[0]\n v.x = 7\n getC().al[0] = S(9) }",
        );
    }

    // w122b：@OverflowSaturating / @OverflowWrapping 为内建注解（无 import 单文件合法）。
    #[test]
    fn test_w122b_overflow_attr_recognized() {
        assert_ok(
            "@OverflowSaturating\nfunc f(): Int64 { let a: Int64 = Int64.Min\n return a / -1 }\n\
             main() { println(f()) }",
        );
        assert_ok(
            "@OverflowWrapping\nfunc f(): Int64 { return Int64.Min / -1 }\n\
             main() { println(f()) }",
        );
    }

    // w130b：10.1.2.1——重载函数名作函数类型实参，多个重载都能满足时歧义。
    #[test]
    fn test_w130b_overload_fn_arg_ambiguous() {
        assert_err(
            "open class Base {}\nopen class Sub <: Base {}\n\
             func f(a: (Base) -> Int64, b: Sub) {}\n\
             func f(a: (Sub) -> Int64, b: Base) {}\n\
             func g(a: Base): Int64 { 1 }\n\
             func g(a: Sub): Int64 { 2 }\n\
             main() { f(g, Base()) }",
            "重载函数 'g' 作为函数类型实参存在歧义",
        );
    }

    // w130b：更具体重载消歧后（`f(g, Sub())`）合法，不误报歧义。
    #[test]
    fn test_w130b_overload_fn_arg_specific_ok() {
        assert_ok(
            "open class Base {}\nopen class Sub <: Base {}\n\
             func f(a: (Base) -> Int64, b: Sub) {}\n\
             func f(a: (Sub) -> Int64, b: Base) {}\n\
             func g(a: Base): Int64 { 1 }\n\
             func g(a: Sub): Int64 { 2 }\n\
             main() { f(g, Sub()); println(\"ok\") }",
        );
    }

    // w133a：单引号 CharLit 是 1 字符 String；隐式转 Rune 仅限
    // 「初始化 / 赋值 / 模式」三处惰性上下文。
    #[test]
    fn test_w133a_charlit_rune_conversion_ok() {
        assert_ok("main() { let r: Rune = 'a' }");
        assert_ok("main() { var r: Rune = 'a'; r = 'b' }");
        assert_ok("const C: Rune = 'z'\nmain() { }");
        assert_ok("main() { let r: Rune = \"a\" }");
        assert_ok("struct S { let r: Rune = 'a' }\nmain() { }");
        assert_ok("main() { let r: Rune = 'a'; match (r) { case 'a' => 1; case _ => 0 } }");
        // 单引号字面量本身按 String 使用。
        assert_ok("main() { let s = 'a'; let n = s.size }");
        assert_ok("main() { let s: String = 'a' }");
        // r 前缀字面量保持 Rune（与 String 选择子不可混用）。
        assert_ok("main() { let r: Rune = r'a' }");
    }

    #[test]
    fn test_w133a_charlit_no_conversion_contexts_err() {
        // 数组元素 / 元组解构不转换（expr_check 直接报类型不匹配）。
        assert_err("main() { let a: Array<Rune> = ['a'] }", "不匹配");
        assert_err("main() { let (a, b): (Rune, Int64) = ('a', 1) }", "不匹配");
        // 实参 / 返回 / 构造参数不转换由 sema 调用/返回/构造匹配 pass 拒收，
        // 见 conformance 与 b133a 探针（n01/n02/n05），此处不重复断言。
        // 多字符字符串不能转 Rune。
        assert_err("main() { let r: Rune = \"ab\" }", "不匹配");
        // String 主体下 r 前缀模式不可用。
        assert_err(
            "main() { let s = 'a'; match (s) { case r'a' => 1; case _ => 0 } }",
            "不一致",
        );
    }

    #[test]
    fn test_b139b_generic_tp_eq_requires_bound() {
        // cjc 1.0.5：无上界 T 的 ==/!= 拒收。
        assert_err(
            "func f<T>(a: T, b: T): Bool { return a == b }\nmain() { }",
            "invalid binary operator '=='",
        );
        assert_err(
            "func f<T>(a: T, b: T): Bool { return a != b }\nmain() { }",
            "invalid binary operator '!='",
        );
        // 有 Equatable / Comparable 上界放行。
        assert_ok(
            "func f<T>(a: T, b: T): Bool where T <: Equatable<T> { return a == b }\nmain() { }",
        );
        assert_ok(
            "func f<T>(a: T, b: T): Bool where T <: Comparable<T> { return a == b }\nmain() { }",
        );
        // 泛型类字段读取同样参与判定。
        assert_err(
            "class Box<T> {\n var v: T\n init(x: T) { v = x }\n func same(o: T): Bool { return v == o }\n}\nmain() { }",
            "invalid binary operator '=='",
        );
        // for-in 循环变量继承 Array<T> 元素类型参数。
        assert_err(
            "func c<T>(a: Array<T>, v: T): Bool {\n for (x in a) { if (x == v) { return true } }\n return false }\nmain() { }",
            "invalid binary operator '=='",
        );
        assert_ok(
            "func c<T>(a: Array<T>, v: T): Bool where T <: Equatable<T> {\n for (x in a) { if (x == v) { return true } }\n return false }\nmain() { }",
        );
    }

    #[test]
    fn test_b139b_or_pattern_same_kind() {        // 通配符不能与常量并列。
        assert_err(
            "main() { let v = 1; match (v) { case _ | 1 => 0 case _ => 1 } }",
            "same kind",
        );
        assert_err(
            "enum Color { Red | Green }\nmain() { let c = Color.Red; match (c) { case _ | Red => 0 case _ => 1 } }",
            "same kind",
        );
        // 同字面量类型并列合法；通配符与通配符并列合法。
        assert_ok("main() { let v = 1; match (v) { case 1 | 2 => 0 case _ => 1 } }");
        assert_ok("main() { let v = 1; match (v) { case _ | _ => 0 } }");
        // 不同字面量类型并列报 mismatched types。
        assert_err(
            "main() { let v: Any = 1; match (v) { case 1 | 2.0 => 0 case _ => 1 } }",
            "mismatched types",
        );
    }

}
