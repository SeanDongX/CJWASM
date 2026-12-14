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
use crate::ast::{BinOp, Expr, Param, Program, Stmt, Type, UnaryOp};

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

/// w247a：注入式前奏类型的成员信息（统一供成员存在性检查、属性当方法调用
/// 检查与链式接收者类型推断使用）。
///
/// 成员集取「前奏声明本身（program 里的注入类/枚举，封闭）+ 程序对该类型的
/// extend + 官方源码里的扩展声明（超集，见 `official_prelude_members`）+
/// 通用成员 + 编译器派发名」。据此既覆盖官方全部公开成员（避免把合法调用误判
/// 为不存在），又能拒绝 `foo` 这类真正不存在的成员。
struct PreludeInfo {
    /// 已启用检查的前奏类型名。
    types: HashSet<String>,
    /// 类型名 → 允许成员名集合（方法/属性/字段/枚举变体）。
    members: HashMap<String, HashSet<String>>,
    /// 类型名 → 实例属性/字段名 → 声明类型（用于「属性当方法调用」判定）。
    prop_types: HashMap<String, HashMap<String, Type>>,
    /// 类型名 → 实例成员（方法/属性/字段）名 → 返回/字段类型（链式推断）。
    member_types: HashMap<String, HashMap<String, Type>>,
    /// 类型名 → static 成员（方法/字段/枚举变体）名 → 类型（链式推断）。
    static_types: HashMap<String, HashMap<String, Type>>,
    /// 类型名 → 声明的实例方法名集合（区分属性与同名方法，避免误报）。
    methods: HashMap<String, HashSet<String>>,
}

impl PreludeInfo {
    fn empty() -> Self {
        PreludeInfo {
            types: HashSet::new(),
            members: HashMap::new(),
            prop_types: HashMap::new(),
            member_types: HashMap::new(),
            static_types: HashMap::new(),
            methods: HashMap::new(),
        }
    }
    fn is_empty(&self) -> bool {
        self.types.is_empty()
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
    /// w247a：注入式前奏类型的成员信息。
    prelude: PreludeInfo,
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
        prelude: build_prelude_info(program),
    }
}

// ════════════════════════════════════════════════════════════════════════
// w247a：注入式前奏类型的成员信息（成员存在性检查 / 属性当方法调用 / 链式推断）
//
// 设计：成员集 = 前奏声明（program 中注入的类型，封闭）∪ 程序对该类型的
// extend ∪ 官方源码里的扩展/声明成员（超集，`official_prelude_members`）∪
// 通用成员 ∪ 编译器派发名。官方超集保证官方合法成员不会被误判为不存在
// （否则会把「当前能编译、只是运行结果不对」的官方测试变成编译失败）；而
// 前奏/官方都未声明的名字（如 `foo`）会被编译期拒绝。
//
// 仅当对应前奏确实被注入时启用：math 以 attr_meta 的 Decimal/BigInt 类标记
// 判断；time/regex 以注入的 `__W241a` / `__W236a` 助手类为哨兵。用户自行
// 声明同名类型时前奏整体不注入，哨兵缺失 → 不启用（交由既有用户类检查）。
// ════════════════════════════════════════════════════════════════════════

const MATH_PRELUDE_TYPES: &[&str] =
    &["BigInt", "OverflowStrategy", "Decimal", "RoundingMode"];
const TIME_PRELUDE_TYPES: &[&str] = &[
    "DateTime", "TimeZone", "DateTimeFormat", "Duration", "MonoTime", "Month", "DayOfWeek",
    "TimeParseException", "InvalidDataException",
];
const REGEX_PRELUDE_TYPES: &[&str] = &[
    "Regex", "Matcher", "MatchData", "RegexOption", "Position", "RegexException",
];

fn build_prelude_info(program: &Program) -> PreludeInfo {
    let mut info = PreludeInfo::empty();
    // w248a：导入了 std 之外的包（stdx / 用户包）时，这些包的扩展可能给前奏
    // 类型增加成员（实测 `stdx.encoding.json.stream` 为 Decimal/BigInt 增加
    // toJson/fromJson），本地无法建模其成员面。此时整个前奏类型面暂不启用
    // 检查（保守放行），避免把合法成员误判为不存在。
    if program.imports.iter().any(|imp| {
        imp.module_path
            .first()
            .map_or(false, |root| root != "std")
    }) {
        return info;
    }
    let math_on = program
        .attr_meta
        .math_prelude_members
        .iter()
        .any(|(t, m)| m == "__class" && (t == "Decimal" || t == "BigInt"));
    let time_on = program.classes.iter().any(|c| c.name.starts_with("__W241a"));
    let regex_on = program.classes.iter().any(|c| c.name.starts_with("__W236a"));

    for name in PRELUDE_TYPE_NAMES {
        let on = if MATH_PRELUDE_TYPES.contains(name) {
            math_on
        } else if TIME_PRELUDE_TYPES.contains(name) {
            time_on
        } else if REGEX_PRELUDE_TYPES.contains(name) {
            regex_on
        } else {
            false
        };
        if !on {
            continue;
        }
        let present = program.classes.iter().any(|c| &c.name == name)
            || program.structs.iter().any(|s| &s.name == name)
            || program.enums.iter().any(|e| &e.name == name);
        if !present {
            continue;
        }
        let mut members: HashSet<String> = HashSet::new();
        for &n in UNIVERSAL_MEMBERS {
            members.insert(n.to_string());
        }
        for &n in COMPILER_MEMBER_NAMES {
            members.insert(n.to_string());
        }
        let mut prop_types: HashMap<String, Type> = HashMap::new();
        let mut member_types: HashMap<String, Type> = HashMap::new();
        let mut static_types: HashMap<String, Type> = HashMap::new();
        let mut methods: HashSet<String> = HashSet::new();

        if let Some(cls) = program.classes.iter().find(|c| &c.name == name) {
            collect_class_prelude_members(
                cls,
                program,
                &mut members,
                &mut prop_types,
                &mut member_types,
                &mut static_types,
                &mut methods,
            );
        } else if let Some(st) = program.structs.iter().find(|s| &s.name == name) {
            collect_struct_prelude_members(
                st,
                program,
                &mut members,
                &mut prop_types,
                &mut member_types,
                &mut static_types,
                &mut methods,
            );
        } else if let Some(en) = program.enums.iter().find(|e| &e.name == name) {
            collect_enum_prelude_members(
                en,
                program,
                &mut members,
                &mut prop_types,
                &mut member_types,
                &mut static_types,
                &mut methods,
            );
        }

        for e in &program.extends {
            if base_name(&e.target_type) == *name {
                for m in &e.methods {
                    let seg = last_name_segment(&m.name).to_string();
                    members.insert(seg.clone());
                    members.insert(member_base_name(&seg).to_string());
                }
            }
        }
        for m in official_prelude_members(name) {
            members.insert((*m).to_string());
        }

        info.types.insert(name.to_string());
        info.members.insert(name.to_string(), members);
        info.prop_types.insert(name.to_string(), prop_types);
        info.member_types.insert(name.to_string(), member_types);
        info.static_types.insert(name.to_string(), static_types);
        info.methods.insert(name.to_string(), methods);
    }
    info
}

fn concrete_member_type(t: Option<&Type>) -> Option<Type> {
    match t {
        Some(t) if !type_has_type_param(t) => Some(t.clone()),
        _ => None,
    }
}

/// 登记一个方法/访问器成员。`seg` 为成员全名末段（可能带 `__get_`/`__set_`）。
#[allow(clippy::too_many_arguments)]
fn record_prelude_method(
    seg: &str,
    is_static: bool,
    ret: Option<&Type>,
    members: &mut HashSet<String>,
    prop_types: &mut HashMap<String, Type>,
    member_types: &mut HashMap<String, Type>,
    static_types: &mut HashMap<String, Type>,
    methods: &mut HashSet<String>,
) {
    let base = member_base_name(seg).to_string();
    members.insert(seg.to_string());
    members.insert(base.clone());
    let ty = concrete_member_type(ret);
    if seg.starts_with("__get_") {
        if let Some(t) = ty {
            prop_types.entry(base.clone()).or_insert(t.clone());
            member_types.entry(base).or_insert(t);
        }
    } else if seg.starts_with("__set_") {
        // setter 的返回类型为 Unit，属性类型由对应 getter 提供。
    } else {
        if !is_static {
            methods.insert(base.clone());
        }
        if let Some(t) = ty {
            if is_static {
                static_types.entry(base).or_insert(t);
            } else {
                member_types.entry(base).or_insert(t);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_prelude_field(
    name: &str,
    ty: &Type,
    is_static: bool,
    members: &mut HashSet<String>,
    prop_types: &mut HashMap<String, Type>,
    member_types: &mut HashMap<String, Type>,
    static_types: &mut HashMap<String, Type>,
) {
    members.insert(name.to_string());
    let ct = concrete_member_type(Some(ty));
    if is_static {
        if let Some(t) = ct {
            static_types.entry(name.to_string()).or_insert(t);
        }
    } else if let Some(t) = ct {
        prop_types.entry(name.to_string()).or_insert(t.clone());
        member_types.entry(name.to_string()).or_insert(t);
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_class_prelude_members(
    cls: &crate::ast::ClassDef,
    program: &Program,
    members: &mut HashSet<String>,
    prop_types: &mut HashMap<String, Type>,
    member_types: &mut HashMap<String, Type>,
    static_types: &mut HashMap<String, Type>,
    methods: &mut HashSet<String>,
) {
    let mut seen: HashSet<String> = HashSet::new();
    let mut cur: Option<&crate::ast::ClassDef> = Some(cls);
    while let Some(c) = cur {
        if !seen.insert(c.name.clone()) {
            break;
        }
        for f in &c.fields {
            record_prelude_field(
                &f.name, &f.ty, f.is_static, members, prop_types, member_types, static_types,
            );
        }
        for m in &c.methods {
            let seg = last_name_segment(&m.func.name);
            record_prelude_method(
                &seg,
                m.is_static,
                m.func.return_type.as_ref(),
                members,
                prop_types,
                member_types,
                static_types,
                methods,
            );
        }
        for p in &c.primary_ctor_params {
            record_prelude_field(
                &p.name, &p.ty, false, members, prop_types, member_types, static_types,
            );
        }
        for init in &c.inits {
            for (i, p) in init.params.iter().enumerate() {
                if init.member_param_flags.get(i).copied().unwrap_or(false) {
                    record_prelude_field(
                        &p.name, &p.ty, false, members, prop_types, member_types, static_types,
                    );
                }
            }
        }
        cur = match &c.extends {
            Some(parent) => {
                let base = base_name(parent);
                program.classes.iter().find(|x| x.name == base)
            }
            None => None,
        };
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_struct_prelude_members(
    st: &crate::ast::StructDef,
    program: &Program,
    members: &mut HashSet<String>,
    prop_types: &mut HashMap<String, Type>,
    member_types: &mut HashMap<String, Type>,
    static_types: &mut HashMap<String, Type>,
    methods: &mut HashSet<String>,
) {
    for f in &st.fields {
        record_prelude_field(
            &f.name, &f.ty, f.is_static, members, prop_types, member_types, static_types,
        );
    }
    for p in &st.primary_ctor_params {
        record_prelude_field(
            &p.name, &p.ty, false, members, prop_types, member_types, static_types,
        );
    }
    for init in &st.inits {
        for (i, p) in init.params.iter().enumerate() {
            if init.member_param_flags.get(i).copied().unwrap_or(false) {
                record_prelude_field(
                    &p.name, &p.ty, false, members, prop_types, member_types, static_types,
                );
            }
        }
    }
    for f in &program.functions {
        if let Some((owner, _)) = f.name.rsplit_once('.') {
            if owner == st.name {
                let seg = last_name_segment(&f.name);
                record_prelude_method(
                    &seg,
                    false,
                    f.return_type.as_ref(),
                    members,
                    prop_types,
                    member_types,
                    static_types,
                    methods,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_enum_prelude_members(
    en: &crate::ast::EnumDef,
    program: &Program,
    members: &mut HashSet<String>,
    prop_types: &mut HashMap<String, Type>,
    member_types: &mut HashMap<String, Type>,
    static_types: &mut HashMap<String, Type>,
    methods: &mut HashSet<String>,
) {
    for p in &en.props {
        members.insert(p.name.clone());
        let ct = concrete_member_type(Some(&p.ty));
        if let Some(t) = ct {
            prop_types.entry(p.name.clone()).or_insert(t.clone());
            member_types.entry(p.name.clone()).or_insert(t);
        }
    }
    for v in &en.variants {
        members.insert(v.name.clone());
        static_types
            .entry(v.name.clone())
            .or_insert(Type::Struct(en.name.clone(), vec![]));
    }
    for f in &program.functions {
        if let Some((owner, _)) = f.name.rsplit_once('.') {
            if owner == en.name {
                let seg = last_name_segment(&f.name);
                record_prelude_method(
                    &seg,
                    false,
                    f.return_type.as_ref(),
                    members,
                    prop_types,
                    member_types,
                    static_types,
                    methods,
                );
            }
        }
    }
}

/// 链式接收者推断（仅前奏类型）：`DateTime.now()`、`Duration.second`、
/// `Regex("a").matcher("a")` 这类调用/访问链的静态类型。只在前奏类型上回答，
/// 不影响内建类型的既有推断范围，避免扩大误报面。
fn infer_prelude_chain(
    e: &Expr,
    known: &HashMap<String, Type>,
    bound: &HashSet<String>,
    prelude: &PreludeInfo,
) -> Option<Type> {
    use crate::ast::Expr as E;
    let as_prelude_struct = |t: Type| match t {
        Type::Struct(n, a) if prelude.types.contains(&n) => Some(Type::Struct(n, a)),
        _ => None,
    };
    match e {
        E::ConstructorCall { name, type_args, .. } | E::StructInit { name, type_args, .. } => {
            let base = name.split('<').next().unwrap_or(name).trim().to_string();
            if prelude.types.contains(&base) {
                Some(Type::Struct(base, type_args.clone().unwrap_or_default()))
            } else {
                None
            }
        }
        E::VariantConst { enum_name, type_args, .. } => {
            if prelude.types.contains(enum_name.as_str()) {
                Some(Type::Struct(
                    enum_name.clone(),
                    type_args.clone().unwrap_or_default(),
                ))
            } else {
                None
            }
        }
        E::Var(n) => {
            if bound.contains(n) && !known.contains_key(n) {
                return None;
            }
            known.get(n).cloned().and_then(as_prelude_struct)
        }
        E::MethodCall { object, method, .. } => {
            if let E::Var(n) = &**object {
                if prelude.types.contains(n.as_str()) {
                    if let Some(t) = prelude.static_types.get(n).and_then(|m| m.get(method)) {
                        return Some(t.clone());
                    }
                }
            }
            let recv = infer_prelude_chain(object, known, bound, prelude)?;
            if let Type::Struct(cls, _) = recv {
                if let Some(t) = prelude.member_types.get(&cls).and_then(|m| m.get(method)) {
                    return Some(t.clone());
                }
            }
            None
        }
        E::Field { object, field } => {
            if let E::Var(n) = &**object {
                if prelude.types.contains(n.as_str()) {
                    if let Some(t) = prelude.static_types.get(n).and_then(|m| m.get(field)) {
                        return Some(t.clone());
                    }
                }
            }
            let recv = infer_prelude_chain(object, known, bound, prelude)?;
            if let Type::Struct(cls, _) = recv {
                if let Some(t) = prelude.member_types.get(&cls).and_then(|m| m.get(field)) {
                    return Some(t.clone());
                }
            }
            None
        }
        _ => None,
    }
}


/// w248a：把「无类型标注的局部绑定」的初始化式可推断为前奏/枚举类型的情形
/// 记入成员检查的局部类型表。覆盖精度：
///   * 构造调用 / 结构体初始化（`local_var_types_full` 已登记，跳过）；
///   * 注入式前奏类型的静态方法调用（`DateTime.now()`、`Decimal.parse(..)`）；
///   * 注入式前奏类型的静态字段（`Duration.second`）；
///   * 枚举变体（本地枚举的 `E.A`、前奏枚举的 `Month.January`）；
///   * 以上形态继续链式访问（`Regex(..).matcher(..)`、`let b = a;`）。
/// 只登记可归一为 Struct/Option/Result 的链式结果（标量结果交给其它推断），
/// 类型无法确定时保持不登记（保守放行）。
fn augment_chain_binding_vars(
    stmts: &[Stmt],
    vars: &mut HashMap<String, Type>,
    bound: &HashSet<String>,
    program: &Program,
    aliases: &HashMap<String, Type>,
    prelude: &PreludeInfo,
) {
    use crate::ast::{Pattern, Stmt as S};
    // 同名被绑定多次（含模式/for 绑定）时不做本推断：表达式遍历使用函数级
    // 单一类型表，无法区分作用域，登记任意一侧都可能误判（保守放行）。
    fn count_bindings(stmts: &[Stmt], counts: &mut HashMap<String, usize>) {
        for s in stmts {
            match s {
                S::Let { pattern, .. } | S::Var { pattern, .. } => {
                    let mut names = Vec::new();
                    pattern_bound_names(pattern, &mut names);
                    for n in names {
                        *counts.entry(n).or_insert(0) += 1;
                    }
                }
                S::Const { name, .. } => {
                    *counts.entry(name.clone()).or_insert(0) += 1;
                }
                S::For { var, body, .. } => {
                    *counts.entry(var.clone()).or_insert(0) += 1;
                    count_bindings(body, counts);
                }
                S::WhileLet { pattern, body, .. } => {
                    let mut names = Vec::new();
                    pattern_bound_names(pattern, &mut names);
                    for n in names {
                        *counts.entry(n).or_insert(0) += 1;
                    }
                    count_bindings(body, counts);
                }
                S::While { body, .. }
                | S::Loop { body }
                | S::UnsafeBlock { body }
                | S::DoWhile { body, .. } => count_bindings(body, counts),
                S::Expr(Expr::Block(body, _)) => count_bindings(body, counts),
                _ => {}
            }
        }
        // 表达式内的绑定（catch 变量、if-let/match 模式）同样计入：与 let/var
        // 同名时视为多次绑定（如 `var e = ..` 与 `catch (e: T)` 共名），保守放行。
        walk_stmts(stmts, &mut |e| match e {
            Expr::TryBlock {
                catch_var: Some(n), ..
            } => {
                *counts.entry(n.clone()).or_insert(0) += 1;
            }
            Expr::IfLet { pattern, .. } => {
                let mut names = Vec::new();
                pattern_bound_names(pattern, &mut names);
                for n in names {
                    *counts.entry(n).or_insert(0) += 1;
                }
            }
            Expr::Match { arms, .. } => {
                for arm in arms {
                    let mut names = Vec::new();
                    pattern_bound_names(&arm.pattern, &mut names);
                    for n in names {
                        *counts.entry(n).or_insert(0) += 1;
                    }
                }
            }
            _ => {}
        });
    }
    fn walk(
        stmts: &[Stmt],
        vars: &mut HashMap<String, Type>,
        bound: &HashSet<String>,
        program: &Program,
        aliases: &HashMap<String, Type>,
        prelude: &PreludeInfo,
        inserted: &mut HashSet<String>,
        conflicts: &mut HashSet<String>,
        banned: &HashSet<String>,
    ) {
        for s in stmts {
            match s {
                S::Let {
                    pattern: Pattern::Binding(n),
                    ty: None,
                    value,
                    ..
                }
                | S::Var {
                    pattern: Pattern::Binding(n),
                    ty: None,
                    value,
                    ..
                } => {
                    if banned.contains(n) || vars.contains_key(n) || inserted.contains(n) {
                        continue;
                    }
                    let t = match value {
                        // 本地枚举变体 `E.A` 解析为 VariantConst（前奏枚举因解析期
                        // 不可见多为 Field，由 recv_static_type 的链式推断覆盖）。
                        Expr::VariantConst {
                            enum_name,
                            type_args,
                            ..
                        } => Some(Type::Struct(
                            enum_name.clone(),
                            type_args.clone().unwrap_or_default(),
                        )),
                        _ => recv_static_type(value, vars, bound, program, aliases, prelude),
                    };
                    let Some(t) = t else { continue };
                    if !matches!(t, Type::Struct(..) | Type::Option(_) | Type::Result(_, _)) {
                        continue;
                    }
                    if let Some(old) = vars.get(n) {
                        if *old != t {
                            conflicts.insert(n.clone());
                        }
                    } else {
                        vars.insert(n.clone(), t);
                        inserted.insert(n.clone());
                    }
                }
                S::While { body, .. }
                | S::Loop { body }
                | S::UnsafeBlock { body }
                | S::For { body, .. }
                | S::DoWhile { body, .. }
                | S::WhileLet { body, .. } => walk(
                    body, vars, bound, program, aliases, prelude, inserted, conflicts, banned,
                ),
                S::Expr(Expr::Block(body, _)) => walk(
                    body, vars, bound, program, aliases, prelude, inserted, conflicts, banned,
                ),
                _ => {}
            }
        }
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    count_bindings(stmts, &mut counts);
    let banned: HashSet<String> = counts
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(n, _)| n)
        .collect();
    let mut inserted: HashSet<String> = HashSet::new();
    let mut conflicts: HashSet<String> = HashSet::new();
    walk(
        stmts,
        vars,
        bound,
        program,
        aliases,
        prelude,
        &mut inserted,
        &mut conflicts,
        &banned,
    );
    for c in conflicts {
        vars.remove(&c);
    }
}

fn official_prelude_members(name: &str) -> &'static [&'static str] {
    match name {
        "Decimal" => &["add", "checkPrecisionOverFlow", "compare", "compareAbsolute", "compareBySamePrecision", "div", "divAndMod", "divAndRem", "divForRem", "divWithContext", "divWithPrecision", "divideAndRound", "format", "hashCode", "isInteger", "mul", "needIncrement", "neg", "parse", "pow", "powWithPrecision", "precision", "reScale", "removeExtraZero", "removeTrailingZeros", "roundWithPrecision", "saturateI32", "scale", "scaleUnit", "shiftPoint", "sign", "sqrtWithPrecision", "sub", "toBigInt", "toEngString", "toFloat16", "toFloat32", "toFloat64", "toInt16", "toInt32", "toInt64", "toInt8", "toIntNative", "toSciString", "toString", "toUInt16", "toUInt32", "toUInt64", "toUInt8", "toUIntNative", "tryParse", "value"],
        "BigInt" => &["bitLen", "cacultePrefix", "calculateBaseStrSize", "calculateStrArrSize", "checkCertaintyTimes", "clearBit", "compare", "compareDouble", "compareMagnitude", "convertToString", "div", "divAndMod", "fillZeroByPrecision", "flipBit", "format", "hashCode", "intNativeLen", "isOdd", "isPowerOfTwo", "isProbablePrime", "isSigned", "knuthDivAndMod", "lowestOneBit", "modInverse", "modPow", "paddingString", "parse", "privateDivAndMod", "quo", "quoAndRem", "randomProbablePrime", "rem", "setBit", "sign", "testBit", "toBinary", "toBytes", "toDecimal", "toFloat16", "toFloat32", "toFloat64", "toHex", "toInt16", "toInt16Wrapping", "toInt32", "toInt32Wrapping", "toInt64", "toInt64Wrapping", "toInt8", "toInt8Wrapping", "toIntNative", "toNumberString", "toOctal", "toString", "toStringByBits", "toUInt16", "toUInt16Wrapping", "toUInt32", "toUInt32Wrapping", "toUInt64", "toUInt64Wrapping", "toUInt8", "toUInt8Wrapping", "toUIntNative", "tryParse", "uintNativeLen"],
        "RoundingMode" => &["toString"],
        "OverflowStrategy" => &["toString"],
        "DateTime" => &["UnixEpoch", "addDays", "addHours", "addMinutes", "addMonths", "addNanoseconds", "addSeconds", "addWeeks", "addYears", "checkExtraInfo", "compare", "date", "dayOfMonth", "dayOfWeek", "dayOfYear", "format", "fromUnixTimeStamp", "genDateTime", "getDate", "getMonthAndDay", "getOffset", "getYearAndSecond", "hashCode", "hour", "inLocal", "inTimeZone", "inUTC", "isoWeek", "minute", "month", "monthValue", "nanosecond", "now", "nowUTC", "of", "ofEpoch", "ofUTC", "ofUTCUnchecked", "ofUnchecked", "parse", "second", "time", "toDayOfWeekString", "toDayOfYearString", "toEraString", "toGMTOffsetString", "toHourIn12String", "toMonthString", "toOffsetString", "toSecondFractionString", "toString", "toStringEx", "toUTC", "toUnixTimeStamp", "toYearString", "toZoneInfoString", "tryParse", "year", "zone", "zoneId", "zoneOffset"],
        "TimeZone" => &["Local", "UTC", "binarySearch", "id", "inferZoneIndex", "load", "loadFromPaths", "loadFromTZData", "lookup", "lookupName", "toString"],
        "DateTimeFormat" => &["format", "of"],
        "Duration" => &["abs", "bumpAtLeast", "compare", "getDurationByFloat64", "getRealSecond", "getResult", "hashCode", "ns", "of", "sec", "throwIfNegative", "toDays", "toFloat64Nanoseconds", "toHours", "toMicroseconds", "toMilliseconds", "toMinutes", "toNanosecondGranularity", "toNanoseconds", "toSameSign", "toSeconds", "toString", "toStringFormatted", "toUnsignedNum"],
        "MonoTime" => &["compare", "hashCode", "now"],
        "Month" => &["of", "toInteger", "toString", "value"],
        "DayOfWeek" => &["of", "toInteger", "toString", "value"],
        "TimeParseException" => &["getClassName"],
        "InvalidDataException" => &["getClassName"],
        "Regex" => &["allCount", "createInputCString", "createMatchData", "find", "findAll", "getNamedGroups", "lazyFindAll", "matcher", "matches", "nameToIndex", "namedGroups", "replace", "replaceAll", "split", "string", "throwIfMatchError"],
        "Matcher" => &["allCount", "begin", "checkBounds", "end", "find", "findAll", "findFromBegin", "fullMatch", "getString", "input", "iterator", "matchStart", "regex", "region", "replace", "replaceAll", "replaceIteraorOption", "replaceOffsetOption", "replaceRegexOption", "replacedOption", "resetRegion", "resetString", "setRegion", "split"],
        "MatchData" => &["groupCount", "groupNumber", "matchPosition", "matchString"],
        "RegexOption" => &["ignoreCase", "multiLine", "option", "toFlags", "toString"],
        "Position" => &["column", "dump", "empty", "fileID", "getSize", "isEmpty", "line", "toBytes"],
        "RegexException" => &["getClassName"],
        _ => &[],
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
    prelude: &PreludeInfo,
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
        _ => infer_expr(e, known)
            .or_else(|| infer_prelude_chain(e, known, bound, prelude))?,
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
    // w247a：注入式前奏类型（Decimal/DateTime/Regex/…）的成员存在性检查。
    // 成员集已含前奏声明 ∪ 程序 extend ∪ 官方源码扩展（超集），在此之外的
    // 成员方法调用/字段访问拒绝。
    if let Type::Struct(name, _) = ty {
        if let Some(set) = model.prelude.members.get(name) {
            let base_member = member_base_name(member);
            if !set.contains(member) && !set.contains(base_member) {
                let kind = if is_call { "成员函数" } else { "成员" };
                report(format!(
                    "类型 '{}' 不存在{} '{}'（w247a）",
                    name, kind, member
                ));
            }
            return;
        }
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

/// w248a：静态侧接收者判定——裸标识符是注入式前奏类型名（且不是同名的局部
/// 绑定/形参）时返回该类型名。`Decimal.notAStatic` / `DateTime.now()` 等
/// 「类型名.成员」形态据此走静态成员存在性检查。
fn prelude_static_owner(
    object: &Expr,
    vars: &HashMap<String, Type>,
    bound: &HashSet<String>,
    prelude: &PreludeInfo,
) -> Option<String> {
    let Expr::Var(n) = object else { return None };
    if vars.contains_key(n) || bound.contains(n) {
        return None;
    }
    if prelude.types.contains(n.as_str()) {
        Some(n.clone())
    } else {
        None
    }
}

pub(crate) fn check_builtin_member_existence(program: &Program, errors: &mut Vec<SemanticError>) {
    let model = build_model(program);
    if model.allowed.is_empty() && model.enums.is_empty() && model.prelude.is_empty() {
        return;
    }
    let mut reported: HashSet<String> = HashSet::new();
    let mut scan_body = |params: &[crate::ast::Param], body: &[crate::ast::Stmt]| {
        let mut vars = local_var_types_full(params, body);
        augment_literal_binding_vars(body, &mut vars);
        scrub_shadowed_bindings(body, &mut vars);
        let bound = collect_body_bound_names(params, body);
        // w248a：补登记无标注局部绑定经链式推断得到的前奏/枚举类型。
        augment_chain_binding_vars(
            body,
            &mut vars,
            &bound,
            program,
            &model.aliases,
            &model.prelude,
        );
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
                    // w248a：静态侧的未知成员（`Decimal.notAStatic()`）。
                    if let Some(owner) =
                        prelude_static_owner(object, &vars, &bound, &model.prelude)
                    {
                        if let Some(set) = model.prelude.members.get(owner.as_str()) {
                            let base_member = member_base_name(method);
                            if !set.contains(method.as_str()) && !set.contains(base_member) {
                                report(format!(
                                    "类型 '{}' 不存在静态成员函数 '{}'（w248a）",
                                    owner, method
                                ));
                            }
                        }
                        return;
                    }
                    let Some(ty) = recv_static_type(object, &vars, &bound, program, &model.aliases, &model.prelude)
                    else {
                        return;
                    };
                    check_member(&ty, method, &model, true, &mut report);
                }
                Expr::Field { object, field } => {
                    if is_self_like(object) || is_variant_access(object, field, &model) {
                        return;
                    }
                    // w248a：静态侧的未知成员（`Decimal.notAStatic`）。
                    if let Some(owner) =
                        prelude_static_owner(object, &vars, &bound, &model.prelude)
                    {
                        if let Some(set) = model.prelude.members.get(owner.as_str()) {
                            let base_member = member_base_name(field);
                            if !set.contains(field.as_str()) && !set.contains(base_member) {
                                report(format!(
                                    "类型 '{}' 不存在静态成员 '{}'（w248a）",
                                    owner, field
                                ));
                            }
                        }
                        return;
                    }
                    let Some(ty) = recv_static_type(object, &vars, &bound, program, &model.aliases, &model.prelude)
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
            // try/catch 的捕获变量遮蔽同名外层绑定（w248a 收官时发现的误报：
            // var e = BigInt(3) 与 catch (e: ArithmeticException) 共名时，
            // e.message 被按外层 BigInt 类型检查）。
            Expr::TryBlock { catch_var: Some(n), .. } => out.push(n.clone()),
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

// ════════════════════════════════════════════════════════════════════════
// w245a：四类「cjc 拒绝、本编译器接受」写法的编译期检查
//   1. 二元运算符两侧操作数类型与全部重载都不匹配；
//   2. println/print 输出没有实现 ToString 的类型（用户类/元组/Any）；
//   3. 前缀运算符 `~`（仓颉没有按位取反前缀运算符，按位取反用 `!`）；
//   4. 把属性当方法调用（`C().x()` 而 x 是字段/属性）。
// 设计原则同 w243a：只在静态类型明确、且能认定「重载清单封闭」时判定；
// 宁可漏判不可误报。注入式前奏（regex/time/math）自身的函数体不做检查。
// ════════════════════════════════════════════════════════════════════════

/// 按需注入的前奏类型：其方法体不做本批检查（其声明仍计入运算符重载清单）。
const PRELUDE_TYPE_NAMES: &[&str] = &[
    "BigInt", "OverflowStrategy", "Decimal", "RoundingMode",
    "DateTime", "TimeZone", "DateTimeFormat", "Duration",
    "MonoTime", "Month", "DayOfWeek", "TimeParseException", "InvalidDataException", "Regex",
    "Matcher", "MatchData", "RegexOption", "Position", "RegexException",
];

fn is_prelude_type_name(name: &str) -> bool {
    name.starts_with("__W") || PRELUDE_TYPE_NAMES.contains(&name)
}

fn is_prelude_fn_name(program: &Program, name: &str) -> bool {
    name.starts_with("__w2")
        || name.starts_with("__W")
        || crate::pipeline::math_prelude::is_injected_fn(program, name)
}

/// 只遍历「用户代码」的函数体：跳过注入式前奏的函数/类型/扩展。
///
/// 扩展方法体一律跳过：扩展（含注入前奏的数值/时间实现）不是用户程序的一部分，
/// 其运算符形态依赖真实 stdlib 的完整重载集合，本地清单未必封闭；而对扩展体
/// 做检查没有收益。用户自定义扩展里的错误由其它既有检查覆盖。
fn for_each_user_body<'a>(
    program: &'a Program,
    f: &mut dyn FnMut(&'a [Param], &'a [Stmt]),
) {
    for func in &program.functions {
        if is_prelude_fn_name(program, &func.name) {
            continue;
        }
        f(&func.params, &func.body);
    }
    for cls in &program.classes {
        if is_prelude_type_name(&cls.name) {
            continue;
        }
        for m in &cls.methods {
            f(&m.func.params, &m.func.body);
        }
        for init in &cls.inits {
            f(&init.params, &init.body);
        }
    }
    for st in &program.structs {
        if is_prelude_type_name(&st.name) {
            continue;
        }
        for init in &st.inits {
            f(&init.params, &init.body);
        }
    }
}

/// 字面量类别：无后缀整数/浮点字面量可按上下文适配为任意整型/浮点型。
#[derive(Clone, Copy, PartialEq, Eq)]
enum LitKind {
    None,
    Int,
    Float,
}

/// 程序中可判定的类型与声明信息。
struct TypeLookup<'a> {
    classes: HashMap<&'a str, &'a crate::ast::ClassDef>,
    structs: HashMap<&'a str, &'a crate::ast::StructDef>,
    enums: HashSet<&'a str>,
    top_fns: HashSet<&'a str>,
    aliases: HashMap<String, Type>,
}

fn type_has_type_param(t: &Type) -> bool {
    match t {
        Type::TypeParam(_) | Type::This | Type::Qualified(_) => true,
        Type::Array(e) | Type::VArray(e, _) | Type::Slice(e) | Type::Option(e) => {
            type_has_type_param(e)
        }
        Type::Map(k, v) | Type::Result(k, v) => type_has_type_param(k) || type_has_type_param(v),
        Type::Tuple(ts) => ts.iter().any(type_has_type_param),
        Type::Function { params, ret } => {
            params.iter().any(type_has_type_param)
                || ret.as_ref().as_ref().map_or(false, type_has_type_param)
        }
        Type::Struct(_, args) => args.iter().any(type_has_type_param),
        _ => false,
    }
}

impl<'a> TypeLookup<'a> {
    fn new(program: &'a Program) -> Self {
        let mut top_fns: HashSet<&'a str> = HashSet::new();
        for f in &program.functions {
            if let Some((owner, _)) = f.name.rsplit_once('.') {
                if !program.classes.iter().any(|c| c.name == owner)
                    && !program.structs.iter().any(|s| s.name == owner)
                {
                    // 顶层函数（可能大写开头，如 `func Twice(...)`）。
                    top_fns.insert(f.name.as_str());
                }
            } else {
                top_fns.insert(f.name.as_str());
            }
        }
        TypeLookup {
            classes: program.classes.iter().map(|c| (c.name.as_str(), c)).collect(),
            structs: program.structs.iter().map(|s| (s.name.as_str(), s)).collect(),
            enums: program.enums.iter().map(|e| e.name.as_str()).collect(),
            top_fns,
            aliases: program.type_aliases.iter().cloned().collect(),
        }
    }

    /// 名义类型名 → 静态类型（内建类型归一，本地 class/struct/enum → Struct）。
    fn named(&self, name: &str) -> Option<Type> {
        let base = name.split('<').next().unwrap_or(name).trim();
        if let Some(p) = primitive_ty_by_name(base) {
            return Some(p);
        }
        if self.classes.contains_key(base)
            || self.structs.contains_key(base)
            || self.enums.contains(base)
        {
            return Some(Type::Struct(base.to_string(), vec![]));
        }
        None
    }

    fn is_named_type(&self, name: &str) -> bool {
        self.classes.contains_key(name) || self.structs.contains_key(name) || self.enums.contains(name)
    }

    /// 访问 `owner.field` / `owner.__get_field` 得到的静态类型。无法确定 → None。
    fn field_type(&self, owner: &str, field: &str) -> Option<Type> {
        if let Some(cls) = self.classes.get(owner) {
            return self.class_field_type(cls, field, &mut HashSet::new());
        }
        if let Some(st) = self.structs.get(owner) {
            return self.struct_field_type(st, field);
        }
        None
    }

    fn class_field_type(
        &self,
        cls: &'a crate::ast::ClassDef,
        field: &str,
        seen: &mut HashSet<String>,
    ) -> Option<Type> {
        if !seen.insert(cls.name.clone()) {
            return None;
        }
        for f in &cls.fields {
            if f.name == field {
                return Some(f.ty.clone());
            }
        }
        for p in &cls.primary_ctor_params {
            if p.name == field {
                return Some(p.ty.clone());
            }
        }
        for init in &cls.inits {
            for (i, p) in init.params.iter().enumerate() {
                if p.name == field && init.member_param_flags.get(i).copied().unwrap_or(false) {
                    return Some(p.ty.clone());
                }
            }
        }
        // 属性脱糖为 __get_<name> 方法，其返回类型即属性类型。
        for m in &cls.methods {
            let seg = last_name_segment(&m.func.name);
            if seg == format!("__get_{}", field) {
                if let Some(rt) = &m.func.return_type {
                    return Some(rt.clone());
                }
            }
        }
        if let Some(parent) = &cls.extends {
            let base = parent.split('<').next().unwrap_or(parent).trim();
            if let Some(pc) = self.classes.get(base) {
                return self.class_field_type(pc, field, seen);
            }
        }
        None
    }

    fn struct_field_type(
        &self,
        st: &'a crate::ast::StructDef,
        field: &str,
    ) -> Option<Type> {
        for f in &st.fields {
            if f.name == field {
                return Some(f.ty.clone());
            }
        }
        for p in &st.primary_ctor_params {
            if p.name == field {
                return Some(p.ty.clone());
            }
        }
        for init in &st.inits {
            for (i, p) in init.params.iter().enumerate() {
                if p.name == field && init.member_param_flags.get(i).copied().unwrap_or(false) {
                    return Some(p.ty.clone());
                }
            }
        }
        None
    }
}

fn is_int_prim(t: &Type) -> bool {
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
}

fn is_float_prim(t: &Type) -> bool {
    matches!(t, Type::Float16 | Type::Float32 | Type::Float64)
}

/// 表达式（在给定局部类型表下）的静态类型与字面量类别。无法可靠确定 → None。
fn operand_static_type(
    e: &Expr,
    vars: &HashMap<String, Type>,
    bound: &HashSet<String>,
    model: &TypeLookup<'_>,
) -> Option<(Type, LitKind)> {
    match e {
        Expr::Integer(_) | Expr::IntegerOverflow(_, None) => Some((Type::Int64, LitKind::Int)),
        Expr::IntegerSuffixed(_, s) | Expr::IntegerOverflow(_, Some(s)) => {
            Some((s.ty(), LitKind::None))
        }
        Expr::Float(_) => Some((Type::Float64, LitKind::Float)),
        Expr::Float32(_) => Some((Type::Float32, LitKind::None)),
        Expr::FloatSuffixed(_, s) => Some((s.ty(), LitKind::None)),
        Expr::Bool(_) => Some((Type::Bool, LitKind::None)),
        Expr::Rune(_) => Some((Type::Rune, LitKind::None)),
        Expr::String(_) | Expr::Interpolate(_) => Some((Type::String, LitKind::None)),
        // 类型转换表达式的静态类型虽然明确，但 `as`/`T(...)` 与二元运算符的优先级
        // 形态在本编译器中与 cjc 存在差异（如 `x ** y as Rune`），作为操作数时
        // 保守放行，避免把解析差异误判为类型不匹配。
        Expr::Cast { .. } => None,
        Expr::ConstructorCall { name, type_args, .. } | Expr::StructInit { name, type_args, .. } => {
            let base = name.split('<').next().unwrap_or(name).trim();
            let ta = type_args.clone().unwrap_or_default();
            if !ta.is_empty() || model.top_fns.contains(base) {
                return None;
            }
            model.named(base).map(|t| (t, LitKind::None))
        }
        Expr::Var(n) => {
            if bound.contains(n) && !vars.contains_key(n) {
                return None;
            }
            vars.get(n).cloned().map(|t| (t, LitKind::None))
        }
        Expr::Field { object, field } => {
            let Expr::Var(n) = &**object else {
                return None;
            };
            if let Some(t) = vars.get(n) {
                match t {
                    Type::Struct(name, args) if args.is_empty() => {
                        model.field_type(name, field).map(|t| (t, LitKind::None))
                    }
                    _ => None,
                }
            } else if model.is_named_type(n) {
                // 静态访问 `Type.member`（如 Duration.second）。
                model.field_type(n, field).map(|t| (t, LitKind::None))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// 把二元运算符映射到内部重载名（`+` → `op_add`）。
fn binop_overload_name(op: &BinOp) -> Option<&'static str> {
    use crate::ast::BinOp::*;
    Some(match op {
        Add => "op_add",
        Sub => "op_sub",
        Mul => "op_mul",
        Div => "op_div",
        Mod => "op_mod",
        Pow => "op_pow",
        Eq => "op_eq",
        NotEq => "op_ne",
        Lt => "op_lt",
        Gt => "op_gt",
        LtEq => "op_le",
        GtEq => "op_ge",
        BitAnd => "op_bitand",
        BitOr => "op_bitor",
        BitXor => "op_bitxor",
        Shl => "op_shl",
        Shr => "op_shr",
        LogicalAnd => "op_and",
        LogicalOr => "op_or",
        Pipeline | NotIn => return None,
    })
}

fn op_name_from_seg(seg: &str) -> Option<&'static str> {
    const NAMES: &[&str] = &[
        "op_add", "op_sub", "op_mul", "op_div", "op_mod", "op_pow", "op_eq", "op_ne", "op_lt",
        "op_gt", "op_le", "op_ge", "op_bitand", "op_bitor", "op_bitxor", "op_shl", "op_shr",
        "op_and", "op_or",
    ];
    NAMES.iter().copied().find(|n| *n == seg)
}

/// (op 名, this 类型基名) → 各重载的形参类型（不含 this）。
type OverloadMap = HashMap<(&'static str, String), Vec<Vec<Type>>>;

fn overload_owner_key(program: &Program, owner: &str) -> String {
    let t = match primitive_ty_by_name(owner) {
        Some(p) => p,
        None => Type::Struct(owner.to_string(), vec![]),
    };
    let aliases: HashMap<String, Type> = program.type_aliases.iter().cloned().collect();
    let resolved = resolve_alias_type(normalize_type(t), &aliases);
    type_base_key(&resolved)
}

fn type_base_key(t: &Type) -> String {
    match t {
        Type::Struct(n, _) => n.clone(),
        Type::String => "String".to_string(),
        Type::Rune => "Rune".to_string(),
        Type::Bool => "Bool".to_string(),
        other => builtin_base(other).unwrap_or("").to_string(),
    }
}

fn collect_overloads(program: &Program) -> OverloadMap {
    let mut map: OverloadMap = HashMap::new();
    let mut add = |name: &str, params: &[Param]| {
        let seg = last_name_segment(name);
        let Some(op) = op_name_from_seg(&seg) else {
            return;
        };
        let Some((owner, _)) = name.rsplit_once('.') else {
            return; // 无法确定 this 类型（接口默认实现等），保守跳过
        };
        if params.len() < 2 {
            return;
        }
        if params[0].name != "this" && params[0].name != "self" {
            return; // static/无接收者重载
        }
        if type_has_type_param(&params[0].ty) {
            return; // 泛型接收者：无法精确匹配
        }
        let mut ops: Vec<Type> = Vec::new();
        for p in &params[1..] {
            if p.is_named || p.variadic || type_has_type_param(&p.ty) {
                return;
            }
            ops.push(p.ty.clone());
        }
        let key = (op, overload_owner_key(program, owner));
        map.entry(key).or_default().push(ops);
    };
    for f in &program.functions {
        add(&f.name, &f.params);
    }
    for c in &program.classes {
        for m in &c.methods {
            add(&m.func.name, &m.func.params);
        }
    }
    for e in &program.extends {
        for m in &e.methods {
            add(&m.name, &m.params);
        }
    }
    // 官方 std.core 中始终可见、但不在本程序 AST 里的少量内建扩展重载
    // （cjc 无条件接受）：
    //   extend Int64   { operator func -(UInt32): Int64 }
    //   extend UInt64  { *(UInt32), /(UInt32), %(UInt32) }
    //   extend UInt32  { *(UInt64) }
    //   extend Float64 { *(Duration) }（随 std.time 注入的 Duration 类型出现）
    let mut extra = |op: &'static str, this: &str, param: Type| {
        map.entry((op, this.to_string()))
            .or_default()
            .push(vec![param]);
    };
    extra("op_sub", "Int64", Type::UInt32);
    extra("op_mul", "UInt64", Type::UInt32);
    extra("op_div", "UInt64", Type::UInt32);
    extra("op_mod", "UInt64", Type::UInt32);
    extra("op_mul", "UInt32", Type::UInt64);
    if program.classes.iter().any(|c| c.name == "Duration") {
        extra(
            "op_mul",
            "Float64",
            Type::Struct("Duration".to_string(), vec![]),
        );
    }
    map
}

/// 形参与实参在字面量适配与子类型关系下是否兼容。
fn base_name_of(name: &str) -> String {
    name.split('<')
        .next()
        .unwrap_or(name)
        .rsplit('.')
        .next()
        .unwrap_or(name)
        .trim()
        .to_string()
}

fn iface_is_subtype(
    program: &Program,
    name: &str,
    target: &str,
    seen: &mut HashSet<String>,
) -> bool {
    let b = base_name_of(name);
    if b == target {
        return true;
    }
    if !seen.insert(b.clone()) {
        return false;
    }
    match program.interfaces.iter().find(|i| i.name == b) {
        Some(i) => i
            .parents
            .iter()
            .any(|p| iface_is_subtype(program, p, target, seen)),
        None => false,
    }
}

fn class_is_subtype(program: &Program, start: &str, target: &str, depth: u32) -> bool {
    if start == target {
        return true;
    }
    if depth > 32 {
        return false;
    }
    let Some(c) = program.classes.iter().find(|c| c.name == start) else {
        return false;
    };
    if let Some(parent) = &c.extends {
        let pb = base_name_of(parent);
        if pb == target {
            return true;
        }
        if program.interfaces.iter().any(|i| i.name == pb) {
            if iface_is_subtype(program, &pb, target, &mut HashSet::new()) {
                return true;
            }
        } else if class_is_subtype(program, &pb, target, depth + 1) {
            return true;
        }
    }
    for i in &c.implements {
        if iface_is_subtype(program, i, target, &mut HashSet::new()) {
            return true;
        }
    }
    // `extend C <: I {}` 形式的接口实现同样让 C 成为 I 的子类型。
    for e in &program.extends {
        if base_name_of(&e.target_type) == start {
            let mut ifaces: Vec<&String> = Vec::new();
            if let Some(i) = &e.interface {
                ifaces.push(i);
            }
            for i in &e.interfaces {
                ifaces.push(i);
            }
            if ifaces
                .iter()
                .any(|i| iface_is_subtype(program, i, target, &mut HashSet::new()))
            {
                return true;
            }
        }
    }
    false
}

/// 名义类型 `type_name` 是否实现（或就是）接口/父类型 `target`。
fn type_implements(program: &Program, type_name: &str, target: &str) -> bool {
    if program.classes.iter().any(|c| c.name == type_name) {
        return class_is_subtype(program, type_name, target, 0);
    }
    if let Some(st) = program.structs.iter().find(|s| s.name == type_name) {
        // `struct S <: I1 & I2` 的接口记录在 constraints（param = 结构体名）。
        if st.constraints.iter().any(|c| {
            c.param == type_name
                && c.bounds
                    .iter()
                    .any(|b| iface_is_subtype(program, b, target, &mut HashSet::new()))
        }) {
            return true;
        }
        for e in &program.extends {
            if base_name_of(&e.target_type) == type_name {
                let mut ifaces: Vec<&String> = Vec::new();
                if let Some(i) = &e.interface {
                    ifaces.push(i);
                }
                for i in &e.interfaces {
                    ifaces.push(i);
                }
                if ifaces
                    .iter()
                    .any(|i| iface_is_subtype(program, i, target, &mut HashSet::new()))
                {
                    return true;
                }
            }
        }
        return false;
    }
    if let Some(en) = program.enums.iter().find(|e| e.name == type_name) {
        return en.constraints.iter().any(|c| {
            c.param == type_name
                && c.bounds
                    .iter()
                    .any(|b| iface_is_subtype(program, b, target, &mut HashSet::new()))
        });
    }
    false
}

/// 实参类型是否是形参类型的子类型（类继承链 / 本地接口实现链）。
fn is_subtype(program: &Program, arg: &Type, param: &Type) -> bool {
    match (arg, param) {
        (Type::Struct(a, _), Type::Struct(p, _)) => {
            a == p || p == "Any" || p == "Object" || type_implements(program, a, p)
        }
        _ => false,
    }
}

fn arg_matches_param(
    param: &Type,
    arg: &Type,
    lit: LitKind,
    aliases: &HashMap<String, Type>,
    program: &Program,
) -> bool {
    let p = resolve_alias_type(normalize_type(param.clone()), aliases);
    let a = resolve_alias_type(normalize_type(arg.clone()), aliases);
    if p == a {
        return true;
    }
    match lit {
        LitKind::Int => is_int_prim(&p),
        LitKind::Float => is_float_prim(&p),
        LitKind::None => is_subtype(program, &a, &p),
    }
}

/// 内建运算符规则（两侧同型，或无后缀字面量按上下文适配）。
fn builtin_binary_ok(op: &BinOp, lt: &Type, ll: LitKind, rt: &Type, rl: LitKind) -> bool {
    use crate::ast::BinOp::*;
    let num_same = if is_int_prim(lt) && is_int_prim(rt) {
        lt == rt || ll == LitKind::Int || rl == LitKind::Int
    } else if is_float_prim(lt) && is_float_prim(rt) {
        lt == rt || ll == LitKind::Float || rl == LitKind::Float
    } else {
        false
    };
    match op {
        Add => (lt == &Type::String && rt == &Type::String) || num_same,
        Sub | Div => num_same,
        // String * Int64 是官方内建的字符串重复运算（无后缀整数字面量可适配）。
        Mul => {
            num_same
                || (lt == &Type::String && (rt == &Type::Int64 || rl == LitKind::Int))
        }
        // 浮点没有 % 运算。
        Mod => is_int_prim(lt) && is_int_prim(rt) && num_same,
        // 整数幂只有 Int64（右操作数 UInt64 或可适配的整数字面量）；
        // 浮点幂只有 Float64（右操作数 Float64 / Int64 或整数字面量）。
        // 其它数值类型没有内建 `**`（cjc：invalid binary operator）。
        Pow => {
            (lt == &Type::Int64 && (rt == &Type::UInt64 || rl == LitKind::Int))
                || (lt == &Type::Float64
                    && (rt == &Type::Float64 || rt == &Type::Int64 || rl == LitKind::Int || rl == LitKind::Float))
        }
        Eq | NotEq => {
            num_same
                || (lt == &Type::Bool && rt == &Type::Bool)
                || (lt == &Type::String && rt == &Type::String)
                || (lt == &Type::Rune && rt == &Type::Rune)
        }
        Lt | Gt | LtEq | GtEq => {
            num_same
                || (lt == &Type::String && rt == &Type::String)
                || (lt == &Type::Rune && rt == &Type::Rune)
        }
        BitAnd | BitOr | BitXor => is_int_prim(lt) && is_int_prim(rt) && num_same,
        // 移位：左操作数为整型，右操作数任意整型（不同整型允许混用）。
        Shl | Shr => is_int_prim(lt) && is_int_prim(rt),
        LogicalAnd | LogicalOr => lt == &Type::Bool && rt == &Type::Bool,
        Pipeline | NotIn => true,
    }
}

/// 静态类型是否进入第 1 类检查的判定范围。
fn enabled_operand_type(t: &Type, model: &TypeLookup<'_>) -> bool {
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
        | Type::Rune
        | Type::String => true,
        Type::Struct(name, args) if args.is_empty() => model.is_named_type(name),
        _ => false,
    }
}

/// 用户类没有任何声明/扩展可能提供 ToString 的类名集合（第 2 类检查）。
fn classes_without_tostring(program: &Program) -> HashSet<String> {
    let mut out: HashSet<String> = HashSet::new();
    for c in &program.classes {
        if is_prelude_type_name(&c.name) || !c.type_params.is_empty() || c.has_decl_attr {
            continue;
        }
        // 有任何父类/接口（含 ToString / 可能间接实现 ToString 的接口）都无法认定。
        if c.extends.is_some() || !c.implements.is_empty() {
            continue;
        }
        // 程序内任何 extend（含注入前奏）都可能补 toString / 实现 ToString。
        if program
            .extends
            .iter()
            .any(|e| e.target_type.split('<').next().unwrap_or(&e.target_type).trim() == c.name)
        {
            continue;
        }
        // 类内已声明 toString 方法时同样视为可输出。
        let has_to_string = c.methods.iter().any(|m| {
            let seg = last_name_segment(&m.func.name);
            member_base_name(&seg) == "toString"
        });
        if has_to_string {
            continue;
        }
        out.insert(c.name.clone());
    }
    out
}

/// 属性/方法名清单（第 4 类检查）。
struct PropInfo {
    props: HashMap<String, HashSet<String>>,
    methods: HashMap<String, HashSet<String>>,
    /// 类型名 → 属性/字段名 → 声明的静态类型（用于判定它是否是可调用的值）。
    prop_types: HashMap<String, HashMap<String, Type>>,
    open: HashSet<String>,
}

fn iface_member_sets(
    name: &str,
    program: &Program,
    visited: &mut HashSet<String>,
) -> Option<(HashSet<String>, HashSet<String>)> {
    let base = name.split('<').next().unwrap_or(name).trim();
    if !visited.insert(base.to_string()) {
        return Some((HashSet::new(), HashSet::new()));
    }
    let iface = program.interfaces.iter().find(|i| i.name == base)?;
    let mut props: HashSet<String> = HashSet::new();
    let mut methods: HashSet<String> = HashSet::new();
    for m in &iface.methods {
        let seg = last_name_segment(&m.name);
        if seg.starts_with("__get_") || seg.starts_with("__set_") {
            props.insert(member_base_name(&seg).to_string());
        } else {
            methods.insert(member_base_name(&seg).to_string());
        }
    }
    for p in &iface.parents {
        let (pp, mm) = iface_member_sets(p, program, visited)?;
        props.extend(pp);
        methods.extend(mm);
    }
    Some((props, methods))
}

fn build_prop_info(program: &Program) -> PropInfo {
    let mut info = PropInfo {
        props: HashMap::new(),
        methods: HashMap::new(),
        prop_types: HashMap::new(),
        open: HashSet::new(),
    };
    for cls in &program.classes {
        if is_prelude_type_name(&cls.name) {
            continue;
        }
        let mut props: HashSet<String> = HashSet::new();
        let mut methods: HashSet<String> = HashSet::new();
        let mut ptypes: HashMap<String, Type> = HashMap::new();
        let mut open = !cls.type_params.is_empty() || cls.has_decl_attr;
        let mut seen: HashSet<String> = HashSet::new();
        let mut cur: Option<&crate::ast::ClassDef> = Some(cls);
        while let Some(c) = cur {
            if !seen.insert(c.name.clone()) {
                break;
            }
            for f in &c.fields {
                if !f.is_static {
                    props.insert(f.name.clone());
                    ptypes.entry(f.name.clone()).or_insert(f.ty.clone());
                }
            }
            for m in &c.methods {
                let seg = last_name_segment(&m.func.name);
                if seg.starts_with("__get_") || seg.starts_with("__set_") {
                    let pname = member_base_name(&seg).to_string();
                    props.insert(pname.clone());
                    if let Some(rt) = &m.func.return_type {
                        ptypes.entry(pname).or_insert(rt.clone());
                    }
                } else {
                    methods.insert(member_base_name(&seg).to_string());
                }
            }
            for p in &c.primary_ctor_params {
                props.insert(p.name.clone());
                ptypes.entry(p.name.clone()).or_insert(p.ty.clone());
            }
            for init in &c.inits {
                for (i, p) in init.params.iter().enumerate() {
                    if init.member_param_flags.get(i).copied().unwrap_or(false) {
                        props.insert(p.name.clone());
                        ptypes.entry(p.name.clone()).or_insert(p.ty.clone());
                    }
                }
            }
            for iname in &c.implements {
                let mut v = HashSet::new();
                match iface_member_sets(iname, program, &mut v) {
                    Some((pp, mm)) => {
                        props.extend(pp);
                        methods.extend(mm);
                    }
                    None => open = true,
                }
            }
            match &c.extends {
                Some(parent) => {
                    let base = parent.split('<').next().unwrap_or(parent).trim();
                    if let Some(pc) = program.classes.iter().find(|x| x.name == base) {
                        cur = Some(pc);
                    } else if program.interfaces.iter().any(|i| i.name == base) {
                        let mut v = HashSet::new();
                        match iface_member_sets(base, program, &mut v) {
                            Some((pp, mm)) => {
                                props.extend(pp);
                                methods.extend(mm);
                            }
                            None => open = true,
                        }
                        cur = None;
                    } else {
                        open = true;
                        cur = None;
                    }
                }
                None => cur = None,
            }
        }
        if program
            .extends
            .iter()
            .any(|e| e.target_type.split('<').next().unwrap_or(&e.target_type).trim() == cls.name)
        {
            open = true;
        }
        if open {
            info.open.insert(cls.name.clone());
        }
        info.props.insert(cls.name.clone(), props);
        info.methods.insert(cls.name.clone(), methods);
        info.prop_types.insert(cls.name.clone(), ptypes);
    }
    for st in &program.structs {
        if is_prelude_type_name(&st.name) {
            continue;
        }
        let mut props: HashSet<String> = HashSet::new();
        let mut methods: HashSet<String> = HashSet::new();
        let mut ptypes: HashMap<String, Type> = HashMap::new();
        let mut open = !st.type_params.is_empty();
        for f in &st.fields {
            if !f.is_static {
                props.insert(f.name.clone());
                ptypes.entry(f.name.clone()).or_insert(f.ty.clone());
            }
        }
        for p in &st.primary_ctor_params {
            props.insert(p.name.clone());
            ptypes.entry(p.name.clone()).or_insert(p.ty.clone());
        }
        for init in &st.inits {
            for (i, p) in init.params.iter().enumerate() {
                if init.member_param_flags.get(i).copied().unwrap_or(false) {
                    props.insert(p.name.clone());
                    ptypes.entry(p.name.clone()).or_insert(p.ty.clone());
                }
            }
        }
        for f in &program.functions {
            if let Some((owner, _)) = f.name.rsplit_once('.') {
                if owner == st.name {
                    let seg = last_name_segment(&f.name);
                    if seg.starts_with("__get_") || seg.starts_with("__set_") {
                        let pname = member_base_name(&seg).to_string();
                        props.insert(pname.clone());
                        if let Some(rt) = &f.return_type {
                            ptypes.entry(pname).or_insert(rt.clone());
                        }
                    } else {
                        methods.insert(member_base_name(&seg).to_string());
                    }
                }
            }
        }
        if program
            .extends
            .iter()
            .any(|e| e.target_type.split('<').next().unwrap_or(&e.target_type).trim() == st.name)
        {
            open = true;
        }
        if open {
            info.open.insert(st.name.clone());
        }
        info.props.insert(st.name.clone(), props);
        info.methods.insert(st.name.clone(), methods);
        info.prop_types.insert(st.name.clone(), ptypes);
    }
    info
}

/// 内建类型上的已知属性（官方 stdlib 中只读成员；够第 4 类检查用）。
fn builtin_properties(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "Range" => &["start", "end", "step", "hasStart", "hasEnd", "isClosed"],
        "BigInt" => &["sign", "bitLen"],
        "Decimal" => &["sign", "scale", "precision", "value"],
        _ => return None,
    })
}

/// 声明了 `operator func ()`（可调用值）的类型集合。
fn collect_callable_types(program: &Program) -> HashSet<String> {
    let mut set: HashSet<String> = HashSet::new();
    let mut add = |name: &str| {
        if last_name_segment(name) == "op_call" {
            if let Some((owner, _)) = name.rsplit_once('.') {
                set.insert(owner.to_string());
            }
        }
    };
    for f in &program.functions {
        add(&f.name);
    }
    for c in &program.classes {
        for m in &c.methods {
            add(&m.func.name);
        }
    }
    for e in &program.extends {
        for m in &e.methods {
            add(&m.name);
        }
    }
    // 实现「声明了 op_call 的接口」的类型同样可调用。
    let ifaces: HashSet<String> = program
        .interfaces
        .iter()
        .filter(|i| {
            i.methods
                .iter()
                .any(|m| last_name_segment(&m.name) == "op_call")
        })
        .map(|i| i.name.clone())
        .collect();
    if !ifaces.is_empty() {
        for c in &program.classes {
            let mut names: Vec<&String> = c.implements.iter().collect();
            if let Some(p) = &c.extends {
                names.push(p);
            }
            if names.iter().any(|n| ifaces.contains(&base_name_of(n))) {
                set.insert(c.name.clone());
            }
        }
        for e in &program.extends {
            let mut names: Vec<&String> = Vec::new();
            if let Some(i) = &e.interface {
                names.push(i);
            }
            names.extend(e.interfaces.iter());
            if names.iter().any(|n| ifaces.contains(&base_name_of(n))) {
                set.insert(base_name_of(&e.target_type));
            }
        }
    }
    set
}

/// 该静态类型是否**确定不可调用**（既不是函数类型，也不带 `operator func ()`）。
/// 无法确定的类型返回 false（保守放行）。
fn definitely_not_callable(
    t: &Type,
    model: &TypeLookup<'_>,
    callable: &HashSet<String>,
    program: &Program,
) -> bool {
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
        | Type::Rune
        | Type::String
        | Type::Unit
        | Type::Nothing
        | Type::Array(_)
        | Type::VArray(_, _)
        | Type::Slice(_)
        | Type::Tuple(_)
        | Type::Range
        | Type::Option(_)
        | Type::Result(_, _)
        | Type::Map(_, _) => true,
        Type::Struct(name, args) if args.is_empty() => {
            let has_ext = program
                .extends
                .iter()
                .any(|e| base_name_of(&e.target_type) == *name);
            if let Some(c) = model.classes.get(name.as_str()) {
                !callable.contains(name)
                    && c.type_params.is_empty()
                    && !c.has_decl_attr
                    && c.extends.is_none()
                    && c.implements.is_empty()
                    && !has_ext
            } else if let Some(s) = model.structs.get(name.as_str()) {
                !callable.contains(name) && s.type_params.is_empty() && !has_ext
            } else {
                // 枚举/接口/导入类型：可能有 operator ()，保守放行。
                false
            }
        }
        _ => false,
    }
}

/// 方法调用接收者的名义类型（`C()` / 局部变量 / Range 表达式），保守判定。
fn receiver_named_type(
    e: &Expr,
    vars: &HashMap<String, Type>,
    bound: &HashSet<String>,
    model: &TypeLookup<'_>,
    prelude: &PreludeInfo,
) -> Option<(String, Vec<Type>)> {
    let t = match e {
        Expr::ConstructorCall { name, type_args, .. } | Expr::StructInit { name, type_args, .. } => {
            let base = name.split('<').next().unwrap_or(name).trim();
            let ta = type_args.clone().unwrap_or_default();
            if !ta.is_empty() || model.top_fns.contains(base) {
                return None;
            }
            model.named(base)?
        }
        Expr::Var(n) => {
            if bound.contains(n) && !vars.contains_key(n) {
                return None;
            }
            vars.get(n)?.clone()
        }
        Expr::Range { .. } => Type::Range,
        // w247a：前奏类型的链式接收者（`DateTime.now()` 等）。
        _ => infer_prelude_chain(e, vars, bound, prelude)?,
    };
    let t = resolve_alias_type(normalize_type(t), &model.aliases);
    match t {
        Type::Struct(name, args) => Some((name, args)),
        Type::Range => Some(("Range".to_string(), vec![])),
        _ => None,
    }
}

/// println/print 实参的静态类型（只接受可 100% 确定的形态）。
fn print_arg_static_type(
    e: &Expr,
    vars: &HashMap<String, Type>,
    bound: &HashSet<String>,
    model: &TypeLookup<'_>,
) -> Option<Type> {
    match e {
        Expr::Tuple(_) => Some(Type::Tuple(vec![])),
        Expr::Var(n) => {
            if bound.contains(n) && !vars.contains_key(n) {
                return None;
            }
            vars.get(n).cloned()
        }
        Expr::ConstructorCall { name, type_args, .. } | Expr::StructInit { name, type_args, .. } => {
            let base = name.split('<').next().unwrap_or(name).trim();
            let ta = type_args.clone().unwrap_or_default();
            if !ta.is_empty() || model.top_fns.contains(base) {
                return None;
            }
            model.named(base)
        }
        _ => None,
    }
}

/// w245a：按源码顺序、带作用域地登记无标注绑定的静态类型。
///
/// `local_var_types_full` 只登记显式标注与构造调用；`scrub_shadowed_bindings`
/// 删除无标注非构造绑定（含模式绑定）的名字。这里重新按顺序补登记可精确推断的
/// 绑定（字面量、Range、构造、静态成员访问、变量传递），无法推断的绑定在该
/// 作用域内删除同名名字；进入嵌套语句块时使用独立子作用域，避免内层遮蔽把
/// 类型泄漏到外层。
fn infer_binding_type(
    value: &Expr,
    vars: &HashMap<String, Type>,
    model: &TypeLookup<'_>,
) -> Option<Type> {
    match value {
        Expr::Integer(_) | Expr::IntegerOverflow(_, None) => Some(Type::Int64),
        Expr::IntegerSuffixed(_, s) | Expr::IntegerOverflow(_, Some(s)) => Some(s.ty()),
        Expr::Float(_) => Some(Type::Float64),
        Expr::Float32(_) => Some(Type::Float32),
        Expr::FloatSuffixed(_, s) => Some(s.ty()),
        Expr::Bool(_) => Some(Type::Bool),
        Expr::Rune(_) => Some(Type::Rune),
        Expr::String(_) | Expr::Interpolate(_) => Some(Type::String),
        Expr::Cast { target_ty, .. } => Some(target_ty.clone()),
        Expr::Range { .. } => Some(Type::Range),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => infer_binding_type(expr, vars, model),
        Expr::ConstructorCall { name, type_args, .. } | Expr::StructInit { name, type_args, .. } => {
            let base = name.split('<').next().unwrap_or(name).trim();
            let ta = type_args.clone().unwrap_or_default();
            if !ta.is_empty() || model.top_fns.contains(base) {
                return None;
            }
            model.named(base)
        }
        Expr::Var(n) => vars.get(n).cloned(),
        Expr::Field { .. } => {
            operand_static_type(value, vars, &HashSet::new(), model).map(|(t, _)| t)
        }
        _ => None,
    }
}

fn pattern_bound_names(p: &crate::ast::Pattern, out: &mut Vec<String>) {
    use crate::ast::Pattern;
    match p {
        Pattern::Binding(n) => out.push(n.clone()),
        Pattern::Tuple(items) | Pattern::Or(items) => {
            for i in items {
                pattern_bound_names(i, out);
            }
        }
        Pattern::Struct { fields, .. } => {
            for (_, sub) in fields {
                pattern_bound_names(sub, out);
            }
        }
        Pattern::Variant { payload, .. } => {
            if let Some(sub) = payload {
                pattern_bound_names(sub, out);
            }
        }
        _ => {}
    }
}

fn augment_scoped_vars(
    stmts: &[Stmt],
    vars: &mut HashMap<String, Type>,
    model: &TypeLookup<'_>,
) {
    use crate::ast::{Pattern, Stmt as S};
    // 统计每个名字被绑定的次数（含嵌套作用域与模式绑定）。绑定多次的名字
    // 在不同作用域可能是不同类型；表达式遍历使用函数级的单一类型表，无法
    // 区分作用域，故对这类名字整体删除（保守放行）。
    fn counts_of(stmts: &[Stmt], counts: &mut HashMap<String, usize>) {
        use crate::ast::Stmt as S;
        fn bump(names: &[String], counts: &mut HashMap<String, usize>) {
            for n in names {
                *counts.entry(n.clone()).or_insert(0) += 1;
            }
        }
        for s in stmts {
            match s {
                S::Let { pattern, .. } | S::Var { pattern, .. } => {
                    let mut names = Vec::new();
                    pattern_bound_names(pattern, &mut names);
                    bump(&names, counts);
                }
                S::Const { name, .. } => bump(&[name.clone()], counts),
                S::For { var, body, .. } => {
                    bump(&[var.clone()], counts);
                    counts_of(body, counts);
                }
                S::WhileLet { pattern, body, .. } => {
                    let mut names = Vec::new();
                    pattern_bound_names(pattern, &mut names);
                    bump(&names, counts);
                    counts_of(body, counts);
                }
                S::While { body, .. }
                | S::Loop { body }
                | S::UnsafeBlock { body }
                | S::DoWhile { body, .. } => counts_of(body, counts),
                _ => {}
            }
        }
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    counts_of(stmts, &mut counts);
    let banned: HashSet<String> = counts
        .iter()
        .filter(|(_, c)| **c > 1)
        .map(|(n, _)| n.clone())
        .collect();
    for s in stmts {
        match s {
            S::Let { pattern, ty, value, .. } | S::Var { pattern, ty, value, .. } => {
                if let Pattern::Binding(n) = pattern {
                    if banned.contains(n) {
                        vars.remove(n);
                        continue;
                    }
                    let t = ty.clone().or_else(|| infer_binding_type(value, vars, model));
                    match t {
                        Some(t) => {
                            vars.insert(n.clone(), t);
                        }
                        None => {
                            vars.remove(n);
                        }
                    }
                } else {
                    let mut names = Vec::new();
                    pattern_bound_names(pattern, &mut names);
                    for n in names {
                        vars.remove(&n);
                    }
                }
            }
            S::Const { name, ty, .. } => {
                if let Some(t) = ty {
                    vars.insert(name.clone(), t.clone());
                }
            }
            _ => {}
        }
    }
}

/// w248a：`format(fmt: String)` 的已知接收者——内建 Formattable 类型
/// （Int8..UInt64、Float16/32/64、Rune，官方 std.convert 逐个实现）与
/// format 首参为 String 的前奏类型。用户类型/未知类型不在此列（保守放行）。
fn format_receiver_takes_string(t: &Type) -> bool {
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
            | Type::Float16
            | Type::Float32
            | Type::Float64
            | Type::Rune
    ) || matches!(t, Type::Struct(n, args) if args.is_empty()
        && matches!(n.as_str(), "Decimal" | "BigInt" | "DateTime"))
}

/// 接收者类型的基名（用于查用户扩展的 format 重载）。
fn format_receiver_base(t: &Type) -> Option<String> {
    if let Some(b) = builtin_base(t) {
        return Some(b.to_string());
    }
    if let Type::Struct(n, _) = t {
        return Some(n.clone());
    }
    None
}

/// w248a：程序是否为 `base` 类型声明了首参非 String 的 `format` 重载
/// （含 extend 成员与脱糖的 `Type.format` 成员函数）。存在时放弃该类型的
/// format 实参检查，避免误伤用户自定义重载。
fn has_nonstring_format_decl(program: &Program, base: &str) -> bool {
    fn bad_first_param(params: &[Param]) -> bool {
        match params.iter().find(|p| p.name != "this") {
            Some(p) => !matches!(normalize_type(p.ty.clone()), Type::String),
            None => true,
        }
    }
    for e in &program.extends {
        if base_name(&e.target_type) != base {
            continue;
        }
        for m in &e.methods {
            if last_name_segment(&m.name) == "format" && bad_first_param(&m.params) {
                return true;
            }
        }
    }
    for f in &program.functions {
        if let Some((owner, _)) = f.name.rsplit_once('.') {
            if base_name(owner) == base
                && last_name_segment(&f.name) == "format"
                && bad_first_param(&f.params)
            {
                return true;
            }
        }
    }
    for cls in &program.classes {
        if cls.name != base {
            continue;
        }
        for m in &cls.methods {
            if last_name_segment(&m.func.name) == "format" && bad_first_param(&m.func.params) {
                return true;
            }
        }
    }
    false
}

/// w245a 主检查入口：一次遍历处理四类写法。
pub(crate) fn check_w245a(program: &Program, errors: &mut Vec<SemanticError>) {
    let model = TypeLookup::new(program);
    let overloads = collect_overloads(program);
    let no_tostring = classes_without_tostring(program);
    let prop_info = build_prop_info(program);
    let pinfo = build_prelude_info(program);
    let callable = collect_callable_types(program);
    // 用户自定义了 println/print 时无法判断实参约束，整类检查放行。
    let print_shadowed = program.functions.iter().any(|f| {
        (f.name == "println" || f.name == "print") && !is_prelude_fn_name(program, &f.name)
    });
    let mut reported: HashSet<String> = HashSet::new();
    let mut report = |msg: String, errors: &mut Vec<SemanticError>| {
        if reported.insert(msg.clone()) {
            errors.push(SemanticError { message: msg });
        }
    };
    let mut scan = |params: &[Param], body: &[Stmt]| {
        let mut vars = local_var_types_full(params, body);
        // 先清除遮蔽（scrub 丢弃无标注、非构造初始化的绑定），再按作用域补充
        // 可精确确定的绑定类型（字面量/Range/静态成员等）。
        scrub_shadowed_bindings(body, &mut vars);
        augment_scoped_vars(body, &mut vars, &model);
        let bound = collect_body_bound_names(params, body);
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
        walk_stmts(body, &mut |e| {
            if skip.contains(&(e as *const Expr as usize)) {
                return;
            }
            match e {
                // ── 3. 前缀 `~` ──
                Expr::Unary {
                    op: UnaryOp::BitNot,
                    ..
                } => {
                    report(
                        "仓颉没有按位取反前缀运算符 '~'（按位取反写作 '!'）（w245a）".to_string(),
                        errors,
                    );
                }
                // ── 1. 二元运算符操作数 ──
                Expr::Binary { op, left, right } => {
                    let Some(op_name) = binop_overload_name(op) else {
                        return;
                    };
                    let (Some((l, ll)), Some((r, rl))) = (
                        operand_static_type(left, &vars, &bound, &model),
                        operand_static_type(right, &vars, &bound, &model),
                    ) else {
                        return;
                    };
                    let l = resolve_alias_type(normalize_type(l), &model.aliases);
                    let r = resolve_alias_type(normalize_type(r), &model.aliases);
                    if !enabled_operand_type(&l, &model) || !enabled_operand_type(&r, &model) {
                        return;
                    }
                    // 内建规则优先：合法的内建组合直接放行（如 Int64 * Duration 的
                    // 声明重载之外还有 Int64 * Int64）。
                    if builtin_binary_ok(op, &l, ll, &r, rl) {
                        return;
                    }
                    let key = (op_name, type_base_key(&l));
                    let mut lhs_declared = false;
                    if let Some(list) = overloads.get(&key) {
                        lhs_declared = true;
                        for ops in list {
                            if ops.len() == 1
                                && arg_matches_param(
                                    &ops[0],
                                    &r,
                                    rl,
                                    &model.aliases,
                                    program,
                                )
                            {
                                return; // 命中声明重载
                            }
                        }
                    }
                    let is_user_class = match &l {
                        Type::Struct(name, args) if args.is_empty() => {
                            model.classes.get(name.as_str()).copied()
                        }
                        _ => None,
                    };
                    if !lhs_declared {
                        match is_user_class {
                            Some(cls) => {
                                // 类上没有任何可提供该运算符的声明：只有「无父类型、
                                // 无宏属性、无扩展」的类才能认定清单封闭。
                                if cls.has_decl_attr
                                    || !cls.type_params.is_empty()
                                    || cls.extends.is_some()
                                    || !cls.implements.is_empty()
                                {
                                    return;
                                }
                                if program.extends.iter().any(|x| {
                                    x.target_type
                                        .split('<')
                                        .next()
                                        .unwrap_or(&x.target_type)
                                        .trim()
                                        == cls.name
                                }) {
                                    return;
                                }
                            }
                            None => {
                                // 结构体/枚举/导入类型：没有声明重载时保守放行。
                                if matches!(&l, Type::Struct(..)) {
                                    return;
                                }
                            }
                        }
                    }
                    report(
                        format!(
                            "二元运算符 '{}' 的操作数类型 '{}' 与 '{}' 不匹配（无匹配的运算符重载）（w245a）",
                            binop_display(op),
                            type_label(&l),
                            type_label(&r)
                        ),
                        errors,
                    );
                }
                // ── 2. println / print 实参 ──
                Expr::Call { name, args, .. }
                    if !print_shadowed && (name == "println" || name == "print") =>
                {
                    if args.len() != 1 || vars.contains_key(name.as_str()) {
                        return;
                    }
                    let Some(t) = print_arg_static_type(&args[0], &vars, &bound, &model) else {
                        return;
                    };
                    let t = resolve_alias_type(normalize_type(t), &model.aliases);
                    // 直接元组字面量（非空）与 `()`（Unit）区分：Unit 可输出。
                    let direct_tuple =
                        matches!(&args[0], Expr::Tuple(items) if !items.is_empty());
                    let bad = direct_tuple
                        || match &t {
                            Type::Tuple(items) if !items.is_empty() => true,
                            Type::Struct(n, args) if args.is_empty() => {
                                n == "Any" || no_tostring.contains(n.as_str())
                            }
                            _ => false,
                        };
                    if bad {
                        report(
                            format!(
                                "{} 的实参类型 '{}' 没有实现 ToString 接口（w245a）",
                                name,
                                type_label(&t)
                            ),
                            errors,
                        );
                    }
                }
                // ── 4. 属性当方法调用 ──
                Expr::MethodCall {
                    object,
                    method,
                    args: margs,
                    named_args,
                    optional,
                    ..
                } => {
                    if *optional || is_self_like(object) || method.starts_with("__") {
                        return;
                    }
                    // ── 0. w248a：format 的非 String 实参 ──
                    // cjc：`Float64(3.14).format(1)` 报 cannot convert an integer
                    // literal to type String（与是否导入 std.math 无关）。实参静态
                    // 类型明确且不是 String 时拒绝；无法确定时放行。
                    if method == "format" && margs.len() == 1 && named_args.is_empty() {
                        if let Some(recv) = recv_static_type(
                            object,
                            &vars,
                            &bound,
                            program,
                            &model.aliases,
                            &pinfo,
                        ) {
                            if format_receiver_takes_string(&recv) {
                                let user_overload = format_receiver_base(&recv)
                                    .map_or(false, |b| has_nonstring_format_decl(program, &b));
                                if !user_overload {
                                    if let Some(arg_ty) = recv_static_type(
                                        &margs[0],
                                        &vars,
                                        &bound,
                                        program,
                                        &model.aliases,
                                        &pinfo,
                                    ) {
                                        if !matches!(arg_ty, Type::String) {
                                            report(
                                                format!(
                                                    "format 的实参类型 '{}' 不能转换为 String（w248a）",
                                                    type_label(&arg_ty)
                                                ),
                                                errors,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let Some((name, args)) =
                        receiver_named_type(object, &vars, &bound, &model, &pinfo)
                    else {
                        return;
                    };
                    if !args.is_empty() || prop_info.open.contains(&name) {
                        return;
                    }
                    let prelude_prop_ty = pinfo
                        .prop_types
                        .get(&name)
                        .and_then(|m| m.get(method));
                    let is_prop = prop_info
                        .props
                        .get(&name)
                        .map_or(false, |s| s.contains(method))
                        || builtin_properties(&name)
                            .map_or(false, |ps| ps.contains(&method.as_str()))
                        || prelude_prop_ty.is_some();
                    if !is_prop {
                        return;
                    }
                    let is_method = prop_info
                        .methods
                        .get(&name)
                        .map_or(false, |s| s.contains(method))
                        || pinfo
                            .methods
                            .get(&name)
                            .map_or(false, |s| s.contains(method));
                    if is_method {
                        return;
                    }
                    // 函数类型的字段/属性可以合法地以 `f()` 调用（调用函数值），
                    // 只有确定不可调用的属性才是「属性当方法调用」。
                    let known_non_callable = prop_info
                        .prop_types
                        .get(&name)
                        .and_then(|m| m.get(method))
                        .map_or(false, |t| {
                            let t = resolve_alias_type(normalize_type(t.clone()), &model.aliases);
                            definitely_not_callable(&t, &model, &callable, program)
                        })
                        || builtin_properties(&name)
                            .map_or(false, |ps| ps.contains(&method.as_str()))
                        // 前奏类型的属性/字段（前奏里没有函数类型的属性），
                        // 以其值调用 `p()` 在 cjc 中非法。
                        || prelude_prop_ty
                            .map_or(false, |t| !matches!(t, Type::Function { .. }));
                    if !known_non_callable {
                        return;
                    }
                    report(
                        format!(
                            "类型 '{}' 的 '{}' 是属性/字段，不能以 '{}()' 形式调用（w245a）",
                            name, method, method
                        ),
                        errors,
                    );
                }
                _ => {}
            }
        });
    };
    for_each_user_body(program, &mut scan);
}

fn binop_display(op: &BinOp) -> &'static str {
    use crate::ast::BinOp::*;
    match op {
        Add => "+",
        Sub => "-",
        Mul => "*",
        Div => "/",
        Mod => "%",
        Pow => "**",
        Eq => "==",
        NotEq => "!=",
        Lt => "<",
        Gt => ">",
        LtEq => "<=",
        GtEq => ">=",
        BitAnd => "&",
        BitOr => "|",
        BitXor => "^",
        Shl => "<<",
        Shr => ">>",
        LogicalAnd => "&&",
        LogicalOr => "||",
        Pipeline => "|>",
        NotIn => "!in",
    }
}
