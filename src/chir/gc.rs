//! WasmGC 类型映射（G1：叶子类 → GC struct）
//!
//! 本模块是 lowering 与 codegen 共享的单一真源：只有登记进 [`GcTypeMap`]
//! 的类类型才会被映射为 `(ref $T)`，其余类型一律保持原有线性内存表示
//! （`Type::to_wasm()`）。这保证未迁移类型（String/集合/继承类等）行为不变。
//!
//! 类型索引分配：WASI 导入占用类型索引 0..3，GC rec group 紧随其后，从
//! [`GC_TYPE_BASE`] (= 4) 开始按 [`crate::ast::Program::classes`] 的声明顺序
//! 连续分配。lowering 与 codegen 用同一顺序构建映射，因此两端的索引一致。

use std::collections::{HashMap, HashSet};

use wasm_encoder::{HeapType, RefType, ValType};

use crate::ast::{ClassDef, Program, Type};

/// GC struct 类型索引基址：4 个 WASI 导入函数类型占据 0..3。
pub const GC_TYPE_BASE: u32 = 4;

/// G1：`--gc` 开关（沿用 `--checked` → `CJWASM_CHECKED` 的模式）。
pub fn gc_mode() -> bool {
    std::env::var("CJWASM_GC").is_ok()
}

/// 单个 GC struct 字段。
#[derive(Debug, Clone)]
pub struct GcField {
    pub name: String,
    /// 线性布局下的字节偏移（沿用现有 lowering 的字段偏移语义）
    pub offset: u32,
    pub ty: Type,
    /// §10：显式指定字段的 wasm 存储类型（覆盖 `ty` 的推导）。用于 `Any` 盒的
    /// `v_ref: anyref` 载荷字段——AST 类型系统没有 anyref 表示。
    pub storage_override: Option<ValType>,
}

/// 单个类/结构体的 GC 布局。
#[derive(Debug, Clone)]
pub struct GcStructLayout {
    pub type_index: u32,
    /// 按字节偏移升序（= 声明顺序）排列；有 vtable 时首项为 offset 0 的
    /// `$vtable: i32` 伪字段（与线性布局的 4 字节头对齐）。
    pub fields: Vec<GcField>,
    /// 父类名（wasm struct subtyping 的 supertype）
    pub super_type: Option<String>,
    /// 类是否需要 vtable 头字段（有 extends 或有子类，与 `lower.rs` 一致）
    pub has_vtable: bool,
    /// 是否有已登记的 GC 子类（有子类则不能声明 final）
    pub has_subtype: bool,
    /// 展平后的总字节大小（含 vtable 头），与线性 `class_object_sizes` 一致
    pub size: u32,
}

/// 单个 GC array 类型的布局（G4：`Array<Class>` → wasm array）。
#[derive(Debug, Clone)]
pub struct GcArrayLayout {
    pub type_index: u32,
    /// 元素类名（`structs` 的键）
    pub elem_name: String,
    /// 元素 struct 类型索引
    pub elem_index: u32,
}

/// 任务包 #4（2.1a）：`ArrayList<T_ref>` 的 GC struct 布局。
///
/// `$GArrayList$<T> = struct { len:i32, cap:i32, data:(ref null $DataArr), modCount:i32 }`：
/// - 非 `Any` 元素族的 `data` 指向共享的 `$RefArr = (array (mut anyref))`；
/// - `T = Any` 复用 pkg2 的 `any_array`（`(array (mut (ref null $AnyBox)))`），
///   故 `data` 堆类型不同 → 每个单态化 `T` 一个 struct 类型（字段布局相同）。
#[derive(Debug, Clone)]
pub struct GcArrayListLayout {
    /// `$GArrayList$<T>` struct 类型索引。
    pub type_index: u32,
    /// 元素类型的 mangle 名（`String`/`Any`/`Foo`…，同时作映射键）。
    pub elem_name: String,
    /// 元素 AST 类型（供 2.1b 派生 `ref.cast` 目标）。
    pub elem_ty: Type,
    /// `data` 字段的 array 类型索引（`$RefArr` 或 `any_array`）。
    pub data_type_index: u32,
    /// `data` 数组元素为可空 `$AnyBox` ref 时给出盒类型索引（Any 复用
    /// `any_array` 的情形）；`$RefArr` 统一 anyref 时为 None。助手写入
    /// 该族元素时据此补 `ref.cast`。
    pub data_elem_box: Option<u32>,
}

/// 任务包 #4：`$GArrayList$T` 的字段索引（顺序即声明顺序）。
pub const AL_FIELD_LEN: u32 = 0;
pub const AL_FIELD_CAP: u32 = 1;
pub const AL_FIELD_DATA: u32 = 2;
pub const AL_FIELD_MODCOUNT: u32 = 3;

/// 任务包 #4：`ArrayList<ref>` 运行时助手的基础名（`new`/`append`/…）。
/// 每个已登记的元素族发射一套：`__gc_arraylist_<op>$<T>`。顺序即登记/发射顺序。
pub const GC_ARRAYLIST_RT_OPS: &[&str] =
    &["new", "append", "get", "set", "insert", "remove", "size", "clone", "grow"];

/// 任务包 #5（阶段 4a）：`HashMap<K,V>` 的 GC struct 布局。
///
/// `$GHashMap$K$V = struct { size:i32, cap:i32, data:(ref null $GHashRefArr),
/// modCount:i32, order:(ref null $GHashRefArr), order_cap:i32, order_len:i32 }`。
/// `data` 为开放寻址桶表（anyref 元素指向 `$GHEntry$K$V` 或 null）；`order`
/// 为插入序条目表（for-in 按此顺序）。条目 struct：
/// `$GHEntry$K$V = struct { hash:i64, key:K存储, val:V存储 }`。
#[derive(Debug, Clone)]
pub struct GcHashMapLayout {
    /// `$GHashMap$K$V` struct 类型索引。
    pub type_index: u32,
    /// `$GHEntry$K$V` struct 类型索引。
    pub entry_type_index: u32,
    /// 键的 mangle 名（`String`/类名）。
    pub key_name: String,
    /// 值的 mangle 名。
    pub val_name: String,
    pub key_ty: Type,
    pub val_ty: Type,
}

/// 任务包 #5（阶段 4a）：`HashSet<T_ref>` 的 GC struct 布局。
/// 与 HashMap 同构（无 val）：条目 `$GHSetEntry$T = struct { hash:i64, key:T }`。
#[derive(Debug, Clone)]
pub struct GcHashSetLayout {
    pub type_index: u32,
    pub entry_type_index: u32,
    pub elem_name: String,
    pub elem_ty: Type,
}

/// 任务包 #5：`$GHashMap$` 字段索引（顺序即声明顺序）。
pub const HM_FIELD_SIZE: u32 = 0;
pub const HM_FIELD_CAP: u32 = 1;
pub const HM_FIELD_DATA: u32 = 2;
pub const HM_FIELD_MODCOUNT: u32 = 3;
pub const HM_FIELD_ORDER: u32 = 4;
pub const HM_FIELD_ORDCAP: u32 = 5;
pub const HM_FIELD_ORDLEN: u32 = 6;

/// 任务包 #5：`$GHEntry$`/`$GHSetEntry$` 字段索引。
pub const HME_FIELD_HASH: u32 = 0;
pub const HME_FIELD_KEY: u32 = 1;
pub const HME_FIELD_VAL: u32 = 2;

/// 任务包 #5：HashMap 运行时助手基础名（每个 `(K,V)` 族一套）。
pub const GC_HASHMAP_RT_OPS: &[&str] =
    &["new", "grow", "put", "get", "contains", "remove", "size", "clear", "key_at", "val_at"];

/// 任务包 #5：HashSet 运行时助手基础名（每个 `T` 族一套）。
pub const GC_HASHSET_RT_OPS: &[&str] =
    &["new", "grow", "add", "contains", "remove", "size", "clear", "key_at"];

/// 阶段 14a：接口方法槽的统一 wasm 签名（接口声明侧，类型已归一化）。
#[derive(Debug, Clone, PartialEq)]
pub struct IfaceSlotSig {
    /// 显式参数（不含接收者）的 wasm 表示。
    pub params: Vec<ValType>,
    /// 返回 wasm 类型；`None` = Unit/Nothing（void）。
    pub ret: Option<ValType>,
}

/// 阶段 14a：把接口声明中因解析路径不同残留的 `Struct("<核心类型>", [])`
/// 折叠回核心 `Type`（如 `Struct("String")` → `Type::String`、
/// `Struct("Int64")` → `Type::Int64`），使接口签名与实现方法签名在 wasm
/// 表示上一致（w66b_edges 曾因两者不一致触发 thunk/call_indirect 类型失配）。
pub fn normalize_iface_ast_ty(t: &crate::ast::Type) -> crate::ast::Type {
    use crate::ast::Type as T;
    if let T::Struct(name, args) = t {
        if args.is_empty() {
            let core = match name.as_str() {
                "String" => Some(T::String),
                "Int8" => Some(T::Int8),
                "Int16" => Some(T::Int16),
                "Int32" => Some(T::Int32),
                "Int64" => Some(T::Int64),
                "IntNative" => Some(T::IntNative),
                "UInt8" => Some(T::UInt8),
                "UInt16" => Some(T::UInt16),
                "UInt32" => Some(T::UInt32),
                "UInt64" => Some(T::UInt64),
                "UIntNative" => Some(T::UIntNative),
                "Float16" => Some(T::Float16),
                "Float32" => Some(T::Float32),
                "Float64" => Some(T::Float64),
                "Bool" => Some(T::Bool),
                "Rune" => Some(T::Rune),
                _ => None,
            };
            if let Some(c) = core {
                return c;
            }
        }
    }
    t.clone()
}

/// 叶子类 → GC struct 类型表。
#[derive(Debug, Clone, Default)]
pub struct GcTypeMap {
    pub enabled: bool,
    pub structs: HashMap<String, GcStructLayout>,
    /// G4：元素类名 → `Array<类>` 的 wasm array 类型。
    pub arrays: HashMap<String, GcArrayLayout>,
    /// G8：String 的 GC array 类型索引 `(array (mut i8))`。`--gc` 下 String 值
    /// 表示为 `(ref null $Str)`；None 表示回退线性（未启用 GC）。
    pub string_type_index: Option<u32>,
    /// 阶段 6（6b-1）：`Array<String>` 的 GC array 类型索引
    /// `$GArr$Str = (array (mut (ref null $Str)))`，紧跟在 String 类型之后。
    /// None 表示 String 未走 GC 或 `--gc` 未启用。
    pub string_array_type_index: Option<u32>,
    /// §10（A1）：`Any` 装箱盒的 GC struct 类型索引。
    /// 布局：`{ tag:i32, v_i32:i32, v_i64:i64, v_f32:f32, v_f64:f64, v_ref:anyref }`
    /// （字段顺序固定，见 [`ANY_BOX_FIELD_*`]）。None 表示 `--gc` 未启用、未注册，
    /// 或安全网已把 `Any` 回退为线性 `[tag][payload]` 盒。
    pub any_box_type_index: Option<u32>,
    /// §10（item3）：`Array<Any>` 的 GC array 类型索引 `(array (mut (ref null $AnyBox)))`。
    /// 排在 class array 之后、String 之前；None 表示未注册或 `Any` 已回退线性。
    pub any_array_type_index: Option<u32>,
    /// 任务包 #4（2.1a）：`ArrayList<T_ref>` 单态化布局，键为元素 mangle 名。
    /// 排在全部既有 GC 类型（含 String）之后。
    pub arraylists: HashMap<String, GcArrayListLayout>,
    /// 任务包 #4：共享的 `$RefArr = (array (mut anyref))` 类型索引。仅当存在
    /// 至少一个非 `Any` 元素族时登记；None 表示未登记。
    pub ref_array_type_index: Option<u32>,
    /// 任务包 #4：程序中出现过的 `ArrayList<T>` 元素类型（按 mangle 名去重）。
    /// 安全网回退（String/Any/类）后由 [`GcTypeMap::reindex_arraylists`] 重新筛选。
    pub arraylist_elems: Vec<Type>,
    /// 任务包 #4（2.2-1）：被安全网按「载荷族」单独回退的 ArrayList 元素族
    /// （mangle 名）。`reindex_arraylists` 会跳过这些族，使对应
    /// `ArrayList<T>` 退回线性表示，而不影响其它族/整程序 Any 盒。
    pub fallback_arraylist_elems: HashSet<String>,
    /// 任务包 #5（阶段 4a）：程序中出现过的 `(K,V)` HashMap 对（按族去重）。
    pub hashmap_pairs: Vec<(Type, Type)>,
    /// 任务包 #5：程序中出现过的 `HashSet<T>` 元素类型。
    pub hashset_elems: Vec<Type>,
    /// 任务包 #5：已登记的 `$GHashMap$K$V` 单态化布局，键为 `K$V` mangle。
    pub hashmaps: HashMap<String, GcHashMapLayout>,
    /// 任务包 #5：已登记的 `$GHashSet$T` 单态化布局，键为 `T` mangle。
    pub hashsets: HashMap<String, GcHashSetLayout>,
    /// 任务包 #5：Hash 容器共享的 `$GHashRefArr = (array (mut anyref))` 类型索引
    /// （存在任一 map/set 族时登记）。
    pub hash_ref_array_type_index: Option<u32>,
    /// 阶段 7a：公共根 `$GObject`（空非 final struct）— 全部 GC class struct 的
    /// 最终祖先。接口静态类型将映射到 `(ref null $GObject)`（7c）。始终占用
    /// rec group 的**首索引** `GC_TYPE_BASE`（wasm 要求 supertype 先于 subtype
    /// 定义，故公共根必须排在最前，class struct 起点随之后移 1）。
    pub object_type_index: Option<u32>,
    /// 阶段 7b（接口 GC 原型）：程序中的接口名集合。`CJWASM_GC_IFACE_PROTO=1`
    /// 时，接口静态类型 `Type::Struct(接口名, [])` 映射为 `(ref null $GObject)`，
    /// 且 extends 指向接口的实现类可进入 GC 候选（不再强制 unsafe）。
    pub iface_names: HashSet<String>,
    /// 阶段 7b：接口 GC 原型开关（env `CJWASM_GC_IFACE_PROTO`，默认关）。
    pub proto_iface: bool,
    /// 阶段 8a（接口容器 GC 化）：接口元素 GC array 类型索引，共享单一
    /// `$GArr$Iface = (array (mut (ref null $GObject)))`（全部接口静态类型均为
    /// `(ref null $GObject)`，故一个 array 族即可承载任意 `Array<接口>`）。
    /// 仅在原型开启时登记；排在全部既有 GC 类型之后、`$RefArr` 之前。
    pub iface_array_type_index: Option<u32>,
    /// 阶段 16a（struct/枚举实现者装箱）：原 struct/枚举名 → 装箱 GC struct
    /// 类型索引。装箱 struct 以 `$GObject` 为 supertype、布局
    /// `[itable i32][$vtable i32][payload i32]`，payload 为线性 struct/枚举值指针。
    /// 接口静态槽统一为 `(ref null $GObject)`，实现者值经此盒进入接口槽。
    /// 仅 `proto_iface` 开启时登记；默认路径/普通 `--gc` 恒为空。
    pub struct_boxes: HashMap<String, u32>,
    /// 阶段 14b（GC 元组原型，单形态 `(String, Int64)`）：开关。仅 `--gc` +
    /// GC String + env `CJWASM_GC_TUPLE_PROTO=1` + 安全网通过时为 true。
    pub tuple_proto: bool,
    /// 阶段 14b：`$GTuple$Str$I64` 的 GC struct 类型索引（rec group 末项）。
    pub str_i64_tuple_type_index: Option<u32>,
    /// 阶段 15b：`$GArr$GTuple$Str$I64 = (array (mut (ref null $GTuple$Str$I64)))`
    /// 的元素级数组类型索引（紧跟在元组 struct 之后；仅当程序实际使用
    /// `Array<(String,Int64)>`/`VArray<(String,Int64),N>` 时登记）。
    pub str_i64_tuple_array_type_index: Option<u32>,
    /// 阶段 15b：程序是否使用目标元组的元素级数组（决定是否登记上述类型）。
    /// 非持久布局字段，仅用于 `reindex_arraylists` 的登记判定。
    pub tuple_array_used: bool,
    /// 阶段 12a（itable O(1) 派发结构基座）：接口方法全局槽映射。
    /// key = `"<iface>.<method>$<arity>"`，value = 全局槽索引。槽位按
    /// `(接口名, 方法名, arity)` 字典序确定性分配，使同接口的全部实现类共享
    /// 同一槽布局（后续 funcref 方法表 / `call_indirect` 派发按此槽读写）。
    /// 本阶段仅登记结构基座，不改派发行为（虚调用仍走 G7 ref.test 链兜底）；
    /// 默认路径（gc=false）恒为空表。
    pub iface_method_slots: HashMap<String, u32>,
    /// 阶段 12a：全局接口方法槽总数（= `iface_method_slots` 的不同槽位数）。
    pub iface_slot_count: u32,
    /// 阶段 13a（itable O(1) 派发落地）：按槽索引排列的槽定义
    /// `(接口名, 方法名, arity)`。为 `None`/空项表示该槽未被任何接口声明。
    /// 供 codegen 合成 per-(class,slot) thunk 与统一 `call_indirect` 签名。
    pub iface_slot_defs: Vec<(String, String, usize)>,
    /// 阶段 14a：按槽索引排列的统一 wasm 签名（接口声明侧，类型已归一化）。
    /// `None` = 该槽未登记。params 不含接收者；ret `None` = Unit/Nothing。
    /// 归一化把 `Struct("String")`/`Struct("Int64")` 等解析残留形态折叠为核心
    /// 类型，使 thunk 签名、`call_indirect` 立即类型与实现方法签名一致。
    pub iface_slot_sig: Vec<Option<IfaceSlotSig>>,
    /// 全部 GC 子类型数量（struct + array + string + any box），用于类型段 rec group 计数。
    pub gc_type_count: u32,
}

/// §10：`Any` 盒 GC struct 的字段索引（顺序即声明顺序）。
pub const ANY_BOX_FIELD_TAG: u32 = 0;
pub const ANY_BOX_FIELD_I32: u32 = 1;
pub const ANY_BOX_FIELD_I64: u32 = 2;
pub const ANY_BOX_FIELD_F32: u32 = 3;
pub const ANY_BOX_FIELD_F64: u32 = 4;
pub const ANY_BOX_FIELD_REF: u32 = 5;

/// §10：`Any` 盒 GC struct 的字段数。
pub const ANY_BOX_FIELD_COUNT: u32 = 6;

/// 取 `Option<T>` 的内层类型（兼容 `Type::Option(T)` 与类型注解解析出的
/// `Type::Struct("Option", [T])` 两种形态）。
pub fn option_inner(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Option(t) => Some(t),
        Type::Struct(n, args) if n == "Option" && args.len() == 1 => Some(&args[0]),
        _ => None,
    }
}

/// 字段类型是否为可作 GC struct 字段的值类型（G1 只迁移值字段）。
/// w88b（6.1.2.1(11)）：类名形式主构造函数的成员变量参数隐式定义实例字段。
/// parser 为保持 sema 判定不把它们写入 `cd.fields`，lower.rs 的
/// `build_class_fields` 按 member_param_flags 合成布局；GC struct 布局必须
/// 与之同序（否则合成字段的偏移在 GC struct 中不存在，字段读写生成非法 wasm）。
fn class_member_param_fields(cd: &ClassDef) -> Vec<(String, Type)> {
    let mut out: Vec<(String, Type)> = Vec::new();
    let mut seen: HashSet<String> = cd.fields.iter().map(|f| f.name.clone()).collect();
    for init in cd.init.iter().chain(cd.inits.iter()) {
        for (p, flag) in init.params.iter().zip(init.member_param_flags.iter()) {
            if *flag && seen.insert(p.name.clone()) {
                out.push((p.name.clone(), p.ty.clone()));
            }
        }
    }
    out
}

fn is_value_field_ty(ty: &Type) -> bool {    matches!(
        ty,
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
    )
}

/// G4 开关：`Array<注册类>` → wasm array。G3 阶段保持 false（Array 仍走线性
/// 路径，安全网会把出现在 Array 中的类整体回退）。
pub const GC4_ARRAYS: bool = true;

/// 收集「出现在非值容器类型内」的类名（Array/Result/Tuple/...）。
/// Option<类> 自 G3 起是可空 typed ref（不再回退）；Array<类> 自 G4 起是
/// wasm array。其余容器（Result/Tuple/Map/Slice/Function）仍为线性表示，
/// 其中若承载类引用会违反「ref 不得进线性内存」，故对应类必须回退。
fn collect_container_structs(ty: &Type, out: &mut HashSet<String>) {
    match ty {
        Type::Struct(name, _) => {
            out.insert(name.clone());
        }
        Type::Array(t) | Type::VArray(t, _) => {
            if GC4_ARRAYS {
                // G4：Array<类> 整体迁移，元素类不必回退
                let _ = t;
            } else {
                collect_container_structs(t, out)
            }
        }
        Type::Slice(t) => collect_container_structs(t, out),
        Type::Option(t) => {
            // G3：Option<类> 是可空 ref，不回退；但嵌套容器要检查
            match t.as_ref() {
                Type::Struct(..) => {}
                _ => collect_container_structs(t, out),
            }
        }
        Type::Result(a, b) | Type::Map(a, b) => {
            collect_container_structs(a, out);
            collect_container_structs(b, out);
        }
        Type::Tuple(ts) => {
            for t in ts {
                collect_container_structs(t, out);
            }
        }
        Type::Function { params, ret } => {
            for p in params {
                collect_container_structs(p, out);
            }
            if let Some(r) = ret.as_ref() {
                collect_container_structs(r, out);
            }
        }
        _ => {}
    }
}

/// 顶层类型注解：裸 `Struct(name)` 安全；容器内的类引用标记为 unsafe。
fn mark_unsafe_ty(ty: &Type, out: &mut HashSet<String>) {
    match ty {
        Type::Struct(name, args) if !args.is_empty() => {
            // `Option<T>` 自 G3 起是可空 ref（T 为类时合法）；`Array<T>` 自 G4 起
            // 是 wasm array。二者不再把实参类标记为 unsafe。
            // 任务包 #4（2.1b）：`ArrayList<T_ref>` 的元素由 `$GArrayList$T` 承载，
            // 同样不再把实参类标记为 unsafe（元素为标量/其它容器时维持原判断）。
            let exempt = name == "Option"
                || (GC4_ARRAYS && name == "Array")
                || (name == "ArrayList" && args.len() == 1 && arraylist_elem_gc_shaped(&args[0]))
                // 任务包 #5：GC 形态 HashMap/HashSet 的键值存于 GC 条目 struct。
                || (name == "HashMap" && args.len() == 2 && hm_static_shape(&args[0], &args[1]))
                || (name == "HashSet" && args.len() == 1 && hashset_static_shape(&args[0]));
            if !exempt {
                // 泛型实参中的类同样视为容器内引用
                for a in args {
                    collect_container_structs(a, out);
                }
            }
        }
        Type::Struct(..) => {}
        Type::Map(k, v) => {
            if !hm_static_shape(k, v) {
                collect_container_structs(k, out);
                collect_container_structs(v, out);
            }
        }
        _ => collect_container_structs(ty, out),
    }
}

/// G8c：无类型注解变量的初值「语法类型」推断。只识别安全网必须看见的构造：
/// 容器构造调用（`HashMap<K,V>()`/`HashSet<T>()`/`ArrayList<T>()`/`Array<T>()`
/// 等带显式类型实参）、`Some(x)`/`Option(x)`、数组字面量、块/if/match 的结果。
/// 未知形态返回 None（保守不标记——漏检交由 CHIR 安全扫描或运行期兜底）。
fn infer_init_ty(value: &crate::ast::Expr) -> Option<Type> {
    use crate::ast::Expr;
    match value {
        Expr::String(_) | Expr::Interpolate(_) => Some(Type::String),
        Expr::Array(elems) => {
            let elem = elems
                .iter()
                .find_map(infer_init_ty)
                .unwrap_or(Type::Int64);
            Some(Type::Array(Box::new(elem)))
        }
        // 任务包 #5：元组字面量（元组是线性 8 字节槽布局，承载 String 时必须
        // 触发整程序 String 回退，否则 GC 串 ref 写入线性槽生成非法 wasm）。
        Expr::Tuple(elems) => Some(Type::Tuple(
            elems
                .iter()
                .map(|e| infer_init_ty(e).unwrap_or(Type::Int64))
                .collect(),
        )),
        Expr::Some(inner) => Some(Type::Option(Box::new(
            infer_init_ty(inner).unwrap_or(Type::Int64),
        ))),
        Expr::Call { name, type_args, args, .. }
        | Expr::ConstructorCall { name, type_args, args, .. } => {
            if let Some(targs) = type_args {
                if !targs.is_empty() {
                    return Some(Type::Struct(name.clone(), targs.clone()));
                }
            }
            // Some("x") / Option("x") 无显式类型实参时也按 Option<内层> 处理。
            if name == "Some" || name == "Option" {
                let t = args
                    .first()
                    .and_then(infer_init_ty)
                    .unwrap_or(Type::Int64);
                return Some(Type::Option(Box::new(t)));
            }
            None
        }
        Expr::Block(_, Some(res)) => infer_init_ty(res),
        Expr::If { then_branch, else_branch, .. } => {
            infer_init_ty(then_branch).or_else(|| else_branch.as_deref().and_then(infer_init_ty))
        }
        Expr::Match { arms, .. } => arms.iter().find_map(|a| infer_init_ty(&a.body)),
        _ => None,
    }
}

/// 任务包 #4（2.1a）：`Struct("ArrayList", [T])` 的元素类型 `T`。
fn arraylist_elem_of(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Struct(n, args) if n == "ArrayList" && args.len() == 1 => Some(&args[0]),
        _ => None,
    }
}

/// `T = Any`（无实参的 `Struct("Any")`）。
fn is_any_ty(ty: &Type) -> bool {
    matches!(ty, Type::Struct(n, a) if n == "Any" && a.is_empty())
}

/// 任务包 #4（2.1b）：`ArrayList` 元素是否属于 2.1b lowering 已支持的 GC ref
/// 形态——String、类引用（含泛型实例）、Any、`Option<类|Any>`、`Array<类>`。
///
/// 仅这类元素的安全网（String / 类回退）豁免：ArrayList<标量> 或元素为其他
/// 线性容器（`Array<String>` 等）时维持原保守判断，避免把无法用
/// `$GArrayList$T` 承载的载荷留在 GC 表示。
fn arraylist_elem_gc_shaped(elem: &Type) -> bool {
    fn is_builtin_container(n: &str) -> bool {
        matches!(
            n,
            "Option" | "Array" | "ArrayList" | "HashMap" | "HashSet" | "ArrayStack"
                | "LinkedList" | "Range" | "Iterator" | "Enumerator" | "StringBuilder"
                | "Ordering"
        )
    }
    match elem {
        Type::String => true,
        // Any：GC 盒 ref。
        Type::Struct(n, a) if n == "Any" && a.is_empty() => true,
        // Option<类|Any>：可空 typed ref。
        Type::Struct(n, a) if n == "Option" && a.len() == 1 => arraylist_elem_gc_shaped(&a[0]),
        // 类引用（含泛型实例 `Foo$T`）；其余内建容器元素不在 2.1b 范围。
        Type::Struct(n, _) => !is_builtin_container(n),
        // Array<类>：G4 GC array ref。
        Type::Array(t) if GC4_ARRAYS => {
            matches!(t.as_ref(), Type::Struct(n, _) if !is_builtin_container(n) && n != "Any")
        }
        _ => false,
    }
}

/// 任务包 #4：递归收集 `ArrayList<T>` 出现的元素类型（按 mangle 名去重）。
/// 任务包 #5（阶段 4a）：扫描过程中顺带收集的 HashMap/HashSet 类型。
/// 复用既有 `collect_arraylist_*` 全 AST 遍历（在 `collect_arraylist_ty` 入口
/// 调用 [`scan_type_containers`]，构造调用处调用 [`scan_ctor_containers`]）。
thread_local! {
    static CONTAINER_SCAN: std::cell::RefCell<(Vec<(Type, Type)>, Vec<Type>)> =
        std::cell::RefCell::new((Vec::new(), Vec::new()));
}

fn record_map_pair(k: &Type, v: &Type) {
    CONTAINER_SCAN.with(|c| c.borrow_mut().0.push((k.clone(), v.clone())));
}

fn record_set_elem(t: &Type) {
    CONTAINER_SCAN.with(|c| c.borrow_mut().1.push(t.clone()));
}

/// 递归扫描类型中的 `Map<K,V>`/`Struct("HashMap")`/`Struct("HashSet")`。
fn scan_type_containers(ty: &Type) {
    match ty {
        Type::Map(k, v) => {
            record_map_pair(k, v);
            scan_type_containers(k);
            scan_type_containers(v);
        }
        Type::Struct(n, a) if n == "HashMap" && a.len() == 2 => {
            record_map_pair(&a[0], &a[1]);
            for x in a {
                scan_type_containers(x);
            }
        }
        Type::Struct(n, a) if n == "HashSet" && a.len() == 1 => {
            record_set_elem(&a[0]);
            scan_type_containers(&a[0]);
        }
        Type::Array(t) | Type::VArray(t, _) | Type::Slice(t) | Type::Option(t) => {
            scan_type_containers(t)
        }
        Type::Result(a, b) => {
            scan_type_containers(a);
            scan_type_containers(b);
        }
        Type::Struct(_, args) => {
            for x in args {
                scan_type_containers(x);
            }
        }
        Type::Tuple(ts) => {
            for t in ts {
                scan_type_containers(t);
            }
        }
        Type::Function { params, ret } => {
            for p in params {
                scan_type_containers(p);
            }
            if let Some(r) = ret.as_ref() {
                scan_type_containers(r);
            }
        }
        _ => {}
    }
}

/// 构造调用 `HashMap<K,V>()` / `HashSet<T>()` 的显式类型实参。
fn scan_ctor_containers(name: &str, type_args: &Option<Vec<Type>>) {
    let Some(ts) = type_args else { return };
    if name == "HashMap" && ts.len() == 2 {
        record_map_pair(&ts[0], &ts[1]);
    } else if name == "HashSet" && ts.len() == 1 {
        record_set_elem(&ts[0]);
    }
    for t in ts {
        scan_type_containers(t);
    }
}

/// 任务包 #5：收集程序中的 HashMap 对与 HashSet 元素类型（去重保序）。
fn collect_map_elems(program: &Program) -> (Vec<(Type, Type)>, Vec<Type>) {
    CONTAINER_SCAN.with(|c| *c.borrow_mut() = (Vec::new(), Vec::new()));
    let _ = collect_arraylist_elems(program);
    let (pairs, sets) = CONTAINER_SCAN.with(|c| c.borrow().clone());
    let mut seen: HashSet<String> = HashSet::new();
    let pairs = pairs
        .into_iter()
        .filter(|(k, v)| {
            seen.insert(format!(
                "{}\u{0}{}",
                type_mangle_suffix(k),
                type_mangle_suffix(v)
            ))
        })
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    let sets = sets
        .into_iter()
        .filter(|t| seen.insert(type_mangle_suffix(t)))
        .collect();
    (pairs, sets)
}

fn collect_arraylist_ty(ty: &Type, out: &mut Vec<Type>, seen: &mut HashSet<String>) {
    scan_type_containers(ty);
    if let Some(elem) = arraylist_elem_of(ty) {
        if seen.insert(type_mangle_suffix(elem)) {
            out.push(elem.clone());
        }
    }
    match ty {
        Type::Array(t) | Type::VArray(t, _) | Type::Slice(t) | Type::Option(t) => {
            collect_arraylist_ty(t, out, seen)
        }
        Type::Struct(_, args) => {
            for a in args {
                collect_arraylist_ty(a, out, seen);
            }
        }
        Type::Result(a, b) | Type::Map(a, b) => {
            collect_arraylist_ty(a, out, seen);
            collect_arraylist_ty(b, out, seen);
        }
        Type::Tuple(ts) => {
            for t in ts {
                collect_arraylist_ty(t, out, seen);
            }
        }
        Type::Function { params, ret } => {
            for p in params {
                collect_arraylist_ty(p, out, seen);
            }
            if let Some(r) = ret.as_ref() {
                collect_arraylist_ty(r, out, seen);
            }
        }
        _ => {}
    }
}

/// 任务包 #4：收集显式类型实参中的 ArrayList 元素类型。
fn collect_arraylist_targs(
    ts: &Option<Vec<Type>>,
    out: &mut Vec<Type>,
    seen: &mut HashSet<String>,
) {
    if let Some(ts) = ts {
        for t in ts {
            collect_arraylist_ty(t, out, seen);
        }
    }
}

/// 任务包 #4 阶段 3：`list.map` 的 λ 结果元素类型（语法近似）。
/// 仅识别会落入 GC ref 表示、且 lowering 端无法从注解得到的常见形态：
/// λ 声明返回类型、或 λ 体为字符串字面量/插值（→ String）。其余返回 None，
/// 由 lowering 端 `gc_al_layout` 判定（未登记 ref 结果会明确报错）。
fn map_lambda_syntactic_ret(e: &crate::ast::Expr) -> Option<Type> {
    use crate::ast::Expr;
    if let Expr::Lambda { return_type, body, .. } = e {
        if let Some(rt) = return_type {
            return Some(rt.clone());
        }
        return match body.as_ref() {
            Expr::String(_) | Expr::Interpolate(_) => Some(Type::String),
            _ => None,
        };
    }
    None
}

/// 任务包 #4：从表达式（含显式类型实参的 ArrayList 构造/字段/闭包）收集元素类型。
fn collect_arraylist_expr(e: &crate::ast::Expr, out: &mut Vec<Type>, seen: &mut HashSet<String>) {
    use crate::ast::Expr;
    match e {
        Expr::Call { name, type_args, args, named_args, .. }
        | Expr::ConstructorCall { name, type_args, args, named_args, .. } => {
            scan_ctor_containers(name, type_args);
            collect_arraylist_targs(type_args, out, seen);
            // w210a：`ArrayList<T>(...)` 的显式类型实参即元素类型（`type_args`
            // 是 `[T]`，不是 `[ArrayList<T>]`），`collect_arraylist_targs` 只识别
            // 类型实参本身为 `ArrayList<..>` 的形态，故此处单独登记。否则未绑定
            // 变量的内联构造（`ArrayList<String>([...])` 直接参与比较/取属性）
            // 不会进入 GC 族表，lowering 回退线性构造 —— 把 GC array 当 i32 指针。
            if name == "ArrayList" {
                if let Some(ts) = type_args {
                    if ts.len() == 1 {
                        collect_arraylist_ty(
                            &Type::Struct("ArrayList".to_string(), vec![ts[0].clone()]),
                            out,
                            seen,
                        );
                    }
                }
            }
            for a in args {
                collect_arraylist_expr(a, out, seen);
            }
            for (_, a) in named_args {
                collect_arraylist_expr(a, out, seen);
            }
        }
        Expr::MethodCall { object, method, args, named_args, type_args, .. } => {
            collect_arraylist_targs(type_args, out, seen);
            collect_arraylist_expr(object, out, seen);
            // 任务包 #4 阶段 3：`list.map(λ)` 的结果 `ArrayList<U>` 由 lowering 推断，
            // 不出现在任何类型注解中；此处按 λ 体的**语法返回类型**补登记 GC
            // 元素族（目前仅 String——λ 体为字符串字面量/插值）。标量结果走线性，
            // 无需登记；类结果族通常已由源容器/其它注解登记。
            if method == "map" && args.len() == 1 {
                if let Some(u) = map_lambda_syntactic_ret(&args[0]) {
                    if seen.insert(type_mangle_suffix(&u)) {
                        out.push(u);
                    }
                }
            }
            for a in args {
                collect_arraylist_expr(a, out, seen);
            }
            for (_, a) in named_args {
                collect_arraylist_expr(a, out, seen);
            }
        }
        Expr::StructInit { name, type_args, fields, .. } => {
            scan_ctor_containers(name, type_args);
            collect_arraylist_targs(type_args, out, seen);
            for (_, v) in fields {
                collect_arraylist_expr(v, out, seen);
            }
        }
        Expr::GenericFunctionRef { type_args, .. } => {
            for t in type_args {
                collect_arraylist_ty(t, out, seen);
            }
        }
        Expr::VariantConst { arg, type_args, .. } => {
            collect_arraylist_targs(type_args, out, seen);
            if let Some(a) = arg {
                collect_arraylist_expr(a, out, seen);
            }
        }
        Expr::OptionalChain { object, type_args, .. } => {
            collect_arraylist_targs(type_args, out, seen);
            collect_arraylist_expr(object, out, seen);
        }
        Expr::Unary { expr, .. }
        | Expr::Inout(expr)
        | Expr::PostfixIncr(expr)
        | Expr::PostfixDecr(expr)
        | Expr::PrefixIncr(expr)
        | Expr::PrefixDecr(expr)
        | Expr::Field { object: expr, .. }
        | Expr::TupleIndex { object: expr, .. }
        | Expr::Some(expr)
        | Expr::Ok(expr)
        | Expr::Err(expr)
        | Expr::Throw(expr)
        | Expr::Try(expr) => collect_arraylist_expr(expr, out, seen),
        Expr::Binary { left, right, .. } | Expr::NullCoalesce { option: left, default: right } => {
            collect_arraylist_expr(left, out, seen);
            collect_arraylist_expr(right, out, seen);
        }
        Expr::Return(opt) => {
            if let Some(e) = opt {
                collect_arraylist_expr(e, out, seen);
            }
        }
        Expr::Array(es) | Expr::Tuple(es) | Expr::Macro { args: es, .. } => {
            for e in es {
                collect_arraylist_expr(e, out, seen);
            }
        }
        Expr::Index { array, index } => {
            collect_arraylist_expr(array, out, seen);
            collect_arraylist_expr(index, out, seen);
        }
        Expr::If { cond, then_branch, else_branch } => {
            collect_arraylist_expr(cond, out, seen);
            collect_arraylist_expr(then_branch, out, seen);
            if let Some(e) = else_branch {
                collect_arraylist_expr(e, out, seen);
            }
        }
        Expr::Block(stmts, res) => {
            collect_arraylist_stmt(stmts, out, seen);
            if let Some(e) = res {
                collect_arraylist_expr(e, out, seen);
            }
        }
        Expr::Match { expr, arms } => {
            collect_arraylist_expr(expr, out, seen);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_arraylist_expr(g, out, seen);
                }
                collect_arraylist_expr(&a.body, out, seen);
            }
        }
        Expr::Cast { expr, target_ty } | Expr::IsType { expr, target_ty } => {
            collect_arraylist_ty(target_ty, out, seen);
            collect_arraylist_expr(expr, out, seen);
        }
        Expr::Lambda { params, return_type, body, .. } => {
            for (_, t) in params {
                collect_arraylist_ty(t, out, seen);
            }
            if let Some(t) = return_type {
                collect_arraylist_ty(t, out, seen);
            }
            collect_arraylist_expr(body, out, seen);
        }
        Expr::Range { start, end, step, .. } => {
            collect_arraylist_expr(start, out, seen);
            collect_arraylist_expr(end, out, seen);
            if let Some(s) = step {
                collect_arraylist_expr(s, out, seen);
            }
        }
        Expr::SliceExpr { array, start, end } => {
            collect_arraylist_expr(array, out, seen);
            collect_arraylist_expr(start, out, seen);
            collect_arraylist_expr(end, out, seen);
        }
        Expr::MapLiteral { entries } => {
            for (k, v) in entries {
                collect_arraylist_expr(k, out, seen);
                collect_arraylist_expr(v, out, seen);
            }
        }
        Expr::Spawn { body } | Expr::Synchronized { body, .. } => {
            collect_arraylist_stmt(body, out, seen);
        }
        Expr::TryBlock { body, catch_body, finally_body, .. } => {
            collect_arraylist_stmt(body, out, seen);
            collect_arraylist_stmt(catch_body, out, seen);
            if let Some(b) = finally_body {
                collect_arraylist_stmt(b, out, seen);
            }
        }
        Expr::TrailingClosure { callee, args, closure } => {
            collect_arraylist_expr(callee, out, seen);
            for a in args {
                collect_arraylist_expr(a, out, seen);
            }
            collect_arraylist_expr(closure, out, seen);
        }
        Expr::Invoke { callee, args, named_args } => {
            collect_arraylist_expr(callee, out, seen);
            for a in args {
                collect_arraylist_expr(a, out, seen);
            }
            for (_, a) in named_args {
                collect_arraylist_expr(a, out, seen);
            }
        }
        Expr::IfLet { expr, then_branch, else_branch, .. } => {
            collect_arraylist_expr(expr, out, seen);
            collect_arraylist_expr(then_branch, out, seen);
            if let Some(e) = else_branch {
                collect_arraylist_expr(e, out, seen);
            }
        }
        _ => {}
    }
}

/// 任务包 #4：从语句收集 ArrayList 元素类型（含无注解局部变量的初值推断）。
fn collect_arraylist_stmt(stmts: &[crate::ast::Stmt], out: &mut Vec<Type>, seen: &mut HashSet<String>) {
    use crate::ast::Stmt;
    for st in stmts {
        match st {
            Stmt::Let { ty, value, .. }
            | Stmt::Var { ty, value, .. }
            | Stmt::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    collect_arraylist_ty(t, out, seen);
                } else if let Some(t) = infer_init_ty(value) {
                    collect_arraylist_ty(&t, out, seen);
                }
                collect_arraylist_expr(value, out, seen);
            }
            Stmt::Expr(e) | Stmt::Return(Some(e)) => collect_arraylist_expr(e, out, seen),
            Stmt::Assign { value, .. } => collect_arraylist_expr(value, out, seen),
            Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
                collect_arraylist_expr(cond, out, seen);
                collect_arraylist_stmt(body, out, seen);
            }
            Stmt::For { iterable, body, .. } => {
                collect_arraylist_expr(iterable, out, seen);
                collect_arraylist_stmt(body, out, seen);
            }
            Stmt::Loop { body } | Stmt::UnsafeBlock { body } => {
                collect_arraylist_stmt(body, out, seen)
            }
            Stmt::WhileLet { expr, body, .. } => {
                collect_arraylist_expr(expr, out, seen);
                collect_arraylist_stmt(body, out, seen);
            }
            Stmt::LocalFunc(f) => {
                for p in &f.params {
                    collect_arraylist_ty(&p.ty, out, seen);
                }
                if let Some(r) = &f.return_type {
                    collect_arraylist_ty(r, out, seen);
                }
                collect_arraylist_stmt(&f.body, out, seen);
            }
            Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
                collect_arraylist_expr(left, out, seen);
                collect_arraylist_expr(right, out, seen);
            }
            _ => {}
        }
    }
}

/// 任务包 #4：扫描整个程序，收集所有 `ArrayList<T>` 的元素类型（去重、保序）。
fn collect_arraylist_elems(program: &Program) -> Vec<Type> {
    let mut out: Vec<Type> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for f in &program.functions {
        for p in &f.params {
            collect_arraylist_ty(&p.ty, &mut out, &mut seen);
        }
        if let Some(r) = &f.return_type {
            collect_arraylist_ty(r, &mut out, &mut seen);
        }
        collect_arraylist_stmt(&f.body, &mut out, &mut seen);
    }
    for c in &program.classes {
        for fld in &c.fields {
            collect_arraylist_ty(&fld.ty, &mut out, &mut seen);
        }
        for init in &c.inits {
            for p in &init.params {
                collect_arraylist_ty(&p.ty, &mut out, &mut seen);
            }
            collect_arraylist_stmt(&init.body, &mut out, &mut seen);
        }
        for m in &c.methods {
            for p in &m.func.params {
                collect_arraylist_ty(&p.ty, &mut out, &mut seen);
            }
            if let Some(r) = &m.func.return_type {
                collect_arraylist_ty(r, &mut out, &mut seen);
            }
            collect_arraylist_stmt(&m.func.body, &mut out, &mut seen);
        }
    }
    for sd in &program.structs {
        for fld in &sd.fields {
            collect_arraylist_ty(&fld.ty, &mut out, &mut seen);
        }
        for init in &sd.inits {
            for p in &init.params {
                collect_arraylist_ty(&p.ty, &mut out, &mut seen);
            }
            collect_arraylist_stmt(&init.body, &mut out, &mut seen);
        }
    }
    for c in &program.constants {
        collect_arraylist_ty(&c.ty, &mut out, &mut seen);
        collect_arraylist_expr(&c.init, &mut out, &mut seen);
    }
    out
}

/// G8c：String API 中「GC 子集未实现或实现有误」的方法名。程序中出现任一即令
/// String 回退线性表示（线性路径与默认路径逐字节一致，保证语义正确）。这也覆盖
/// 接收者静态类型推断失败、绕过 GC 分派 bail 的情形（如 `numStr.toInt64()` 被当作
/// 数值方法处理）。核心子集（toString/isEmpty/contains/startsWith/endsWith/size/
/// 拼接/插值/==/compare）不在表内，benches/gc/strings 仍保持 GC String。
const UNSUPPORTED_STRING_METHODS: &[&str] = &[
    // 阶段 6（6b-3）：`toArray` 从保守名单移除——集合 GC 路径（HashMap/HashSet/
    // ArrayList<String>）已实现；String 自身无 toArray。未实现处由 lowering bail
    // 触发整程序回退（安全网兜底）。
    "indexOf", "lastIndexOf", "replace", "split", "substring",
    "toInt64", "trim", "trimAscii", "trimStart", "trimEnd", "toAsciiLower",
    "toAsciiUpper", "padStart", "padEnd", "count", "lines", "isBlank",
    "compareTo", "join", "runes", "chars", "repeat",
];

fn expr_has_unsupported_string_op(expr: &crate::ast::Expr) -> bool {
    use crate::ast::Expr;
    match expr {
        Expr::MethodCall { object, method, args, named_args, type_args, .. } => {
            if UNSUPPORTED_STRING_METHODS.contains(&method.as_str()) {
                return true;
            }
            let _ = type_args;
            expr_has_unsupported_string_op(object)
                || args.iter().any(expr_has_unsupported_string_op)
                || named_args.iter().any(|(_, e)| expr_has_unsupported_string_op(e))
        }
        Expr::Call { args, named_args, .. } | Expr::ConstructorCall { args, named_args, .. } => {
            args.iter().any(expr_has_unsupported_string_op)
                || named_args.iter().any(|(_, e)| expr_has_unsupported_string_op(e))
        }
        Expr::Binary { left, right, .. } => {
            expr_has_unsupported_string_op(left) || expr_has_unsupported_string_op(right)
        }
        Expr::Unary { expr, .. } | Expr::PostfixIncr(expr) | Expr::PostfixDecr(expr)
        | Expr::PrefixIncr(expr) | Expr::PrefixDecr(expr) | Expr::Field { object: expr, .. }
        | Expr::TupleIndex { object: expr, .. } | Expr::Some(expr) | Expr::Throw(expr) => {
            expr_has_unsupported_string_op(expr)
        }
        Expr::Return(opt) => opt.as_deref().map_or(false, expr_has_unsupported_string_op),
        Expr::Array(es) | Expr::Tuple(es) => es.iter().any(expr_has_unsupported_string_op),
        Expr::Index { array, index } => {
            expr_has_unsupported_string_op(array) || expr_has_unsupported_string_op(index)
        }
        Expr::If { cond, then_branch, else_branch } => {
            expr_has_unsupported_string_op(cond)
                || expr_has_unsupported_string_op(then_branch)
                || else_branch.as_deref().map_or(false, expr_has_unsupported_string_op)
        }
        Expr::Block(stmts, res) => {
            stmts.iter().any(stmt_has_unsupported_string_op)
                || res.as_deref().map_or(false, expr_has_unsupported_string_op)
        }
        Expr::Match { expr, arms } => {
            expr_has_unsupported_string_op(expr)
                || arms.iter().any(|a| expr_has_unsupported_string_op(&a.body))
        }
        _ => false,
    }
}

fn stmt_has_unsupported_string_op(stmt: &crate::ast::Stmt) -> bool {
    use crate::ast::Stmt;
    match stmt {
        Stmt::Let { value, .. } | Stmt::Var { value, .. } | Stmt::Const { value, .. } => {
            expr_has_unsupported_string_op(value)
        }
        Stmt::Expr(e) | Stmt::Return(Some(e)) => expr_has_unsupported_string_op(e),
        Stmt::Assign { value, .. } => expr_has_unsupported_string_op(value),
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            expr_has_unsupported_string_op(cond)
                || body.iter().any(stmt_has_unsupported_string_op)
        }
        Stmt::For { iterable, body, .. } => {
            expr_has_unsupported_string_op(iterable)
                || body.iter().any(stmt_has_unsupported_string_op)
        }
        Stmt::Loop { body } | Stmt::UnsafeBlock { body } => {
            body.iter().any(stmt_has_unsupported_string_op)
        }
        Stmt::WhileLet { expr, body, .. } => {
            expr_has_unsupported_string_op(expr)
                || body.iter().any(stmt_has_unsupported_string_op)
        }
        Stmt::LocalFunc(f) => f.body.iter().any(stmt_has_unsupported_string_op),
        _ => false,
    }
}

fn walk_stmt_types(stmts: &[crate::ast::Stmt], out: &mut HashSet<String>) {
    use crate::ast::Stmt;
    for st in stmts {
        match st {
            Stmt::Let { ty, value, .. }
            | Stmt::Var { ty, value, .. }
            | Stmt::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    mark_unsafe_ty(t, out);
                } else if let Some(t) = infer_init_ty(value) {
                    // G8c：无注解局部变量——按初值语法推断容器类型，确保
                    // `let m = HashMap<Int64, MyClass>()` 中的类被标记回退。
                    mark_unsafe_ty(&t, out);
                }
            }
            Stmt::While { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::For { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body } => walk_stmt_types(body, out),
            Stmt::WhileLet { body, .. } => walk_stmt_types(body, out),
            Stmt::LocalFunc(f) => {
                for p in &f.params {
                    mark_unsafe_ty(&p.ty, out);
                }
                if let Some(r) = &f.return_type {
                    mark_unsafe_ty(r, out);
                }
                walk_stmt_types(&f.body, out);
            }
            _ => {}
        }
    }
}

/// 类型是否在任意深度包含 `String`。
pub fn type_contains_string(ty: &Type) -> bool {
    match ty {
        Type::String => true,
        Type::Array(t) | Type::VArray(t, _) | Type::Slice(t) | Type::Option(t) => {
            type_contains_string(t)
        }
        Type::Struct(_, args) => args.iter().any(type_contains_string),
        Type::Result(a, b) | Type::Map(a, b) => {
            type_contains_string(a) || type_contains_string(b)
        }
        Type::Tuple(ts) => ts.iter().any(type_contains_string),
        Type::Function { params, ret } => {
            if params.iter().any(type_contains_string) {
                return true;
            }
            if let Some(r) = ret.as_ref() {
                if type_contains_string(r) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

/// 裸 `String` 之外、在任意深度包含 String 的类型都属于「线性容器承载 String」
/// （`Array<String>`/`Result<_,String>`/`Option<String>`/tuple/函数签名……）——
/// 其线性布局存 i32，无法承载 GC String ref。裸 `String` 本身可由 ref 表示。
/// 任务包 #4（2.2-2）：`Option<T>` 是否为 GC 可空 ref 形态（T 为 String/类/Any
/// 等 GC ref）。是则 `Option<String>` 不再算「线性容器承载 String」。
fn option_gc_shaped(ty: &Type) -> bool {
    let inner = match ty {
        Type::Option(t) => &**t,
        Type::Struct(n, a) if n == "Option" && a.len() == 1 => &a[0],
        _ => return false,
    };
    arraylist_elem_gc_shaped(inner)
}

/// 任务包 #5：`HashMap<K,V>`/`HashSet<T>` 是否可能以 GC 表示承载 String/类。
/// 静态近似（不解析类表）：键为 String/Struct（类或枚举），值为标量/String/
/// Struct/Option<ref>。实际登记（`reindex_maps`）再按当前映射严格筛选——静态
/// 多放行的场合由 CHIR 安全网（ref 泄漏 → 回退 String/类后重降）兜底。
fn hm_static_shape(k: &Type, v: &Type) -> bool {
    let key_ok = matches!(k, Type::String) || matches!(k, Type::Struct(..));
    let val_ok = is_value_field_ty(v)
        || matches!(v, Type::Unit)
        || matches!(v, Type::String)
        || matches!(v, Type::Struct(..))
        || option_inner(v).map_or(false, |i| {
            matches!(i, Type::String) || matches!(i, Type::Struct(..))
        });
    key_ok && val_ok
}

fn hashset_static_shape(t: &Type) -> bool {
    matches!(t, Type::String) || matches!(t, Type::Struct(..))
}

/// `Type::Map` 或 `Struct("HashMap",[K,V])` 的键值类型。
pub fn hashmap_kv_of(ty: &Type) -> Option<(&Type, &Type)> {
    match ty {
        Type::Map(k, v) => Some((k.as_ref(), v.as_ref())),
        Type::Struct(n, a) if n == "HashMap" && a.len() == 2 => Some((&a[0], &a[1])),
        _ => None,
    }
}

/// `Struct("HashSet",[T])` 的元素类型。
pub fn hashset_elem_of(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Struct(n, a) if n == "HashSet" && a.len() == 1 => Some(&a[0]),
        _ => None,
    }
}

/// 阶段 6（6b-1）：`Array<String>` / `VArray<String, _>`（直接元素为 String）。
/// 兼容类型注解的 `Type::Array` 形态与构造函数推断的 `Struct("Array",[T])` 形态。
fn string_array_shaped(ty: &Type) -> bool {
    matches!(ty, Type::Array(t) | Type::VArray(t, _) if matches!(**t, Type::String))
        || matches!(ty, Type::Struct(n, a)
            if n == "Array" && a.len() == 1 && matches!(a[0], Type::String))
}

fn is_linear_container_of_string(ty: &Type, tuple_arr_ok: bool) -> bool {
    // 阶段 6（6b-1）：`Array<String>` / `VArray<String,_>` 已是 GC array-of-ref
    // （`$GArr$Str`），不再属于「线性容器承载 String」。
    if string_array_shaped(ty) {
        return false;
    }
    // 阶段 15b：`Array<(String,Int64)>` 为 `$GArr$GTuple$Str$I64`（元素是 GC 元组
    // ref），其 String 分量随元组在 GC 堆，不触发整程序 String 回退。
    if tuple_arr_ok && is_str_i64_tuple_array(ty) {
        return false;
    }
    // 不再属于「线性容器承载 String」——否则整程序 String 被回退线性、数组列表
    // 类型无从登记。仅豁免 GC ref 形态元素（标量/其它容器仍按线性判断）。
    if let Type::Struct(n, args) = ty {
        if n == "ArrayList" && args.len() == 1 && arraylist_elem_gc_shaped(&args[0]) {
            return false;
        }
    }
    // 任务包 #5（阶段 4a）：GC 形态的 HashMap/HashSet 键值存于 GC 条目 struct
    // （ref 字段），不再属于「线性容器承载 String」。
    if let Some((k, v)) = hashmap_kv_of(ty) {
        if hm_static_shape(k, v) {
            return false;
        }
    }
    if let Some(t) = hashset_elem_of(ty) {
        if hashset_static_shape(t) {
            return false;
        }
    }
    // 任务包 #4（2.2-2）：`Option<String>` 已是可空 typed ref（None=null），
    // 不再因 String 载荷触发整程序 String 回退。
    if option_gc_shaped(ty) {
        return false;
    }
    // 阶段 14b：单形态 GC 元组原型（env 开启）的 `(String, Int64)` 局部/
    // 参数/返回是 GC struct ref，不触发整程序 String 回退。
    if tuple_proto_env_on() && is_str_i64_tuple(ty) {
        return false;
    }
    !matches!(ty, Type::String)
        && type_contains_string(ty)
        && matches!(
            ty,
            Type::Array(_)
                | Type::VArray(_, _)
                | Type::Slice(_)
                | Type::Option(_)
                | Type::Struct(..)
                | Type::Result(..)
                | Type::Map(..)
                | Type::Tuple(_)
                | Type::Function { .. }
        )
}

/// 任务包 #4（2.1b）：类/struct 字段位置是否必须整程序回退 String。
/// `ArrayList<T_ref>` 字段是 GC struct 的可空 ref 字段（`gc_field_ty`），
/// 不再把 String 拉回线性；其余仍按 [`type_contains_string`] 判断。
fn type_forces_string_fallback(ty: &Type) -> bool {
    // 阶段 6（6b-1）：Array<String> 为 GC array ref，可进入 GC struct 字段/
    // 局部/参数/返回；若落入线性槽（值 struct 字段等），ref 泄漏安全网兜底。
    if string_array_shaped(ty) {
        return false;
    }
    if let Type::Struct(n, args) = ty {
        if n == "ArrayList" && args.len() == 1 && arraylist_elem_gc_shaped(&args[0]) {
            return false;
        }
    }
    // 任务包 #5：GC 形态 HashMap/HashSet 字段（条目 struct ref）豁免。
    if let Some((k, v)) = hashmap_kv_of(ty) {
        if hm_static_shape(k, v) {
            return false;
        }
    }
    if let Some(t) = hashset_elem_of(ty) {
        if hashset_static_shape(t) {
            return false;
        }
    }
    // 任务包 #4（2.2-2）：`Option<String>` 字段/局部是 GC 可空 ref 字段，豁免。
    if option_gc_shaped(ty) {
        return false;
    }
    type_contains_string(ty)
}

/// 扫描一组语句中「局部变量/参数被赋予线性容器承载 String 的类型」。
fn stmts_have_string_container(stmts: &[crate::ast::Stmt], tuple_arr_ok: bool) -> bool {
    use crate::ast::Stmt;
    for st in stmts {
        match st {
            Stmt::Let { ty, value, .. }
            | Stmt::Var { ty, value, .. }
            | Stmt::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    if is_linear_container_of_string(t, tuple_arr_ok) {
                        return true;
                    }
                } else if let Some(t) = infer_init_ty(value) {
                    // G8c：无注解局部变量——`let s = ["a","b"]` / `let sm =
                    // HashMap<String,Int64>()` / `let o = Some("s")` 等推断出
                    // 线性容器承载 String 时触发整程序 String 回退。
                    if is_linear_container_of_string(&t, tuple_arr_ok) {
                        return true;
                    }
                }
            }
            Stmt::While { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::For { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body } => {
                if stmts_have_string_container(body, tuple_arr_ok) {
                    return true;
                }
            }
            Stmt::WhileLet { body, .. } => {
                if stmts_have_string_container(body, tuple_arr_ok) {
                    return true;
                }
            }
            Stmt::LocalFunc(f) => {
                if f.params.iter().any(|p| is_linear_container_of_string(&p.ty, tuple_arr_ok)) {
                    return true;
                }
                if f.return_type
                    .as_ref()
                    .map_or(false, |t| is_linear_container_of_string(t, tuple_arr_ok))
                {
                    return true;
                }
                if stmts_have_string_container(&f.body, tuple_arr_ok) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 阶段 14b：GC 元组原型 env 开关（`CJWASM_GC_TUPLE_PROTO=1`，默认关）。
fn tuple_proto_env_on() -> bool {
    std::env::var("CJWASM_GC_TUPLE_PROTO")
        .map(|v| !matches!(v.as_str(), "0" | "false" | "off"))
        .unwrap_or(false)
}

/// 阶段 14b：目标元组形态 `(String, Int64)`。
fn is_str_i64_tuple(t: &Type) -> bool {    matches!(t, Type::Tuple(ts) if ts.len() == 2
        && matches!(ts[0], Type::String) && matches!(ts[1], Type::Int64))
}

/// 阶段 15b：目标元组的元素级数组 `Array<(String,Int64)>` / `VArray<...,N>`
/// （含解析残留形态 `Struct("Array",[Tuple])`）。不含更深嵌套。
pub fn is_str_i64_tuple_array(t: &Type) -> bool {
    match t {
        Type::Array(x) | Type::VArray(x, _) => is_str_i64_tuple(x),
        Type::Struct(n, a) if n == "Array" && a.len() == 1 => is_str_i64_tuple(&a[0]),
        _ => false,
    }
}

/// 类型是否在任意深度提及目标元组数组（用于登记判定）。
fn ty_mentions_tuple_array(t: &Type) -> bool {
    match t {
        t if is_str_i64_tuple_array(t) => true,
        Type::Tuple(ts) => ts.iter().any(ty_mentions_tuple_array),
        Type::Array(x) | Type::VArray(x, _) | Type::Slice(x) | Type::Option(x) => {
            ty_mentions_tuple_array(x)
        }
        Type::Struct(_, args) => args.iter().any(ty_mentions_tuple_array),
        Type::Result(a, b) | Type::Map(a, b) => {
            ty_mentions_tuple_array(a) || ty_mentions_tuple_array(b)
        }
        Type::Function { params, ret } => {
            params.iter().any(ty_mentions_tuple_array)
                || matches!(&**ret, Some(r) if ty_mentions_tuple_array(r))
        }
        _ => false,
    }
}

fn stmts_mention_tuple_array(stmts: &[crate::ast::Stmt]) -> bool {
    use crate::ast::Stmt;
    for st in stmts {
        match st {
            Stmt::Let { ty, value, .. }
            | Stmt::Var { ty, value, .. }
            | Stmt::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    if ty_mentions_tuple_array(t) {
                        return true;
                    }
                } else if let Some(t) = infer_init_ty(value) {
                    if ty_mentions_tuple_array(&t) {
                        return true;
                    }
                }
            }
            Stmt::While { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body }
            | Stmt::For { body, .. }
            | Stmt::WhileLet { body, .. } => {
                if stmts_mention_tuple_array(body) {
                    return true;
                }
            }
            Stmt::LocalFunc(f) => {
                if f.params.iter().any(|p| ty_mentions_tuple_array(&p.ty))
                    || f.return_type
                        .as_ref()
                        .map_or(false, ty_mentions_tuple_array)
                    || stmts_mention_tuple_array(&f.body)
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 阶段 15b：程序是否使用目标元组的元素级数组（触发 `$GArr$GTuple$Str$I64` 登记）。
pub fn tuple_proto_array_used(program: &Program) -> bool {
    let fns = program.functions.iter().map(|f| {
        (f.params.iter().any(|p| ty_mentions_tuple_array(&p.ty)),
         f.return_type.as_ref().map_or(false, ty_mentions_tuple_array),
         stmts_mention_tuple_array(&f.body))
    });
    if fns.into_iter().any(|(a, b, c)| a || b || c) {
        return true;
    }
    for c in &program.classes {
        if c.fields.iter().any(|fld| ty_mentions_tuple_array(&fld.ty)) {
            return true;
        }
        for init in &c.inits {
            if init.params.iter().any(|p| ty_mentions_tuple_array(&p.ty))
                || stmts_mention_tuple_array(&init.body)
            {
                return true;
            }
        }
        for m in &c.methods {
            if m.func.params.iter().any(|p| ty_mentions_tuple_array(&p.ty))
                || m.func
                    .return_type
                    .as_ref()
                    .map_or(false, ty_mentions_tuple_array)
                || stmts_mention_tuple_array(&m.func.body)
            {
                return true;
            }
        }
    }
    for sd in &program.structs {
        if sd.fields.iter().any(|fld| ty_mentions_tuple_array(&fld.ty))
            || sd
                .primary_ctor_params
                .iter()
                .any(|p| ty_mentions_tuple_array(&p.ty))
        {
            return true;
        }
        for init in &sd.inits {
            if init.params.iter().any(|p| ty_mentions_tuple_array(&p.ty))
                || stmts_mention_tuple_array(&init.body)
            {
                return true;
            }
        }
    }
    for ed in &program.enums {
        for v in &ed.variants {
            if let Some(t) = &v.payload {
                if ty_mentions_tuple_array(t) {
                    return true;
                }
            }
        }
    }
    false
}

/// 阶段 14b：类型是否在任意深度包含目标元组 `(String, Int64)`。
fn ty_mentions_str_i64_tuple(t: &Type) -> bool {
    match t {
        Type::Tuple(ts) => {
            is_str_i64_tuple(t) || ts.iter().any(ty_mentions_str_i64_tuple)
        }
        Type::Array(x) | Type::VArray(x, _) | Type::Slice(x) | Type::Option(x) => {
            ty_mentions_str_i64_tuple(x)
        }
        Type::Struct(_, args) => args.iter().any(ty_mentions_str_i64_tuple),
        Type::Result(a, b) | Type::Map(a, b) => {
            ty_mentions_str_i64_tuple(a) || ty_mentions_str_i64_tuple(b)
        }
        Type::Function { params, ret } => {
            params.iter().any(ty_mentions_str_i64_tuple)
                || matches!(&**ret, Some(r) if ty_mentions_str_i64_tuple(r))
        }
        _ => false,
    }
}

/// 阶段 14b 安全网：值位置（参数/返回/局部）可为裸目标元组；其余位置
/// （字段/容器元素/枚举载荷）当前仍是线性布局，出现目标元组即整体关闭原型。
///
/// 阶段 15b（第一档放宽）：`Array<(String,Int64)>` 元素级数组已迁移为
/// `$GArr$GTuple$Str$I64`（元素为 GC 元组 ref），故数组元素位置不再判 unsafe。
fn tuple_proto_pos_unsafe(t: &Type) -> bool {
    if is_str_i64_tuple(t) || is_str_i64_tuple_array(t) {
        return false;
    }
    ty_mentions_str_i64_tuple(t)
}

fn tuple_proto_stmts_unsafe(stmts: &[crate::ast::Stmt]) -> bool {
    use crate::ast::Stmt;
    for st in stmts {
        match st {
            Stmt::Let { ty, value, .. }
            | Stmt::Var { ty, value, .. }
            | Stmt::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    if tuple_proto_pos_unsafe(t) {
                        return true;
                    }
                } else if let Some(t) = infer_init_ty(value) {
                    if tuple_proto_pos_unsafe(&t) {
                        return true;
                    }
                }
            }
            Stmt::While { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body }
            | Stmt::For { body, .. }
            | Stmt::WhileLet { body, .. } => {
                if tuple_proto_stmts_unsafe(body) {
                    return true;
                }
            }
            Stmt::LocalFunc(f) => {
                if f.params.iter().any(|p| tuple_proto_pos_unsafe(&p.ty)) {
                    return true;
                }
                if f.return_type
                    .as_ref()
                    .map_or(false, tuple_proto_pos_unsafe)
                {
                    return true;
                }
                if tuple_proto_stmts_unsafe(&f.body) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 阶段 14b：程序是否含有与 GC 元组原型不兼容的 `(String, Int64)` 用法。
pub fn tuple_proto_unsafe(program: &Program) -> bool {
    for f in &program.functions {
        if f.params.iter().any(|p| tuple_proto_pos_unsafe(&p.ty)) {
            return true;
        }
        if f.return_type.as_ref().map_or(false, tuple_proto_pos_unsafe) {
            return true;
        }
        if tuple_proto_stmts_unsafe(&f.body) {
            return true;
        }
    }
    for c in &program.classes {
        // 字段/枚举载荷等线性存储位置：任何包含目标元组均不安全。
        if c.fields.iter().any(|fld| ty_mentions_str_i64_tuple(&fld.ty)) {
            return true;
        }
        for init in &c.inits {
            if init.params.iter().any(|p| tuple_proto_pos_unsafe(&p.ty)) {
                return true;
            }
            if tuple_proto_stmts_unsafe(&init.body) {
                return true;
            }
        }
        for m in &c.methods {
            if m.func.params.iter().any(|p| tuple_proto_pos_unsafe(&p.ty)) {
                return true;
            }
            if m.func
                .return_type
                .as_ref()
                .map_or(false, tuple_proto_pos_unsafe)
            {
                return true;
            }
            if tuple_proto_stmts_unsafe(&m.func.body) {
                return true;
            }
        }
    }
    for sd in &program.structs {
        if sd.fields.iter().any(|fld| ty_mentions_str_i64_tuple(&fld.ty)) {
            return true;
        }
        for init in &sd.inits {
            if init.params.iter().any(|p| tuple_proto_pos_unsafe(&p.ty)) {
                return true;
            }
            if tuple_proto_stmts_unsafe(&init.body) {
                return true;
            }
        }
        if sd
            .primary_ctor_params
            .iter()
            .any(|p| tuple_proto_pos_unsafe(&p.ty))
        {
            return true;
        }
    }
    for ed in &program.enums {
        for v in &ed.variants {
            if let Some(p) = &v.payload {
                if ty_mentions_str_i64_tuple(p) {
                    return true;
                }
            }
        }
    }
    false
}

fn tuple_proto_stmts_used(stmts: &[crate::ast::Stmt]) -> bool {
    use crate::ast::Stmt;
    for st in stmts {
        match st {
            Stmt::Let { ty, value, .. }
            | Stmt::Var { ty, value, .. }
            | Stmt::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    if ty_mentions_str_i64_tuple(t) {
                        return true;
                    }
                } else if let Some(t) = infer_init_ty(value) {
                    if ty_mentions_str_i64_tuple(&t) {
                        return true;
                    }
                }
            }
            Stmt::While { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body }
            | Stmt::For { body, .. }
            | Stmt::WhileLet { body, .. } => {
                if tuple_proto_stmts_used(body) {
                    return true;
                }
            }
            Stmt::LocalFunc(f) => {
                if f.params.iter().any(|p| ty_mentions_str_i64_tuple(&p.ty)) {
                    return true;
                }
                if f.return_type
                    .as_ref()
                    .map_or(false, ty_mentions_str_i64_tuple)
                {
                    return true;
                }
                if tuple_proto_stmts_used(&f.body) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 阶段 14b：程序是否实际使用单形态目标元组（值位置）。未使用时连类型都不
/// 登记，保证无关程序（如既有 --gc 示例）字节级不受原型影响。
pub fn tuple_proto_used(program: &Program) -> bool {
    for f in &program.functions {
        if f.params.iter().any(|p| ty_mentions_str_i64_tuple(&p.ty))
            || f.return_type.as_ref().map_or(false, ty_mentions_str_i64_tuple)
            || tuple_proto_stmts_used(&f.body)
        {
            return true;
        }
    }
    for c in &program.classes {
        if c.fields.iter().any(|fld| ty_mentions_str_i64_tuple(&fld.ty)) {
            return true;
        }
        for init in &c.inits {
            if init.params.iter().any(|p| ty_mentions_str_i64_tuple(&p.ty))
                || tuple_proto_stmts_used(&init.body)
            {
                return true;
            }
        }
        for m in &c.methods {
            if m.func.params.iter().any(|p| ty_mentions_str_i64_tuple(&p.ty))
                || m.func
                    .return_type
                    .as_ref()
                    .map_or(false, ty_mentions_str_i64_tuple)
                || tuple_proto_stmts_used(&m.func.body)
            {
                return true;
            }
        }
    }
    for sd in &program.structs {
        if sd.fields.iter().any(|fld| ty_mentions_str_i64_tuple(&fld.ty))
            || sd
                .primary_ctor_params
                .iter()
                .any(|p| ty_mentions_str_i64_tuple(&p.ty))
        {
            return true;
        }
        for init in &sd.inits {
            if init.params.iter().any(|p| ty_mentions_str_i64_tuple(&p.ty))
                || tuple_proto_stmts_used(&init.body)
            {
                return true;
            }
        }
    }
    for ed in &program.enums {
        for v in &ed.variants {
            if let Some(t) = &v.payload {
                if ty_mentions_str_i64_tuple(t) {
                    return true;
                }
            }
        }
    }
    false
}

/// G8b String 安全网：判定当前程序是否必须把 String 保持线性（i32）表示。
///
/// GC String（`(ref null $Str)`）无法进入线性内存。因此只要 String 出现在
/// 线性布局位置——类/结构体字段（含裸 String）、枚举载荷、局部/参数/返回里的
/// 线性容器（`Array<String>`/`Option<String>`/`Result<_,String>`/HashMap…）——
/// 整个程序的 String 回退线性表示（与类安全网同构）。裸 String 的局部/参数/
/// 返回仍可走 GC ref，故只在容器内触发。
pub fn string_must_fallback(program: &Program) -> bool {
    // 阶段 15b：仅当目标元组数组确实会走 GC（env + 使用 + 安全网通过）时，
    // 其 String 分量才不触发整程序 String 回退。
    let tuple_arr_ok = tuple_proto_env_on()
        && tuple_proto_array_used(program)
        && !tuple_proto_unsafe(program);
    // G8c：出现 GC 子集未实现的 String 方法（toArray/indexOf/replace/split/
    // substring/toInt64/trim/…）时整程序回退线性 String —— 线性路径与默认路径
    // 逐字节一致，避免 GC 子集外的静默错误。
    for f in &program.functions {
        if f.body.iter().any(stmt_has_unsupported_string_op) {
            return true;
        }
    }
    for c in &program.classes {
        for init in &c.inits {
            if init.body.iter().any(stmt_has_unsupported_string_op) {
                return true;
            }
        }
        if let Some(init) = &c.init {
            if init.body.iter().any(stmt_has_unsupported_string_op) {
                return true;
            }
        }
        for m in &c.methods {
            if m.func.body.iter().any(stmt_has_unsupported_string_op) {
                return true;
            }
        }
    }
    for sd in &program.structs {
        for init in &sd.inits {
            if init.body.iter().any(stmt_has_unsupported_string_op) {
                return true;
            }
        }
    }
    for ext in &program.extends {
        for m in &ext.methods {
            if m.body.iter().any(stmt_has_unsupported_string_op) {
                return true;
            }
        }
    }
    for c in &program.constants {
        if expr_has_unsupported_string_op(&c.init) {
            return true;
        }
    }
    // 类/结构体字段：类含 String 字段即回退为线性布局，故裸 String 也算不安全。
    // 任务包 #4（2.1b）：`ArrayList<T_ref>` 字段是 GC struct 的可空 ref 字段，豁免。
    for c in &program.classes {
        if c.fields.iter().any(|f| type_forces_string_fallback(&f.ty)) {
            return true;
        }
        for init in &c.inits {
            if init.params.iter().any(|p| is_linear_container_of_string(&p.ty, tuple_arr_ok))
                || stmts_have_string_container(&init.body, tuple_arr_ok)
            {
                return true;
            }
        }
        if let Some(init) = &c.init {
            if init.params.iter().any(|p| is_linear_container_of_string(&p.ty, tuple_arr_ok))
                || stmts_have_string_container(&init.body, tuple_arr_ok)
            {
                return true;
            }
        }
        for m in &c.methods {
            if m.func.params.iter().any(|p| is_linear_container_of_string(&p.ty, tuple_arr_ok)) {
                return true;
            }
            if m.func.return_type.as_ref().map_or(false, |t| is_linear_container_of_string(t, tuple_arr_ok))
                || stmts_have_string_container(&m.func.body, tuple_arr_ok)
            {
                return true;
            }
        }
    }
    for sd in &program.structs {
        if sd.fields.iter().any(|f| type_forces_string_fallback(&f.ty)) {
            return true;
        }
        for init in &sd.inits {
            if init.params.iter().any(|p| is_linear_container_of_string(&p.ty, tuple_arr_ok))
                || stmts_have_string_container(&init.body, tuple_arr_ok)
            {
                return true;
            }
        }
    }
    for e in &program.enums {
        for v in &e.variants {
            if let Some(p) = &v.payload {
                if type_contains_string(p) {
                    return true;
                }
            }
        }
    }
    for f in &program.functions {
        if f.params.iter().any(|p| is_linear_container_of_string(&p.ty, tuple_arr_ok)) {
            return true;
        }
        if f.return_type.as_ref().map_or(false, |t| is_linear_container_of_string(t, tuple_arr_ok))
            || stmts_have_string_container(&f.body, tuple_arr_ok)
        {
            return true;
        }
    }
    for ext in &program.extends {
        for m in &ext.methods {
            if m.params.iter().any(|p| is_linear_container_of_string(&p.ty, tuple_arr_ok)) {
                return true;
            }
            if m.return_type.as_ref().map_or(false, |t| is_linear_container_of_string(t, tuple_arr_ok))
                || stmts_have_string_container(&m.body, tuple_arr_ok)
            {
                return true;
            }
        }
    }
    for c in &program.constants {
        // 顶层常量若承载 String（尤其 Array<String>/HashMap<String,…>），线性存储不安全。
        if type_contains_string(&c.ty) {
            return true;
        }
    }
    false
}
/// 与 `monomorph::type_mangle_suffix` 对齐的类型后缀（用于把泛型实参类型
/// 还原为单态化后的类名，如 `Stack<Int64>` → `Stack$Int64`）。
pub fn type_mangle_suffix(ty: &Type) -> String {
    match ty {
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
        Type::Rune => "Rune".into(),
        Type::Bool => "Bool".into(),
        Type::Unit => "Unit".into(),
        Type::Nothing => "Nothing".into(),
        Type::String => "String".into(),
        Type::Struct(n, args) if args.is_empty() => n.clone(),
        Type::Struct(n, args) => format!(
            "{}_{}",
            n,
            args.iter().map(type_mangle_suffix).collect::<Vec<_>>().join("_")
        ),
        Type::Array(t) => format!("Array_{}", type_mangle_suffix(t)),
        Type::Option(t) => format!("Option_{}", type_mangle_suffix(t)),
        _ => "Any".into(),
    }
}

/// 阶段 12a（itable O(1) 派发结构基座）：从程序接口声明派生**确定性的**
/// 接口方法全局槽映射。键 = `"<iface>.<method>$<arity>"`，值 = 全局槽索引。
///
/// 排序口径：按 `(接口名, 方法名, arity)` 字典序聚合后顺序编号，使：
/// - 同一接口的全部实现类共享同一槽布局（后续 funcref 方法表按槽排列）；
/// - 同一程序多次编译得到完全相同的槽位（确定性，供增量/缓存与 bench 复现）；
/// - 不同接口的同名方法获得不同槽（方法签名可能不同）。
///
/// 仅登记接口**直接声明**的方法（含 prop 脱糖访问器、含默认方法体）；父接口
/// 继承链的方法由调用方按需沿 `parents` 解析，此处不展开（避免与实现侧
/// `resolve_class_method` 的继承搜索口径分叉）。
pub fn derive_iface_method_slots(program: &Program) -> HashMap<String, u32> {
    let mut keys: Vec<(String, String, usize)> = Vec::new();
    for iface in &program.interfaces {
        for m in &iface.methods {
            keys.push((iface.name.clone(), m.name.clone(), m.params.len()));
        }
    }
    assign_iface_slots(&keys)
}

/// 阶段 12a：把 `(接口名, 方法名, arity)` 键集确定性分配为全局槽索引（纯函数，
/// 便于单元测试）。按字典序排序 + 去重后顺序编号，返回 `key → slot` 映射。
pub(crate) fn assign_iface_slots(keys: &[(String, String, usize)]) -> HashMap<String, u32> {
    let mut keys: Vec<&(String, String, usize)> = keys.iter().collect();
    keys.sort();
    keys.dedup();
    let mut out = HashMap::with_capacity(keys.len());
    for (idx, (iface, method, arity)) in keys.into_iter().enumerate() {
        out.insert(format!("{}.{}${}", iface, method, arity), idx as u32);
    }
    out
}

impl GcTypeMap {
    /// 按 `--gc` 开关与类定义构建映射。未开启 `--gc` 时返回空表。
    pub fn build(program: &Program) -> Self {
        let enabled = gc_mode();
        let mut unsafe_names: HashSet<String> = HashSet::new();
        // 函数参数/返回值
        for f in &program.functions {
            for p in &f.params {
                mark_unsafe_ty(&p.ty, &mut unsafe_names);
            }
            if let Some(r) = &f.return_type {
                mark_unsafe_ty(r, &mut unsafe_names);
            }
            walk_stmt_types(&f.body, &mut unsafe_names);
        }
        // 类/结构体字段与构造函数参数
        for c in &program.classes {
            for fld in &c.fields {
                mark_unsafe_ty(&fld.ty, &mut unsafe_names);
            }
            for init in &c.inits {
                for p in &init.params {
                    mark_unsafe_ty(&p.ty, &mut unsafe_names);
                }
                walk_stmt_types(&init.body, &mut unsafe_names);
            }
            for m in &c.methods {
                for p in &m.func.params {
                    mark_unsafe_ty(&p.ty, &mut unsafe_names);
                }
                if let Some(r) = &m.func.return_type {
                    mark_unsafe_ty(r, &mut unsafe_names);
                }
                walk_stmt_types(&m.func.body, &mut unsafe_names);
            }
        }
        for sd in &program.structs {
            for fld in &sd.fields {
                mark_unsafe_ty(&fld.ty, &mut unsafe_names);
            }
            for init in &sd.inits {
                for p in &init.params {
                    mark_unsafe_ty(&p.ty, &mut unsafe_names);
                }
                walk_stmt_types(&init.body, &mut unsafe_names);
            }
        }
        Self::debug_sets(&program.classes, &unsafe_names);
        // G8b：String 安全网——String 落入线性布局时整程序回退线性 String。
        let string_gc = !string_must_fallback(program);
        // §pkg3(a) 安全网：值语义 struct（线性布局、字段为线性 i32 槽）无法承载
        // GC ref。若某值 struct 的字段为 `Any`（GC 盒 ref）→ 整程序 Any 盒回退线性；
        // 若为裸类引用 → 把该类排除出 GC（保持线性指针，修复 ref→i32 非法 wasm）。
        // 仅含类（无值 struct Any 字段）的程序仍让类 Any 字段走 anyref（item(a)）。
        let mut allow_any_box = true;
        for sd in &program.structs {
            for fld in &sd.fields {
                if matches!(&fld.ty, Type::Struct(n, a) if n == "Any" && a.is_empty()) {
                    allow_any_box = false;
                }
                if let Type::Struct(n, _) = &fld.ty {
                    if n != "Any" && n != "Option" && n != "Array" {
                        unsafe_names.insert(n.clone());
                    }
                }
            }
        }
        if std::env::var("CJWASM_GC_DEBUG").is_ok() {
            eprintln!("[gc] string_gc={}", string_gc);
        }
        // 同步 #14（w85b）：接口实现类必须保持线性。解析器把 `class S <: I`
        // 的首个超类型记入 extends（而非 implements），故 `cd.implements`
        // 为空会让 gc.rs 误把 S 迁移到 GC ref；而接口值整体仍走线性 i32
        // （PLAN 决策 b），接口默认方法体内的隐式 this 派发会把线性 this
        // 传给 `S.size`（期望 (ref $S)）→ 非法 wasm。此处把「extends 指向
        // 接口」的类补入 unsafe_names，与 implements 非空的类同等待遇。
        //
        // 阶段 7b：`CJWASM_GC_IFACE_PROTO=1` 时放开该排除——接口静态类型改走
        // `(ref null $GObject)`，实现类可进入 GC 候选（单实现原型）。
        //
        // 阶段 9a：未设 env 时**自动开启**（整程序接口实现类全 GC 候选才真正生效），
        // env 仍可强制开/关：
        //   - CJWASM_GC_IFACE_PROTO=0|false|off → 强制关（退回全线性接口表示）；
        //   - 其他值（1/true/…）→ 强制开（与既有 is_ok 语义一致）；
        //   - 未设置 → 自动：程序含接口、存在「extends 指向接口」的实现类、且不存在
        //     经 implements 多超类型引入接口的实现类（后者无法进入 GC 候选，与 ref
        //     槽混用会致非法 wasm）。下方 7c 安全网再收紧为「全部 extends 实现类均为
        //     GC 候选」才真正生效，否则整体退回线性。
        // 阶段 9c（强制线性安全网）：struct / 枚举实现接口者无法进入 GC struct
        // （值类型 / 无 RTTI 头）。若同程序另有 class 实现同一接口并走 GC ref 槽，
        // 二者混用 → 非法 wasm（实测 `expected (ref null $type), found i32`）。故只要
        // 存在任何 struct/枚举实现接口，即关闭原型走全线性（struct/枚举实现者在强制
        // 线性下已实测输出正确）。
        let iface_set: HashSet<&str> =
            program.interfaces.iter().map(|i| i.name.as_str()).collect();
        let impl_via_constraint = |name: &str, cons: &[crate::ast::TypeConstraint]| {
            cons.iter().any(|c| {
                c.param == name && c.bounds.iter().any(|b| iface_set.contains(b.as_str()))
            })
        };
        let struct_enum_impl_iface = program
            .structs
            .iter()
            .any(|sd| impl_via_constraint(&sd.name, &sd.constraints))
            || program
                .enums
                .iter()
                .any(|ed| impl_via_constraint(&ed.name, &ed.constraints));
        let proto_iface = match std::env::var("CJWASM_GC_IFACE_PROTO").ok().as_deref() {
            Some("0") | Some("false") | Some("off") => false,
            Some(_) => true,
            None => {
                let ifaces: HashSet<&str> =
                    program.interfaces.iter().map(|i| i.name.as_str()).collect();
                let any_extends_impl = program.classes.iter().any(|c| {
                    c.extends
                        .as_deref()
                        .map(|p| ifaces.contains(p))
                        .unwrap_or(false)
                });
                let any_multi_impl = program.classes.iter().any(|c| {
                    c.implements.iter().any(|p| ifaces.contains(p.as_str()))
                });
                // 保守排除：接口含默认方法体（default_body）时，GC 原型下默认方法的
                // 隐式 this 派发尚未支持（oop_containers_2 实测产生非法 wasm）。此类
                // 程序不自动开启（env 仍可强制开）。
                let has_default_method_iface = program
                    .interfaces
                    .iter()
                    .any(|i| i.methods.iter().any(|m| m.default_body.is_some()));
                any_extends_impl && !any_multi_impl && !has_default_method_iface
                    && !struct_enum_impl_iface
            }
        };
        if std::env::var("CJWASM_GC_DEBUG").is_ok() {
            eprintln!("[gc] proto_iface={}", proto_iface);
        }
        // 阶段 16a：原型开启且存在 struct/枚举实现者时，为每个实现者登记一个
        // 装箱 GC struct（阶段 9 方案 A）。自动开启仍保持保守（struct 实现者不
        // 触发 proto）；env 强制 proto 时经装箱使混合实现者程序合法。
        let mut boxed_impls: Vec<String> = Vec::new();
        if proto_iface && enabled {
            for sd in &program.structs {
                if impl_via_constraint(&sd.name, &sd.constraints) {
                    boxed_impls.push(sd.name.clone());
                }
            }
            for ed in &program.enums {
                if impl_via_constraint(&ed.name, &ed.constraints) {
                    boxed_impls.push(ed.name.clone());
                }
            }
            boxed_impls.sort();
            boxed_impls.dedup();
        }
        {
            let iface_names: HashSet<&str> =
                program.interfaces.iter().map(|i| i.name.as_str()).collect();
            for c in &program.classes {
                if let Some(p) = &c.extends {
                    if iface_names.contains(p.as_str()) && !proto_iface {
                        unsafe_names.insert(c.name.clone());
                    }
                }
            }
        }
        // 任务包 #4（2.1a）：扫描程序中的 `ArrayList<T>` 元素类型，供类型段登记。
        // 任务包 #5：同一次遍历顺带收集 HashMap/HashSet 族。
        let (hashmap_pairs, hashset_elems) = collect_map_elems(program);
        let arraylist_elems = collect_arraylist_elems(program);
        let iface_names: HashSet<String> =
            program.interfaces.iter().map(|i| i.name.clone()).collect();
        let mut map = Self::build_from_classes_with(
            &program.classes,
            enabled,
            &unsafe_names,
            string_gc,
            allow_any_box,
            &iface_names,
            proto_iface && enabled,
            arraylist_elems,
            hashmap_pairs,
            hashset_elems,
            boxed_impls,
        );
        // 阶段 7c 安全网：接口 GC 原型要求「整程序全部接口实现类均为 GC 候选」，
        // 否则 GC ref 与线性指针会在接口静态槽中混用 → 非法 wasm。若存在任何
        // extends 指向接口却未进入 GC struct 的实现类，则整体关闭原型并把已进入
        // GC 的同类实现类一并排除（退回全线性接口表示）。
        if map.proto_iface {
            let iface: HashSet<String> =
                program.interfaces.iter().map(|i| i.name.clone()).collect();
            // 阶段 24a：接口实现者有两条语法路径——`class C <: I`（首超类型记入
            // `extends`）与 `class C <: Base & I`（接口记入 `implements`）。后者因
            // `cd.implements` 非空在 GC 候选中被整体排除（保持线性），若此处漏检，
            // 强制 proto 下会把线性实现类的指针存入 `(ref null $GObject)` 接口槽 →
            // 非法 wasm（`expected ref, found i32`，b92_a2_grandparent_iface）。
            // 安全网口径统一为「extends 或 implements 指向接口」。
            let implements_iface = |c: &crate::ast::ClassDef| {
                c.extends
                    .as_deref()
                    .map(|p| iface.contains(p))
                    .unwrap_or(false)
                    || c.implements.iter().any(|p| iface.contains(p.as_str()))
            };
            let bad: HashSet<String> = program
                .classes
                .iter()
                .filter(|c| implements_iface(c) && !map.structs.contains_key(&c.name))
                .map(|c| c.name.clone())
                .collect();
            // 阶段 16a：struct/枚举实现者不再触发整体回退——送达 proto 时其值经
            // 装箱 GC struct（$IBox$<T>）进入接口槽，与 class 实现者的 ref 同域。
            if !bad.is_empty() {
                // 连同已进 GC 的实现类一起排除，保证全线性一致。
                let mut all_impl: HashSet<String> = program
                    .classes
                    .iter()
                    .filter(|c| implements_iface(c))
                    .map(|c| c.name.clone())
                    .collect();
                all_impl.extend(bad);
                map.proto_iface = false;
                map.iface_names.clear();
                map.exclude(&all_impl);
            }
        }
        // 阶段 14b：GC 元组原型（单形态 `(String, Int64)`）开关（env 默认关）。
        // 安全网：目标元组出现在字段/容器/枚举载荷等线性承载位置时整体关闭。
        let tuple_env_on = tuple_proto_env_on();
        map.tuple_proto = map.enabled
            && map.string_type_index.is_some()
            && tuple_env_on
            && tuple_proto_used(program)
            && !tuple_proto_unsafe(program);
        // 阶段 15b：元素级数组登记判定（仅当程序实际使用 `Array<(String,Int64)>`）。
        map.tuple_array_used = map.tuple_proto && tuple_proto_array_used(program);
        if std::env::var("CJWASM_GC_DEBUG").is_ok() {
            eprintln!(
                "[gc] tuple_proto={} enabled={} string={} env={} unsafe={}",
                map.tuple_proto,
                map.enabled,
                map.string_type_index.is_some(),
                tuple_env_on,
                tuple_proto_unsafe(program)
            );
        }
        // 重排尾部（含元组类型登记）。
        map.reindex_arraylists();
        // 阶段 12a（结构基座）：登记接口方法全局槽映射（确定性、排序稳定）。
        // 仅当 GC 启用时才有意义；默认路径恒为空（enabled=false 已提前返回）。
        map.iface_method_slots = derive_iface_method_slots(program);
        map.iface_slot_count = map
            .iface_method_slots
            .values()
            .copied()
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        // 阶段 13a/14a：按槽索引填充槽定义与统一签名（O(1) 派发 thunk 合成所需）。
        let n = map.iface_slot_count as usize;
        let mut defs = vec![(String::new(), String::new(), 0usize); n];
        let mut sigs: Vec<Option<IfaceSlotSig>> = vec![None; n];
        for iface in &program.interfaces {
            for m in &iface.methods {
                let key = format!("{}.{}${}", iface.name, m.name, m.params.len());
                if let Some(&slot) = map.iface_method_slots.get(&key) {
                    let si = slot as usize;
                    if si >= n {
                        continue;
                    }
                    defs[si] = (iface.name.clone(), m.name.clone(), m.params.len());
                    // 阶段 14a：签名按接口声明侧计算并归一化核心类型残留形态
                    // （Struct("String") 等），与实现方法签名在 wasm 表示上对齐，
                    // 从而放开引用返回与带参方法的 O(1) 派发。
                    let params: Vec<ValType> = m
                        .params
                        .iter()
                        .map(|p| map.gc_wasm_ty(&normalize_iface_ast_ty(&p.ty)))
                        .collect();
                    let ret = match &m.return_type {
                        Some(Type::Unit) | Some(Type::Nothing) | None => None,
                        Some(t) => Some(map.gc_wasm_ty(&normalize_iface_ast_ty(t))),
                    };
                    if std::env::var("CJWASM_ITABLE_DEBUG").is_ok() {
                        eprintln!(
                            "[itable] slotdef {} {}.{} params={:?} ret_decl={:?} sig={:?}",
                            si,
                            iface.name,
                            m.name,
                            m.params.iter().map(|p| (&p.ty, map.gc_wasm_ty(&normalize_iface_ast_ty(&p.ty)))).collect::<Vec<_>>(),
                            m.return_type,
                            (&params, ret)
                        );
                    }
                    sigs[si] = Some(IfaceSlotSig { params, ret });
                }
            }
        }
        map.iface_slot_defs = defs;
        map.iface_slot_sig = sigs;
        map
    }

    /// 阶段 12a：查询 `(接口名, 方法名, 参数个数)` 对应的全局 itable 槽。
    /// 返回 None 表示该接口方法未登记（默认路径下恒为 None）。
    pub fn iface_method_slot(&self, iface: &str, method: &str, arity: usize) -> Option<u32> {
        self.iface_method_slots
            .get(&format!("{}.{}${}", iface, method, arity))
            .copied()
    }

    /// 任务包 #4：显式指定 GC 子集开关构建映射（测试/工具用，绕过安全网判断）。
    /// `string_gc` / `allow_any_box` 强制 String / Any 盒的 GC 表示。
    pub fn build_with(
        program: &Program,
        enabled: bool,
        string_gc: bool,
        allow_any_box: bool,
    ) -> Self {
        let (hashmap_pairs, hashset_elems) = collect_map_elems(program);
        let arraylist_elems = collect_arraylist_elems(program);
        Self::build_from_classes_with(
            &program.classes,
            enabled,
            &HashSet::new(),
            string_gc,
            allow_any_box,
            &HashSet::new(),
            false,
            arraylist_elems,
            hashmap_pairs,
            hashset_elems,
            Vec::new(),
        )
    }

    /// 调试：打印候选/不安全集合（`CJWASM_GC_DEBUG=1`）。
    pub fn debug_sets(classes: &[ClassDef], unsafe_names: &HashSet<String>) {
        if std::env::var("CJWASM_GC_DEBUG").is_ok() {
            eprintln!(
                "[gc] unsafe={:?} classes={:?}",
                unsafe_names,
                classes.iter().map(|c| &c.name).collect::<Vec<_>>()
            );
            for c in classes {
                for f in &c.fields {
                    eprintln!("[gc]   {}.{}: {:?}", c.name, f.name, f.ty);
                }
            }
        }
    }

    /// 从类定义构建映射（不做容器分析；仅供测试/无 unsafe 信息时使用）。
    pub fn build_from_classes(classes: &[ClassDef], enabled: bool) -> Self {
        Self::build_from_classes_with(
            classes, enabled, &HashSet::new(), true, true, &HashSet::new(), false,
            Vec::new(), Vec::new(), Vec::new(), Vec::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_from_classes_with(
        classes: &[ClassDef],
        enabled: bool,
        unsafe_names: &HashSet<String>,
        string_gc: bool,
        allow_any_box: bool,
        iface_names: &HashSet<String>,
        proto_iface: bool,
        arraylist_elems: Vec<Type>,
        hashmap_pairs: Vec<(Type, Type)>,
        hashset_elems: Vec<Type>,
        boxed_impls: Vec<String>,
    ) -> Self {
        let mut map = GcTypeMap {
            enabled,
            structs: HashMap::new(),
            arrays: HashMap::new(),
            string_type_index: None,
            string_array_type_index: None,
            any_box_type_index: None,
            any_array_type_index: None,
            arraylists: HashMap::new(),
            ref_array_type_index: None,
            arraylist_elems,
            fallback_arraylist_elems: HashSet::new(),
            hashmap_pairs,
            hashset_elems,
            hashmaps: HashMap::new(),
            hashsets: HashMap::new(),
            hash_ref_array_type_index: None,
            object_type_index: None,
            iface_names: iface_names.clone(),
            proto_iface,
            iface_array_type_index: None,
            struct_boxes: HashMap::new(),
            tuple_proto: false,
            str_i64_tuple_type_index: None,
            str_i64_tuple_array_type_index: None,
            tuple_array_used: false,
            iface_method_slots: HashMap::new(),
            iface_slot_count: 0,
            iface_slot_defs: Vec::new(),
            iface_slot_sig: Vec::new(),
            gc_type_count: 0,
        };
        if !enabled {
            return map;
        }
        // 阶段 7a：公共根 `$GObject` 占用 rec group 首索引 GC_TYPE_BASE；class struct
        // 起点顺延 1。object_type_index 固定为首索引（supertype 必须先于 subtype）。
        map.object_type_index = Some(GC_TYPE_BASE);
        // 有子类的类不可迁移（继承留待 G5）
        let mut has_children: HashSet<String> = HashSet::new();
        for cd in classes {
            if let Some(ref parent) = cd.extends {
                has_children.insert(parent.clone());
            }
        }
        // G6（继承）：以继承树为单位判定可迁移性。一个类只有在其整条继承链
        // 都可 GC 表示时才迁移——否则子类 struct 无法声明 supertype，或父类
        // ref 与子类 i32 指针混用。接口（implements 非空）仍整体排除（决策 b）。
        let mut by_name: HashMap<&str, &ClassDef> = HashMap::new();
        for cd in classes {
            by_name.insert(cd.name.as_str(), cd);
        }
        fn root_of<'a>(name: &'a str, by_name: &HashMap<&str, &'a ClassDef>) -> &'a str {
            let mut cur = name;
            let mut guard = 0;
            while let Some(cd) = by_name.get(cur) {
                match cd.extends.as_deref() {
                    Some(p) if by_name.contains_key(p) && guard < 64 => {
                        cur = p;
                        guard += 1;
                    }
                    _ => break,
                }
            }
            cur
        }
        // 任务包 #4 阶段 3：泛型单态化实例（名含 `$`）的字段「前置」可 GC 判定。
        // 仅排除仍残留类型参数的字段；真正是否可迁移由下方定点 `field_ok` 决定。
        // 这样 `Box$Any`（Any 字段 → `$AnyBox` ref）可进入候选，而模板 `Box`
        // 因 `cd.type_params` 非空仍被排除。
        fn mono_field_pre_ok(ty: &Type) -> bool {
            match ty {
                Type::TypeParam(_) => false,
                Type::Array(t) | Type::VArray(t, _) | Type::Slice(t) | Type::Option(t) => {
                    mono_field_pre_ok(t)
                }
                Type::Struct(_, args) => args.iter().all(mono_field_pre_ok),
                Type::Result(a, b) | Type::Map(a, b) => mono_field_pre_ok(a) && mono_field_pre_ok(b),
                Type::Tuple(ts) => ts.iter().all(mono_field_pre_ok),
                _ => true,
            }
        }
        // 任务包 #4 阶段 3：字段类型是否在任意深度提及 `Any`。
        fn ty_mentions_any(ty: &Type) -> bool {
            match ty {
                Type::Struct(n, a) => (n == "Any" && a.is_empty()) || a.iter().any(ty_mentions_any),
                Type::Array(t) | Type::VArray(t, _) | Type::Slice(t) | Type::Option(t) => {
                    ty_mentions_any(t)
                }
                Type::Result(a, b) | Type::Map(a, b) => ty_mentions_any(a) || ty_mentions_any(b),
                Type::Tuple(ts) => ts.iter().any(ty_mentions_any),
                _ => false,
            }
        }
        // 每棵树的基础资格：全部成员非泛型、非接口实现、未出现在线性容器中。
        let mut group_ok: HashMap<String, bool> = HashMap::new();
        for cd in classes {
            let root = root_of(&cd.name, &by_name).to_string();
            // 异常类整体排除：异常对象经模块级线性 i32 槽 `__exc_val` 传递
            // （throw 写入、catch 读出），GC ref 无法存入线性槽（PLAN 红线 R2）。
            // 故以 `Exception` 为根的整棵继承树（含合成基类及用户子类）一律
            // 保留线性表示 —— 安全网 exclude 的一种前置强制形式。
            let ok = cd.implements.is_empty()
                && cd.type_params.is_empty()
                // G8c：泛型单态化产物（如 `Box$Int64`/`Stack$Int64`）默认不迁移——
                // 其字段/方法布局常与泛型特化路径耦合，迁移后可能产生非法 wasm
                // （generic_advanced 的 i64.extend_i32_s 类型错）。任务包 #4 阶段 3：
                // **仅**放行字段全 GC 可表示且含 `Any` 字段的实例（如 `Box$Any`，
                // Any → `$AnyBox` ref），使裸 Any 不再误触发整程序 disable_any_box。
                // 纯值字段实例（Box$Int64 等）仍保持线性（避免上述 wasm 类型错）。
                && (!cd.name.contains('$')
                    || (allow_any_box
                        && cd.fields.iter().all(|f| mono_field_pre_ok(&f.ty))
                        && cd.fields.iter().any(|f| ty_mentions_any(&f.ty))))
                && !unsafe_names.contains(&cd.name)
                && root != "Exception";
            let entry = group_ok.entry(root).or_insert(true);
            *entry = *entry && ok;
        }
        // 定点：字段全部可 GC 表示的树才保留。自引用/互引用（Option<Self>、
        // Self 字段）因候选取自名字集合而天然支持。
        fn field_ok(
            ty: &Type,
            candidates: &HashSet<String>,
            iface: &HashSet<String>,
            proto: bool,
        ) -> bool {
            if is_value_field_ty(ty) {
                return true;
            }
            // 阶段 7c（接口 GC 原型）：接口类型字段存 `(ref null $GObject)`，
            // 可 GC（实现类须同为 GC 候选；env 原型下成立）。
            if proto {
                if let Type::Struct(n, a) = ty {
                    if a.is_empty() && iface.contains(n) {
                        return true;
                    }
                }
            }
            // §pkg3(a)：字段声明类型 `Any` → anyref（GC `$AnyBox` 可空 ref）。
            // `Any` 盒恒注册，故含 Any 字段的类/结构体可进入 GC 候选；字段读写经
            // struct.get/set（anyref 槽）完成，`Any as/is T` 在盒 ref 上判型。
            if matches!(ty, Type::Struct(n, a) if n == "Any" && a.is_empty()) {
                return true;
            }
            // 先判 Option（类型注解解析出的 `Struct("Option",[T])` 也走这里）
            if let Some(inner) = option_inner(ty) {
                return field_ok(inner, candidates, iface, proto);
            }
            // 任务包 #4（2.2-4）：`ArrayList<T_ref>` 字段是 GC struct 的可空 ref
            // 字段（`gc_field_ty`），与 `Option<ref>`/`Array<ref>` 同构——不应因
            // 其字段把整类排除出 GC 候选（否则类退回线性后字段写 ref 触发
            // ArrayList/item 载荷族回退）。
            if let Type::Struct(n, a) = ty {
                if n == "ArrayList" && a.len() == 1 && arraylist_elem_gc_shaped(&a[0]) {
                    return true;
                }
            }
            // 任务包 #5：GC 形态的 HashMap/HashSet 字段是 GC struct 可空 ref 字段。
            if let Some((k, v)) = hashmap_kv_of(ty) {
                let key_ok = matches!(k, Type::String) || field_ok(k, candidates, iface, proto);
                let val_ok = is_value_field_ty(v)
                    || matches!(v, Type::Unit | Type::String)
                    || field_ok(v, candidates, iface, proto)
                    || option_inner(v).map_or(false, |i| {
                        matches!(i, Type::String) || field_ok(i, candidates, iface, proto)
                    });
                if key_ok && val_ok {
                    return true;
                }
            }
            if let Some(t) = hashset_elem_of(ty) {
                if matches!(t, Type::String) || field_ok(t, candidates, iface, proto) {
                    return true;
                }
            }
            // 阶段 6（6b-1）：`Array<String>` 字段 = `(ref null $GArr$Str)` 槽。
            if string_array_shaped(ty) {
                return true;
            }
            match ty {
                Type::Struct(name, _) => candidates.contains(name),
                Type::Array(inner) | Type::VArray(inner, _) if GC4_ARRAYS => {
                    matches!(inner.as_ref(), Type::Struct(_, _)) && field_ok(inner, candidates, iface, proto)
                }
                _ => false,
            }
        }
        loop {
            let mut candidates: HashSet<String> = HashSet::new();
            for cd in classes {
                let root = root_of(&cd.name, &by_name).to_string();
                if group_ok.get(&root).copied().unwrap_or(false) {
                    candidates.insert(cd.name.clone());
                }
            }
            let mut bad_groups: Vec<String> = Vec::new();
            for cd in classes {
                let root = root_of(&cd.name, &by_name).to_string();
                if !group_ok.get(&root).copied().unwrap_or(false) {
                    continue;
                }
                // w88b：成员变量参数合成字段与显式字段一起参与 GC 表示判定。
                let member_ok = class_member_param_fields(cd)
                    .iter()
                    .all(|(_, ty)| field_ok(ty, &candidates, iface_names, proto_iface));
                if !member_ok || !cd.fields.iter().all(|f| field_ok(&f.ty, &candidates, iface_names, proto_iface)) {
                    bad_groups.push(root);
                }
            }
            if bad_groups.is_empty() {
                break;
            }
            for g in bad_groups {
                group_ok.insert(g, false);
            }
        }
        let mut candidates: HashSet<String> = HashSet::new();
        for cd in classes {
            let root = root_of(&cd.name, &by_name).to_string();
            if group_ok.get(&root).copied().unwrap_or(false) {
                candidates.insert(cd.name.clone());
            }
        }
        // 类型索引：父类必须先于子类（subtype 引用父索引）。按声明序多趟
        // 拓扑排序，保证确定性。
        let mut order: Vec<String> = Vec::new();
        let mut assigned: HashSet<String> = HashSet::new();
        for _ in 0..classes.len() {
            for cd in classes {
                if !candidates.contains(&cd.name) || assigned.contains(&cd.name) {
                    continue;
                }
                match cd.extends.as_deref() {
                    Some(p) if candidates.contains(p) && !assigned.contains(p) => {}
                    _ => {
                        order.push(cd.name.clone());
                        assigned.insert(cd.name.clone());
                    }
                }
            }
            if order.len() == candidates.len() {
                break;
            }
        }
        // 不可达（继承环）：放弃整批，保持线性路径。
        if order.len() != candidates.len() {
            return map;
        }
        // 递归构建展平布局（父类字段在前，首项为 vtable 伪字段）。
        fn build_layout_rec(
            name: &str,
            by_name: &HashMap<&str, &ClassDef>,
            has_children: &HashSet<String>,
            iface: &HashSet<String>,
            proto: bool,
            cache: &mut HashMap<String, (Vec<GcField>, u32)>,
        ) -> Option<(Vec<GcField>, u32)> {
            if let Some(v) = cache.get(name) {
                return Some(v.clone());
            }
            let cd = by_name.get(name)?;
            // w66b：线性路径已对「所有」类实例统一在对象头 offset 0 存放 RTTI
            // （needs_vtable=true）。GC struct 的布局偏移须与线性路径同序——
            // 否则叶子类（无 extends/子类）线性字段偏移为 4+，而 GC struct 无
            // vtable 头、字段偏移为 0，gc_field_ops 按 offset 匹配失败会回退到
            // 线性 i32 指针路径（对 ref 接收者产生非法 wasm）。故无条件加头。
            let has_vtable = true;
            let mut fields: Vec<GcField> = Vec::new();
            let mut offset = 0u32;
            if has_vtable {
                fields.push(GcField {
                    name: "$vtable".to_string(),
                    offset: 0,
                    ty: Type::Int32,
                    storage_override: None,
                });
                offset = 4;
            }
            if let Some(parent) = cd.extends.as_deref() {
                if by_name.contains_key(parent) {
                    let (pf, pend) = build_layout_rec(parent, by_name, has_children, iface, proto, cache)?;
                    for f in pf {
                        if f.offset == 0 && f.name == "$vtable" {
                            continue; // 子类头已在上面加入
                        }
                        fields.push(f);
                    }
                    // 与 lower.rs 的 build_class_fields 一致：父布局末尾即父字段结束
                    offset = pend.max(offset);
                } else if proto && iface.contains(parent) {
                    // 阶段 7b：extends 指向接口（非类）时按根类处理（不递归父布局；
                    // 接口不是 class struct，字段由对象自身声明）。
                } else {
                    // 父既非候选类也非接口（异常路径）：维持原行为，放弃登记。
                    return None;
                }
            }
            for f in &cd.fields {
                if fields.iter().any(|x| x.name == f.name) {
                    continue;
                }
                fields.push(GcField {
                    name: f.name.clone(),
                    offset,
                    ty: f.ty.clone(),
                    storage_override: None,
                });
                offset += f.ty.size();
            }
            // w88b：成员变量参数（隐式字段）与 lower.rs 的 build_class_fields 同序。
            for (name, ty) in class_member_param_fields(cd) {
                if fields.iter().any(|x| x.name == name) {
                    continue;
                }
                fields.push(GcField {
                    name: name.clone(),
                    offset,
                    ty: ty.clone(),
                    storage_override: None,
                });
                offset += ty.size();
            }
            let out = (fields, offset);
            cache.insert(name.to_string(), out.clone());
            Some(out)
        }
        let mut layout_cache: HashMap<String, (Vec<GcField>, u32)> = HashMap::new();
        // 阶段 7a：GC_TYPE_BASE 已被公共根 `$GObject` 占用，class struct 从 +1 起。
        let mut next_index = GC_TYPE_BASE + 1;
        for name in &order {
            let cd = match by_name.get(name.as_str()) {
                Some(cd) => *cd,
                None => continue,
            };
            let (fields, size) = match build_layout_rec(
                name,
                &by_name,
                &has_children,
                iface_names,
                proto_iface,
                &mut layout_cache,
            ) {
                Some(v) => v,
                None => continue,
            };
            if std::env::var("CJWASM_GC_DEBUG").is_ok() {
                eprintln!(
                    "[gc] register {} idx={} fields={} super={:?}",
                    cd.name, next_index, fields.len(), cd.extends
                );
            }
            // w66b：与 build_layout_rec 及线性 needs_vtable=true 保持一致：无条件加头。
            let has_vtable = true;
            let has_subtype = classes.iter().any(|c| {
                c.extends.as_deref() == Some(cd.name.as_str()) && candidates.contains(&c.name)
            });
            map.structs.insert(
                cd.name.clone(),
                GcStructLayout {
                    type_index: next_index,
                    fields,
                    super_type: cd.extends.clone(),
                    has_vtable,
                    has_subtype,
                    size,
                },
            );
            next_index += 1;
        }
        // 阶段 16a：struct/枚举实现者装箱 GC struct（排在 class structs 之后、
        // Any 盒之前）。布局与 class struct 同形：field0 为继承自 `$GObject` 的
        // itable 槽，随后是 `$vtable`(线性偏移 0) 与 `$payload`(偏移 4，i32 线性
        // struct/枚举值指针)。supertype 置 None → codegen 挂到 `$GObject`。
        for name in &boxed_impls {
            let key = Self::struct_box_key(name);
            map.structs.insert(
                key,
                GcStructLayout {
                    type_index: next_index,
                    fields: vec![
                        GcField {
                            name: "$vtable".to_string(),
                            offset: 0,
                            ty: Type::Int32,
                            storage_override: None,
                        },
                        GcField {
                            name: "$payload".to_string(),
                            offset: 4,
                            ty: Type::Int32,
                            storage_override: None,
                        },
                    ],
                    super_type: None,
                    has_vtable: true,
                    has_subtype: false,
                    size: 8,
                },
            );
            map.struct_boxes.insert(name.clone(), next_index);
            next_index += 1;
        }
        // §10（A1）：`Any` 装箱盒的 GC struct 类型，排在全部 class struct 之后、
        // array 之前。codegen 类型段按同序发射（class structs → Any 盒 → arrays
        // → String），保证两端索引一致。§pkg3(a)：值 struct 含 Any 字段时
        // `allow_any_box=false`，保持线性 `[tag][payload]` 盒（不注册 GC 盒）。
        if allow_any_box {
            map.any_box_type_index = Some(next_index);
            next_index += 1;
        }
        let struct_count = next_index - GC_TYPE_BASE;
        if GC4_ARRAYS {
            for name in &order {
                let Some(layout) = map.structs.get(name) else { continue };
                let elem_index = layout.type_index;
                map.arrays.insert(
                    name.clone(),
                    GcArrayLayout {
                        type_index: next_index,
                        elem_name: name.clone(),
                        elem_index,
                    },
                );
                next_index += 1;
            }
        }
        // §10（item3）：`Array<Any>` 的 GC array 类型（元素为可空 Any 盒 ref），
        // 排在 class array 之后、String 之前。
        if GC4_ARRAYS && map.any_box_type_index.is_some() {
            map.any_array_type_index = Some(next_index);
            next_index += 1;
        }
        // G8：String 的 GC array 类型排在全部 struct/array 之后。
        // G8b：String 安全网触发时保持线性（不登记 string 类型）。
        if string_gc {
            map.string_type_index = Some(next_index);
            next_index += 1;
            // 阶段 6（6b-1）：`$GArr$Str = (array (mut (ref null $Str)))`，
            // 紧跟在 String 之后登记（exclude/disable_* 保持同一相对位置）。
            map.string_array_type_index = Some(next_index);
            next_index += 1;
        }
        map.gc_type_count = next_index - GC_TYPE_BASE;
        let _ = struct_count;
        // 任务包 #4（2.1a）：在既有 GC 类型（含 String）之后登记
        // `$RefArr`/`$GArrayList$T`（仅保留元素为 GC ref 的族）。
        map.reindex_arraylists();
        map
    }

    /// 任务包 #4：登记在案的元素族数量（`ArrayList<T_ref>` 的 T 个数）。
    pub fn arraylist_extra(&self) -> u32 {
        self.arraylists.len() as u32
            + u32::from(self.ref_array_type_index.is_some())
            + u32::from(self.iface_array_type_index.is_some())
    }

    /// 任务包 #4：清除数组列表类型登记（不调整 `gc_type_count`）。
    fn clear_arraylist_types(&mut self) {
        self.arraylists.clear();
        self.ref_array_type_index = None;
        self.iface_array_type_index = None;
    }

    /// 任务包 #4（2.1a）：在既有 GC 类型之后（重新）登记 `$RefArr` 与
    /// `$GArrayList$<T>`。假定 `gc_type_count` 已含先前登记的数组列表类型，
    /// 先扣减再按 `arraylist_elems` 的当前可 GC 性重算。
    ///
    /// 元素族仅当元素类型在**当前映射**下映射为 GC ref 时登记：
    /// String（`gc_string()`）、Any（`any_box_index()`）、已登记类 struct、
    /// `Option<ref>`、`Array<登记类>`。安全网回退后（String/Any/类被禁用）
    /// 对应族自动消失。确定性：按元素 mangle 名排序登记。
    pub fn reindex_arraylists(&mut self) {
        // 任务包 #5：尾部同时悬挂数组列表与 hash 容器类型，先整体摘除再重算。
        // 阶段 14b：GC 元组原型类型也挂在尾部末尾，一并摘除。
        self.gc_type_count = self
            .gc_type_count
            .saturating_sub(
                self.arraylist_extra()
                    + self.map_extra()
                    + u32::from(self.str_i64_tuple_type_index.is_some())
                    + u32::from(self.str_i64_tuple_array_type_index.is_some()),
            );
        self.str_i64_tuple_type_index = None;
        self.str_i64_tuple_array_type_index = None;
        self.clear_arraylist_types();
        self.clear_map_types();
        if !self.enabled {
            self.tuple_proto = false;
            return;
        }
        let mut elems: Vec<Type> = self
            .arraylist_elems
            .iter()
            .filter(|t| {
                self.arraylist_elem_is_ref(t)
                    && !self.fallback_arraylist_elems.contains(&type_mangle_suffix(t))
            })
            .cloned()
            .collect();
        elems.sort_by_key(type_mangle_suffix);
        elems.dedup_by(|a, b| type_mangle_suffix(a) == type_mangle_suffix(b));
        let mut next = GC_TYPE_BASE + self.gc_type_count;
        // 阶段 8a：尾部首位保留共享接口数组 `$GArr$Iface`（原型开启时）。
        // 与 codegen 尾段发射顺序一致（iface array → $RefArr → $GArrayList$T）。
        if self.proto_iface && self.object_type_index.is_some() {
            self.iface_array_type_index = Some(next);
            next += 1;
        }
        if !elems.is_empty() {
            let needs_ref_arr = elems.iter().any(|t| !is_any_ty(t));
            if needs_ref_arr {
                self.ref_array_type_index = Some(next);
                next += 1;
            }
            let ref_arr = self.ref_array_type_index;
            for elem in elems {
                let key = type_mangle_suffix(&elem);
                let (data_index, box_idx) = if is_any_ty(&elem) {
                    // T = Any：复用 pkg2 的 any_array（元素为可空 Any 盒 ref）。
                    match (self.any_array_type_index, self.any_box_type_index) {
                        (Some(a), b) => (a, b),
                        _ => continue,
                    }
                } else {
                    match ref_arr {
                        Some(a) => (a, None),
                        None => continue,
                    }
                };
                self.arraylists.insert(
                    key.clone(),
                    GcArrayListLayout {
                        type_index: next,
                        elem_name: key,
                        elem_ty: elem,
                        data_type_index: data_index,
                        data_elem_box: box_idx,
                    },
                );
                next += 1;
            }
        }
        self.gc_type_count = next - GC_TYPE_BASE;
        // 任务包 #5：随后登记 HashMap/HashSet 族（尾部追加）。
        self.reindex_maps();
        // 阶段 14b：GC 元组原型类型挂在 rec group 最末（codegen 同序发射）。
        if self.tuple_proto && self.string_type_index.is_some() {
            self.str_i64_tuple_type_index = Some(GC_TYPE_BASE + self.gc_type_count);
            self.gc_type_count += 1;
            // 阶段 15b：目标元组的元素级数组紧随元组 struct 之后登记。
            if self.tuple_array_used {
                self.str_i64_tuple_array_type_index = Some(GC_TYPE_BASE + self.gc_type_count);
                self.gc_type_count += 1;
            }
        } else {
            self.tuple_proto = false;
            self.tuple_array_used = false;
        }
    }

    /// 任务包 #4：元素类型在当前映射下是否为 GC 可表示的引用。
    pub fn arraylist_elem_is_ref(&self, elem: &Type) -> bool {
        matches!(self.gc_wasm_ty(elem), ValType::Ref(_))
    }

    /// 任务包 #4（供 2.1b）：`Struct("ArrayList",[T])` 且 `T` 为已登记 ref 时，
    /// 返回 `$GArrayList$T` 的 struct 类型索引；否则 None。
    pub fn gc_arraylist_type_index(&self, ty: &Type) -> Option<u32> {
        if !self.enabled {
            return None;
        }
        let elem = arraylist_elem_of(ty)?;
        self.arraylists
            .get(&type_mangle_suffix(elem))
            .map(|l| l.type_index)
    }

    /// 任务包 #4（2.1b）：`Struct("ArrayList",[T])` 且 `T` 为已登记 ref 时，返回
    /// 其布局（类型索引 / 元素类型 / 数据数组族）；否则 None。
    pub fn gc_arraylist_layout(&self, ty: &Type) -> Option<&GcArrayListLayout> {
        if !self.enabled {
            return None;
        }
        let elem = arraylist_elem_of(ty)?;
        self.arraylists.get(&type_mangle_suffix(elem))
    }

    /// 任务包 #4：共享 `$RefArr` 类型索引（未登记非 Any 元素族时为 None）。
    pub fn gc_arraylist_ref_array_index(&self) -> Option<u32> {
        self.ref_array_type_index
    }

    /// 任务包 #4：按类型索引升序返回已登记的 `$GArrayList$T` 布局（确定性）。
    pub fn arraylist_layouts_sorted(&self) -> Vec<&GcArrayListLayout> {
        let mut v: Vec<&GcArrayListLayout> = self.arraylists.values().collect();
        v.sort_by_key(|l| l.type_index);
        v
    }

    /// 任务包 #4：`$GArrayList$T` 的字段列表（codegen 类型段发射用）。
    /// 布局与线性头 `[len][cap][data][modCount]` 同序，便于 2.1b 对照。
    pub fn arraylist_fields(&self, l: &GcArrayListLayout) -> Vec<GcField> {
        let data_ty = ValType::Ref(RefType {
            nullable: true,
            heap_type: HeapType::Concrete(l.data_type_index),
        });
        vec![
            GcField { name: "len".into(), offset: 0, ty: Type::Int32, storage_override: None },
            GcField { name: "cap".into(), offset: 4, ty: Type::Int32, storage_override: None },
            GcField { name: "data".into(), offset: 8, ty: Type::Unit, storage_override: Some(data_ty) },
            GcField { name: "modCount".into(), offset: 12, ty: Type::Int32, storage_override: None },
        ]
    }

    /// 任务包 #4：`get`/`remove` 的返回类型：Any 族为可空 `$AnyBox` ref，
    /// 其余（`$RefArr` 的 anyref 槽）为 anyref。
    pub fn arraylist_elem_ret_ty(&self, l: &GcArrayListLayout) -> ValType {
        match l.data_elem_box {
            Some(b) => ValType::Ref(RefType { nullable: true, heap_type: HeapType::Concrete(b) }),
            None => ValType::Ref(RefType { nullable: true, heap_type: HeapType::ANY }),
        }
    }

    /// 任务包 #4：`__gc_arraylist_<op>$<T>` 的完整名字。
    pub fn gc_arraylist_rt_name(op: &str, elem_name: &str) -> String {
        format!("__gc_arraylist_{}${}", op, elem_name)
    }

    /// 任务包 #4：全部数组列表助手名（按布局类型索引 × [`GC_ARRAYLIST_RT_OPS`]
    /// 顺序）。codegen 与 lowering 镜像共用，保证索引一致。
    pub fn gc_arraylist_rt_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for l in self.arraylist_layouts_sorted() {
            for op in GC_ARRAYLIST_RT_OPS {
                out.push(Self::gc_arraylist_rt_name(op, &l.elem_name));
            }
        }
        out
    }

    // ── 任务包 #5（阶段 4a）：HashMap/HashSet GC 布局与助手名 ──────────────

    /// 任务包 #5：尾部 hash 容器类型数量（每个族 2 个 struct + 共享 ref array）。
    pub fn map_extra(&self) -> u32 {
        let n = (self.hashmaps.len() + self.hashsets.len()) as u32 * 2;
        n + u32::from(self.hash_ref_array_type_index.is_some())
    }

    fn clear_map_types(&mut self) {
        self.hashmaps.clear();
        self.hashsets.clear();
        self.hash_ref_array_type_index = None;
    }

    /// HashMap 族的键（`<K>_<V>` mangle）。
    pub fn hashmap_key(k: &Type, v: &Type) -> String {
        format!("{}${}", type_mangle_suffix(k), type_mangle_suffix(v))
    }

    /// 任务包 #5：`(K,V)` 族在当前映射下是否可 GC 承载。
    pub fn hashmap_family_ok(&self, k: &Type, v: &Type) -> bool {
        // 键必须是已登记的 GC ref（String/类）；Any 盒键不作支持。
        let key_ok = matches!(self.gc_wasm_ty(k), ValType::Ref(_)) && !is_any_ty(k);
        let val_ok = is_value_field_ty(v)
            || matches!(v, Type::Unit)
            || matches!(self.gc_wasm_ty(v), ValType::Ref(_));
        key_ok && val_ok
    }

    /// 任务包 #5：HashSet 元素是否可 GC 承载（String/登记类）。
    pub fn hashset_elem_ok(&self, t: &Type) -> bool {
        matches!(self.gc_wasm_ty(t), ValType::Ref(_)) && !is_any_ty(t)
    }

    fn reindex_maps(&mut self) {
        if !self.enabled {
            return;
        }
        let mut pairs: Vec<(Type, Type)> = self
            .hashmap_pairs
            .iter()
            .filter(|(k, v)| self.hashmap_family_ok(k, v))
            .cloned()
            .collect();
        pairs.sort_by_key(|(k, v)| Self::hashmap_key(k, v));
        pairs.dedup_by(|a, b| Self::hashmap_key(&a.0, &a.1) == Self::hashmap_key(&b.0, &b.1));
        let mut sets: Vec<Type> = self
            .hashset_elems
            .iter()
            .filter(|t| self.hashset_elem_ok(t))
            .cloned()
            .collect();
        sets.sort_by_key(type_mangle_suffix);
        sets.dedup_by(|a, b| type_mangle_suffix(a) == type_mangle_suffix(b));
        if pairs.is_empty() && sets.is_empty() {
            return;
        }
        let mut next = GC_TYPE_BASE + self.gc_type_count;
        self.hash_ref_array_type_index = Some(next);
        next += 1;
        for (k, v) in pairs {
            let key = Self::hashmap_key(&k, &v);
            let entry_type_index = next;
            next += 1;
            let type_index = next;
            next += 1;
            self.hashmaps.insert(
                key.clone(),
                GcHashMapLayout {
                    type_index,
                    entry_type_index,
                    key_name: type_mangle_suffix(&k),
                    val_name: type_mangle_suffix(&v),
                    key_ty: k,
                    val_ty: v,
                },
            );
        }
        for t in sets {
            let key = type_mangle_suffix(&t);
            let entry_type_index = next;
            next += 1;
            let type_index = next;
            next += 1;
            self.hashsets.insert(
                key.clone(),
                GcHashSetLayout { type_index, entry_type_index, elem_name: key, elem_ty: t },
            );
        }
        self.gc_type_count = next - GC_TYPE_BASE;
        if std::env::var("CJWASM_GC_DEBUG").is_ok()
            && (!self.hashmaps.is_empty() || !self.hashsets.is_empty())
        {
            eprintln!(
                "[gc] hash containers: maps={:?} sets={:?} hra={:?}",
                self.hashmaps.keys().collect::<Vec<_>>(),
                self.hashsets.keys().collect::<Vec<_>>(),
                self.hash_ref_array_type_index,
            );
        }
    }

    /// 任务包 #5：`Type::Map`/`Struct("HashMap")` 的 GC struct 类型索引。
    pub fn gc_hashmap_type_index(&self, ty: &Type) -> Option<u32> {
        if !self.enabled {
            return None;
        }
        self.gc_hashmap_layout(ty).map(|l| l.type_index)
    }

    pub fn gc_hashmap_layout(&self, ty: &Type) -> Option<&GcHashMapLayout> {
        if !self.enabled {
            return None;
        }
        let (k, v) = hashmap_kv_of(ty)?;
        self.hashmaps.get(&Self::hashmap_key(k, v))
    }

    pub fn gc_hashset_layout(&self, ty: &Type) -> Option<&GcHashSetLayout> {
        if !self.enabled {
            return None;
        }
        let t = hashset_elem_of(ty)?;
        self.hashsets.get(&type_mangle_suffix(t))
    }

    pub fn gc_hashset_type_index(&self, ty: &Type) -> Option<u32> {
        self.gc_hashset_layout(ty).map(|l| l.type_index)
    }

    pub fn hashmap_layouts_sorted(&self) -> Vec<&GcHashMapLayout> {
        let mut v: Vec<&GcHashMapLayout> = self.hashmaps.values().collect();
        v.sort_by_key(|l| l.type_index);
        v
    }

    pub fn hashset_layouts_sorted(&self) -> Vec<&GcHashSetLayout> {
        let mut v: Vec<&GcHashSetLayout> = self.hashsets.values().collect();
        v.sort_by_key(|l| l.type_index);
        v
    }

    /// `$GHashMap$` 字段列表（codegen 类型段发射用）。
    pub fn hashmap_fields(&self) -> Vec<GcField> {
        let data_ty = match self.hash_ref_array_type_index {
            Some(i) => ValType::Ref(RefType { nullable: true, heap_type: HeapType::Concrete(i) }),
            None => ValType::Ref(RefType { nullable: true, heap_type: HeapType::ANY }),
        };
        vec![
            GcField { name: "size".into(), offset: 0, ty: Type::Int32, storage_override: None },
            GcField { name: "cap".into(), offset: 4, ty: Type::Int32, storage_override: None },
            GcField { name: "data".into(), offset: 8, ty: Type::Unit, storage_override: Some(data_ty.clone()) },
            GcField { name: "modCount".into(), offset: 12, ty: Type::Int32, storage_override: None },
            GcField { name: "order".into(), offset: 16, ty: Type::Unit, storage_override: Some(data_ty) },
            GcField { name: "order_cap".into(), offset: 20, ty: Type::Int32, storage_override: None },
            GcField { name: "order_len".into(), offset: 24, ty: Type::Int32, storage_override: None },
        ]
    }

    /// `$GHEntry$K$V` / `$GHSetEntry$T` 的字段列表。
    pub fn hashmap_entry_fields(&self, k: &Type, v: Option<&Type>) -> Vec<GcField> {
        let mut fields = vec![
            GcField { name: "hash".into(), offset: 0, ty: Type::Int64, storage_override: None },
        ];
        let key_ty = self.gc_field_ty(k);
        fields.push(GcField {
            name: "key".into(),
            offset: 8,
            ty: k.clone(),
            storage_override: Some(key_ty),
        });
        if let Some(v) = v {
            let val_ty = self.gc_field_ty(v);
            fields.push(GcField {
                name: "val".into(),
                offset: 16,
                ty: v.clone(),
                storage_override: Some(val_ty),
            });
        }
        fields
    }

    /// 任务包 #5：GC hash 容器共享的 `(array (mut anyref))` 类型索引。
    pub fn hash_ref_array_index(&self) -> Option<u32> {
        self.hash_ref_array_type_index
    }

    /// 任务包 #5：键/值的存储 wasm 类型（用于助手签名与字段访问）。
    pub fn hashmap_key_storage(&self, l: &GcHashMapLayout) -> ValType {
        self.gc_field_ty(&l.key_ty)
    }
    pub fn hashmap_val_storage(&self, l: &GcHashMapLayout) -> ValType {
        self.gc_field_ty(&l.val_ty)
    }
    pub fn hashset_elem_storage(&self, l: &GcHashSetLayout) -> ValType {
        self.gc_field_ty(&l.elem_ty)
    }

    pub fn gc_hashmap_rt_name(op: &str, key: &str) -> String {
        format!("__gc_hashmap_{}${}", op, key)
    }

    pub fn gc_hashmap_rt_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for l in self.hashmap_layouts_sorted() {
            let key = Self::hashmap_key(&l.key_ty, &l.val_ty);
            for op in GC_HASHMAP_RT_OPS {
                out.push(Self::gc_hashmap_rt_name(op, &key));
            }
        }
        out
    }

    pub fn gc_hashset_rt_name(op: &str, elem: &str) -> String {
        format!("__gc_hashset_{}${}", op, elem)
    }

    pub fn gc_hashset_rt_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for l in self.hashset_layouts_sorted() {
            for op in GC_HASHSET_RT_OPS {
                out.push(Self::gc_hashset_rt_name(op, &l.elem_name));
            }
        }
        out
    }

    /// 任务包 #5：全部 GC hash 容器助手名（map 在前、set 在后，族内按类型索引）。
    pub fn gc_hash_rt_names(&self) -> Vec<String> {
        let mut out = self.gc_hashmap_rt_names();
        out.extend(self.gc_hashset_rt_names());
        out
    }

    /// G6：安全网回退——把类移出映射，并连带移除其全部子类（否则子类的
    /// struct supertype 悬空）。移除后重新紧凑分配类型索引（struct 在前、
    /// array 在后），保证 lowering 与 codegen 两端索引一致。
    pub fn exclude(&mut self, bad: &HashSet<String>) {
        if bad.is_empty() {
            return;
        }
        // 任务包 #4：class 索引重排前先摘除数组列表尾部，避免其旧索引参与计算。
        self.gc_type_count = self.gc_type_count.saturating_sub(self.arraylist_extra());
        self.clear_arraylist_types();
        let mut remove = bad.clone();
        loop {
            let mut changed = false;
            for (name, l) in &self.structs {
                if remove.contains(name) {
                    continue;
                }
                if let Some(p) = &l.super_type {
                    if remove.contains(p) {
                        remove.insert(name.clone());
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let mut remaining: Vec<(u32, String)> = self
            .structs
            .iter()
            .filter(|(n, _)| !remove.contains(*n))
            .map(|(n, l)| (l.type_index, n.clone()))
            .collect();
        remaining.sort();
        // 阶段 7a：GC_TYPE_BASE 为公共根 `$GObject`，class struct 从 +1 起重排。
        let mut next = GC_TYPE_BASE + 1;
        let mut structs = HashMap::new();
        for (_, n) in &remaining {
            let mut l = self.structs[n].clone();
            l.type_index = next;
            next += 1;
            structs.insert(n.clone(), l);
        }
        // 子类可能已被移除：重算子类标记（决定是否可声明 final）。
        let subtype_names: HashSet<String> = structs
            .values()
            .filter_map(|l| l.super_type.clone())
            .collect();
        for (n, l) in structs.iter_mut() {
            l.has_subtype = subtype_names.contains(n);
        }
        // §10（A4）：`Any` 盒安全网——`bad` 含哨兵 `"Any"` 时整程序回退线性盒；
        // 否则保留盒类型并紧凑重排到 class struct 之后、array 之前。
        if self.any_box_type_index.is_some() && !remove.contains("Any") {
            self.any_box_type_index = Some(next);
            next += 1;
        } else {
            self.any_box_type_index = None;
        }
        let mut remaining_arrays: Vec<(u32, String)> = self
            .arrays
            .iter()
            .filter(|(n, _)| structs.contains_key(*n))
            .map(|(n, a)| (a.type_index, n.clone()))
            .collect();
        remaining_arrays.sort();
        let mut arrays = HashMap::new();
        for (_, n) in &remaining_arrays {
            let mut a = self.arrays[n].clone();
            a.type_index = next;
            if let Some(l) = structs.get(&a.elem_name) {
                a.elem_index = l.type_index;
            }
            next += 1;
            arrays.insert(n.clone(), a);
        }
        self.structs = structs;
        self.arrays = arrays;
        // §10（item3）：Array<Any> 排在 class array 之后、String 之前。
        if self.any_box_type_index.is_some() {
            self.any_array_type_index = Some(next);
            next += 1;
        } else {
            self.any_array_type_index = None;
        }
        // G8：String array 排在全部 struct/array 之后重新紧凑分配。
        self.string_array_type_index = None;
        if self.string_type_index.is_some() {
            self.string_type_index = Some(next);
            next += 1;
            // 阶段 6（6b-1）：`$GArr$Str` 紧跟 String。
            self.string_array_type_index = Some(next);
            next += 1;
        }
        self.gc_type_count = next - GC_TYPE_BASE;
        // 任务包 #4：类/Any 回退后重新筛选并登记数组列表类型（尾部）。
        self.reindex_arraylists();
    }

    /// 该 AST 类型是否映射为 GC typed ref；是则返回其 struct 类型索引。
    pub fn type_of(&self, ty: &Type) -> Option<u32> {
        if !self.enabled {
            return None;
        }
        self.resolve_struct_name(ty)
            .and_then(|n| self.structs.get(n))
            .map(|l| l.type_index)
    }

    /// `Array<T>`/`VArray<T, N>` 且 T 为已登记类 → 该 array 类型索引（G4）。
    pub fn array_index_of(&self, ty: &Type) -> Option<u32> {
        if !self.enabled || !GC4_ARRAYS {
            return None;
        }
        // 阶段 15b：目标元组的元素级数组 → `$GArr$GTuple$Str$I64`。
        if self.tuple_proto && is_str_i64_tuple_array(ty) {
            if let Some(idx) = self.str_i64_tuple_array_type_index {
                return Some(idx);
            }
        }
        let elem = match ty {
            Type::Array(t) | Type::VArray(t, _) => t.as_ref(),
            // 构造函数推断形态 `Struct("Array",[T])`（仅 String / 接口元素走 GC array）。
            Type::Struct(n, a) if n == "Array" && a.len() == 1 => {
                // GC 数组元素一律以可空 ref 存储：`Array<Option<类>>` 的元素
                // （None=null / Some(x)=x）与 `Array<类>` 表示一致，按内层解析。
                let inner0 = option_inner(&a[0]).unwrap_or(&a[0]);
                if matches!(inner0, Type::String) {
                    return self.string_array_type_index;
                }
                // 阶段 8a：`Array<接口>` → 共享 `$GArr$Iface`。
                if self.proto_iface {
                    if let Type::Struct(iname, iargs) = inner0 {
                        if iargs.is_empty() && self.iface_names.contains(iname) {
                            return self.iface_array_type_index;
                        }
                    }
                }
                return self
                    .resolve_struct_name(inner0)
                    .and_then(|n| self.arrays.get(n).map(|a| a.type_index));
            }
            _ => return None,
        };
        // GC 数组元素一律可空 ref：`Array<Option<类|Any|String>>` 复用对应
        // `$GArr$<T>`（元素存储即 `(ref null $T)`，与 Option 表示逐位相同）。
        let elem = option_inner(elem).unwrap_or(elem);
        // §10（item3）：Array<Any> → 元素为可空 Any 盒 ref 的 wasm array。
        if matches!(elem, Type::Struct(n, a) if n == "Any" && a.is_empty()) {
            return self.any_array_type_index;
        }
        // 阶段 6（6b-1）：Array<String> → `$GArr$Str`（元素为可空 $Str ref）。
        if matches!(elem, Type::String) {
            return self.string_array_type_index;
        }
        // 阶段 8a：`Array<接口>` → 共享 `$GArr$Iface`（元素为可空 $GObject ref）。
        if self.proto_iface {
            if let Type::Struct(n, a) = elem {
                if a.is_empty() && self.iface_names.contains(n) {
                    return self.iface_array_type_index;
                }
            }
        }
        let name = self.resolve_struct_name(elem)?;
        self.arrays.get(name).map(|a| a.type_index)
    }

    /// `Option<T>` 且 T 为已登记类 → 该 struct 类型索引（可空 ref 的目标）。
    pub fn option_heap_index(&self, ty: &Type) -> Option<u32> {
        if !self.enabled {
            return None;
        }
        let inner = option_inner(ty)?;
        // §10（item3）：Option<Any> = 可空 Any 盒 ref（None = ref.null $AnyBox）。
        if matches!(inner, Type::Struct(n, a) if n == "Any" && a.is_empty()) {
            return self.any_box_type_index;
        }
        // 任务包 #4（2.2-2）：Option<String> = 可空 `(ref null $Str)`（None=null）。
        if matches!(inner, Type::String) {
            return self.string_type_index;
        }
        // 阶段 8b：Option<接口> = 可空 `(ref null $GObject)`（与接口静态类型同表示，
        // Option 仅追加可选性；None = ref.null $GObject）。
        if self.proto_iface {
            if let Type::Struct(n, a) = inner {
                if a.is_empty() && self.iface_names.contains(n) {
                    return self.object_type_index;
                }
            }
        }
        self.type_of(inner)
    }

    /// 解析 AST 类型到映射表中的类名：先按原名，再按单态化名（`Name$T1$T2`）。
    pub fn resolve_struct_name(&self, ty: &Type) -> Option<&str> {
        let Type::Struct(name, args) = ty else { return None };
        if let Some((k, _)) = self.structs.get_key_value(name) {
            return Some(k.as_str());
        }
        if !args.is_empty() {
            let cand = format!(
                "{}${}",
                name,
                args.iter().map(type_mangle_suffix).collect::<Vec<_>>().join("$")
            );
            if let Some((k, _)) = self.structs.get_key_value(&cand) {
                return Some(k.as_str());
            }
        }
        None
    }

    /// 类型映射：登记类型 → 非空 typed ref；`Option<登记类>` → 可空 typed ref；
    /// `Array<登记类>` → 非空 array ref（G4）；其余沿用 `to_wasm()`。
    /// 阶段 7b：名字是否为「接口静态类型」（原型开启时用于 codegen 判断根挂接）。
    pub fn is_iface(&self, name: &str) -> bool {
        self.proto_iface && self.iface_names.contains(name)
    }

    /// 阶段 16a：struct/枚举实现者的装箱 GC struct 键名。
    pub fn struct_box_key(name: &str) -> String {
        format!("$IBox${}", name)
    }

    /// 阶段 16a：struct/枚举实现者的装箱类型索引（未装箱/未启用为 None）。
    pub fn struct_box_index(&self, name: &str) -> Option<u32> {
        self.struct_boxes.get(name).copied()
    }

    pub fn gc_wasm_ty(&self, ty: &Type) -> ValType {
        match ty {
            Type::Unit | Type::Nothing => ValType::I32,
            // 阶段 7b：接口静态类型 → `(ref null $GObject)`（公共根可空 ref）。
            // 实现类（GC 后为 `(ref $Sq)`）作为其子类型可直接赋值入槽；派发经
            // G7 ref.test 链。仅 env 原型开启时生效，默认接口仍线性 i32。
            Type::Struct(n, a)
                if self.proto_iface && a.is_empty() && self.iface_names.contains(n) =>
            {
                match self.object_type_index {
                    Some(idx) => ValType::Ref(RefType {
                        nullable: true,
                        heap_type: HeapType::Concrete(idx),
                    }),
                    None => ty.to_wasm(),
                }
            }
            // §10：`Any` 值 = `(ref $AnyBox)`（GC struct 盒，非空）。
            Type::Struct(n, a) if n == "Any" && a.is_empty() => {
                match self.any_box_type_index {
                    Some(idx) => ValType::Ref(RefType {
                        nullable: false,
                        heap_type: HeapType::Concrete(idx),
                    }),
                    None => ty.to_wasm(),
                }
            }
            // G8：String → `(ref null $Str)`（str 为 `(array (mut i8))`）。
            Type::String => match self.string_type_index {
                Some(idx) => ValType::Ref(RefType {
                    nullable: true,
                    heap_type: HeapType::Concrete(idx),
                }),
                None => ty.to_wasm(),
            },
            // 阶段 6（6b-1）：`Array<String>` → `(ref $GArr$Str)`，
            // `$GArr$Str = (array (mut (ref null $Str)))`。
            Type::Array(inner) | Type::VArray(inner, _)
                if matches!(**inner, Type::String) =>
            {
                match self.string_array_type_index {
                    Some(idx) => ValType::Ref(RefType {
                        nullable: false,
                        heap_type: HeapType::Concrete(idx),
                    }),
                    None => ty.to_wasm(),
                }
            }
            // 构造函数推断形态 `Struct("Array",[String])` → 同上。
            Type::Struct(n, a)
                if n == "Array" && a.len() == 1 && matches!(a[0], Type::String) =>
            {
                match self.string_array_type_index {
                    Some(idx) => ValType::Ref(RefType {
                        nullable: false,
                        heap_type: HeapType::Concrete(idx),
                    }),
                    None => ty.to_wasm(),
                }
            }
            // 阶段 8a：`Array<接口>`（`Type::Array` 与构造函数推断形态
            // `Struct("Array",[接口])`）→ `(ref $GArr$Iface)`。
            Type::Struct(n, a) if n == "Array" && a.len() == 1 => {
                match self.array_index_of(ty) {
                    Some(idx) => ValType::Ref(RefType {
                        nullable: false,
                        heap_type: HeapType::Concrete(idx),
                    }),
                    None => ty.to_wasm(),
                }
            }
            // 任务包 #4（2.1b）：`ArrayList<T_ref>` 值 = `(ref $GArrayList$T)`
            // （局部声明在 codegen 降级为可空、读取处补 ref.as_non_null，与类 ref
            // 一致）。元素非 GC ref（标量等）时沿用线性表示。
            Type::Struct(name, args) if name == "ArrayList" && args.len() == 1 => {
                match self.gc_arraylist_type_index(ty) {
                    Some(idx) => ValType::Ref(RefType {
                        nullable: false,
                        heap_type: HeapType::Concrete(idx),
                    }),
                    None => ty.to_wasm(),
                }
            }
            // 任务包 #5（阶段 4a）：`HashMap<K,V>` / `HashSet<T_ref>` 值 =
            // `(ref $GHashMap$K$V)` / `(ref $GHashSet$T)`（族未登记时保持线性）。
            Type::Map(..) => match self.gc_hashmap_type_index(ty) {
                Some(idx) => ValType::Ref(RefType {
                    nullable: false,
                    heap_type: HeapType::Concrete(idx),
                }),
                None => ty.to_wasm(),
            },
            Type::Struct(name, _) if name == "HashMap" => {
                match self.gc_hashmap_type_index(ty) {
                    Some(idx) => ValType::Ref(RefType {
                        nullable: false,
                        heap_type: HeapType::Concrete(idx),
                    }),
                    None => ty.to_wasm(),
                }
            }
            Type::Struct(name, _) if name == "HashSet" => {
                match self.gc_hashset_type_index(ty) {
                    Some(idx) => ValType::Ref(RefType {
                        nullable: false,
                        heap_type: HeapType::Concrete(idx),
                    }),
                    None => ty.to_wasm(),
                }
            }
            Type::Option(_) => match self.option_heap_index(ty) {
                Some(idx) => ValType::Ref(RefType {
                    nullable: true,
                    heap_type: HeapType::Concrete(idx),
                }),
                None => ty.to_wasm(),
            },
            Type::Array(_) | Type::VArray(_, _) => match self.array_index_of(ty) {
                Some(idx) => ValType::Ref(RefType {
                    nullable: false,
                    heap_type: HeapType::Concrete(idx),
                }),
                None => ty.to_wasm(),
            },
            Type::Struct(name, args) if name == "Option" && args.len() == 1 => {
                match self.option_heap_index(ty) {
                    Some(idx) => ValType::Ref(RefType {
                        nullable: true,
                        heap_type: HeapType::Concrete(idx),
                    }),
                    None => ty.to_wasm(),
                }
            }
            // 阶段 14b：GC 元组原型——单形态 `(String, Int64)` 映射为
            // `(ref $GTuple$Str$I64)`（env + 安全网门控；默认恒走线性 8B 槽）。
            Type::Tuple(_) if self.tuple_proto => {
                match self.str_i64_tuple_type_index_of(ty) {
                    Some(idx) => ValType::Ref(RefType {
                        nullable: false,
                        heap_type: HeapType::Concrete(idx),
                    }),
                    None => ty.to_wasm(),
                }
            }
            _ => match self.type_of(ty) {
                Some(idx) => ValType::Ref(RefType {
                    nullable: false,
                    heap_type: HeapType::Concrete(idx),
                }),
                None => ty.to_wasm(),
            },
        }
    }

    /// 阶段 14b：若 `ty` 是 GC 原型单形态 `(String, Int64)` 且原型开启，
    /// 返回 `$GTuple$Str$I64` 的类型索引。
    pub fn str_i64_tuple_type_index_of(&self, ty: &Type) -> Option<u32> {
        if !self.tuple_proto {
            return None;
        }
        match ty {
            Type::Tuple(ts)
                if ts.len() == 2
                    && matches!(ts[0], Type::String)
                    && matches!(ts[1], Type::Int64) =>
            {
                self.str_i64_tuple_type_index
            }
            _ => None,
        }
    }

    /// G7：GC struct 字段的**存储类型**。ref 字段一律可空存储    /// `(ref null $T)`，因为 `struct.new_default`（init 序言的无参分配）要求
    /// 每个字段可默认化，而非空 typed ref 不可默认化。读字段时按语义非空性
    /// 补 `ref.as_non_null`（见 codegen FieldGet）。值字段沿用 `gc_wasm_ty`。
    pub fn gc_field_ty(&self, ty: &Type) -> ValType {
        match self.gc_wasm_ty(ty) {
            ValType::Ref(rt) => ValType::Ref(RefType {
                nullable: true,
                heap_type: rt.heap_type,
            }),
            v => v,
        }
    }

    pub fn layout(&self, name: &str) -> Option<&GcStructLayout> {
        self.structs.get(name)
    }

    /// G8：`--gc` 下 String 是否为 GC array 表示。
    pub fn gc_string(&self) -> bool {
        self.string_type_index.is_some()
    }

    /// §10：`Any` 盒 GC struct 类型索引（`--gc` 且未回退时）。
    pub fn any_box_index(&self) -> Option<u32> {
        self.any_box_type_index
    }

    /// 阶段 24a：落地后的安全网回退可能把某个「接口实现类」移出 GC（G6 exclude），
    /// 但接口原型仍开着 → 该类指针会流入 `(ref null $GObject)` 接口槽（非法 wasm）。
    /// 典型触发链：`Array<Any>` 线性盒回退 → 存入其中的 GC 类泄漏进线性槽被
    /// 排除 → 若该类同时实现接口则 ref/线性混用（b110a_big / combo 探针）。
    /// 若 `excluded` 命中任一接口实现类，则关闭接口原型并把全部实现类一并移出，
    /// 退回全线性接口表示；返回 true 表示调用方应重降。
    pub fn retreat_proto_if_impl_excluded(
        &mut self,
        program: &Program,
        excluded: &HashSet<String>,
    ) -> bool {
        if !self.proto_iface {
            return false;
        }
        let iface: HashSet<&str> =
            program.interfaces.iter().map(|i| i.name.as_str()).collect();
        let is_impl = |c: &ClassDef| {
            c.extends
                .as_deref()
                .map(|p| iface.contains(p))
                .unwrap_or(false)
                || c.implements.iter().any(|p| iface.contains(p.as_str()))
        };
        // 沿继承链上溯：被排除的类自身或任一祖先实现接口即视为「接口实现类」
        //（子类继承接口实现，`extends` 记的是父类而非接口）。
        let by_name: HashMap<&str, &ClassDef> =
            program.classes.iter().map(|c| (c.name.as_str(), c)).collect();
        let mut hits = false;
        for name in excluded {
            let mut cur = name.as_str();
            let mut guard = 0;
            while let Some(c) = by_name.get(cur) {
                if is_impl(c) {
                    hits = true;
                    break;
                }
                match c.extends.as_deref() {
                    Some(p) if by_name.contains_key(p) && guard < 64 => {
                        cur = p;
                        guard += 1;
                    }
                    _ => break,
                }
            }
            if hits {
                break;
            }
        }
        if !hits {
            return false;
        }
        let all_impl: HashSet<String> = program
            .classes
            .iter()
            .filter(|c| is_impl(c))
            .map(|c| c.name.clone())
            .collect();
        self.proto_iface = false;
        self.iface_names.clear();
        self.exclude(&all_impl);
        true
    }

    /// §10（A4）：安全网——整程序把 `Any` 回退为线性 `[tag][payload]` 盒。
    /// 盒类型在 class struct 之后、array 之前，移除后需把 array/String 索引整体减一，
    /// 保证 lowering 与 codegen 两端仍按同序分配。
    pub fn disable_any_box(&mut self) {
        if let Some(idx) = self.any_box_type_index.take() {
            for a in self.arrays.values_mut() {
                if a.type_index > idx {
                    a.type_index -= 1;
                }
            }
            let arr_idx = self.any_array_type_index.take();
            if let Some(s) = self.string_type_index.as_mut() {
                if *s > idx {
                    *s -= 1;
                }
            }
            if let Some(s) = self.string_array_type_index.as_mut() {
                if *s > idx {
                    *s -= 1;
                }
            }
            // Array<Any> 依赖 Any 盒：一并移除，String 再整体减一。
            if let Some(ai) = arr_idx {
                if let Some(s) = self.string_type_index.as_mut() {
                    if *s > ai {
                        *s -= 1;
                    }
                }
                if let Some(s) = self.string_array_type_index.as_mut() {
                    if *s > ai {
                        *s -= 1;
                    }
                }
                self.gc_type_count = self.gc_type_count.saturating_sub(2);
            } else {
                self.gc_type_count = self.gc_type_count.saturating_sub(1);
            }
        }
        // 任务包 #4：Any 回退后 Any 元素族不再可 GC，重新筛选数组列表类型。
        self.reindex_arraylists();
    }

    /// 任务包 #4（2.2-1）：元素族的 mangle 键（`ArrayList` 布局表键）。
    pub fn arraylist_elem_key(elem: &Type) -> String {
        type_mangle_suffix(elem)
    }

    /// 任务包 #4（2.2-1）：按载荷族回退单个 `ArrayList<T_ref>`（key 为
    /// [`Self::arraylist_elem_key`]）。返回 true 表示该族确在 GC 布局中，
    /// 已退回线性并重排索引（调用方应重建后重新 lowering）。
    pub fn fallback_arraylist_family(&mut self, key: &str) -> bool {
        if self.arraylists.contains_key(key) {
            self.fallback_arraylist_elems.insert(key.to_string());
            self.reindex_arraylists();
            true
        } else {
            false
        }
    }

    /// 任务包 #4（2.2-1）：ANY_REF_LEAK 的**按容器回退**——优先只回退 `Any`
    /// 载荷族（`ArrayList<Any>`），保留其它上下文中的 Any 盒。返回 true 表示
    /// 确有该族被回退（调用方应重建映射后重新 lowering，Any 盒继续 GC）；
    /// false 表示程序中不存在 `ArrayList<Any>` 的 GC 布局，需退回旧的整程序
    /// `disable_any_box`。
    pub fn fallback_any_arraylist_family(&mut self) -> bool {
        let key = type_mangle_suffix(&Type::Struct("Any".into(), vec![]));
        if self.arraylists.contains_key(&key) {
            self.fallback_arraylist_elems.insert(key);
            self.reindex_arraylists();
            true
        } else {
            false
        }
    }

    /// §10.2：`Any` 盒 GC struct 的字段列表（codegen 类型段发射用）。
    ///
    /// 布局固定为 `{ tag:i32, v_i32:i32, v_i64:i64, v_f32:f32, v_f64:f64, v_ref:anyref }`，
    /// 字段索引见 [`ANY_BOX_FIELD_*`]。载荷按值的**实际 wasm 槽类型**择字段存放，
    /// 故标量/线性指针/GC ref 共用同一盒类型（无需按宽度分族 + struct 子类型）。
    pub fn any_box_fields(&self) -> Vec<GcField> {
        let anyref = ValType::Ref(RefType { nullable: true, heap_type: HeapType::ANY });
        let f = |name: &str, offset: u32, ty: Type, storage_override: Option<ValType>| GcField {
            name: name.to_string(),
            offset,
            ty,
            storage_override,
        };
        vec![
            f("tag", 0, Type::Int32, None),
            f("v_i32", 4, Type::Int32, None),
            f("v_i64", 8, Type::Int64, None),
            f("v_f32", 16, Type::Float32, None),
            f("v_f64", 20, Type::Float64, None),
            f("v_ref", 28, Type::Unit, Some(anyref)),
        ]
    }

    /// 单个 GC struct 字段的 wasm 存储类型：优先使用显式覆盖（`anyref` 等），
    /// 否则按 AST 类型推导（ref 字段一律可空存储）。
    pub fn gc_field_storage_ty(&self, f: &GcField) -> ValType {
        match f.storage_override {
            Some(v) => v,
            None => self.gc_field_ty(&f.ty),
        }
    }

    /// G8b：String 安全网二级回退——遇到非核心 String 方法等 lowering 错误时，
    /// 关闭 GC String（回退线性 i32 表示）。string 类型是 rec group 末项，移除它
    /// 不影响 struct/array 索引，仅令类型计数减一。
    pub fn disable_string(&mut self) {
        if self.string_type_index.is_some() {
            self.string_type_index = None;
            // 阶段 6（6b-1）：`$GArr$Str` 与 String 同生共死。
            let extra = u32::from(self.string_array_type_index.is_some());
            self.string_array_type_index = None;
            self.gc_type_count = self.gc_type_count.saturating_sub(1 + extra);
        }
        // 任务包 #4：String 回退后 String 元素族不再可 GC，重排数组列表尾部。
        self.reindex_arraylists();
    }

    /// G8：String 值的 wasm 类型（GC=可空 str array ref，否则线性 i32）。
    pub fn string_val_ty(&self) -> ValType {
        match self.string_type_index {
            Some(idx) => ValType::Ref(RefType {
                nullable: true,
                heap_type: HeapType::Concrete(idx),
            }),
            None => ValType::I32,
        }
    }

    /// 按字节偏移反查字段下标。
    pub fn field_index(&self, class: &str, offset: u32) -> Option<u32> {
        self.structs
            .get(class)?
            .fields
            .iter()
            .position(|f| f.offset == offset)
            .map(|i| i as u32)
    }

    /// 从 AST 类型取类/结构体名（仅 `Struct(name)`，不做单态化解析）。
    pub fn struct_name_of(ty: &Type) -> Option<&str> {
        match ty {
            Type::Struct(name, _) => Some(name.as_str()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{FieldDef, Visibility};
    use wasm_encoder::HeapType;

    fn field(name: &str, _offset: u32, ty: Type) -> FieldDef {
        FieldDef {
            name: name.to_string(),
            ty,
            default: None,
            is_mut: true,
            is_static: false,
            decl_kw: true,
            is_const: false,
            visibility: Visibility::Private,
        }
    }

    /// 阶段 12a：接口方法槽映射确定性——排序稳定、同名不同 arity 分槽、去重。
    #[test]
    fn iface_slots_are_deterministic() {
        let keys = vec![
            ("Shape".to_string(), "area".to_string(), 0usize),
            ("Shape".to_string(), "scale".to_string(), 1usize),
            ("Named".to_string(), "area".to_string(), 0usize), // 不同接口同名 → 不同槽
            ("Shape".to_string(), "area".to_string(), 0usize), // 重复项去重
        ];
        let a = assign_iface_slots(&keys);
        // 字典序：(Named,area,0) < (Shape,area,0) < (Shape,scale,1)
        assert_eq!(a.get("Named.area$0"), Some(&0));
        assert_eq!(a.get("Shape.area$0"), Some(&1));
        assert_eq!(a.get("Shape.scale$1"), Some(&2));
        assert_eq!(a.len(), 3);
        // 任意输入顺序得到完全相同映射（确定性）。
        let mut rev = keys.clone();
        rev.reverse();
        assert_eq!(assign_iface_slots(&rev), a);
    }

    fn leaf(name: &str, fields: Vec<FieldDef>) -> ClassDef {
        ClassDef {
            visibility: Visibility::Public,
            name: name.to_string(),
            decl_order: 0,
            type_params: vec![],
            constraints: vec![],
            is_abstract: false,
            is_sealed: false,
            is_open: false,
            has_decl_attr: false,
            extends: None,
            implements: vec![],
            supertype_args: vec![],
            fields,
            init: None,
            inits: vec![],
            deinit: None,
            static_init: None,
            methods: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],
        }
    }

    #[test]
    fn registers_leaf_value_class() {
        let classes = vec![leaf(
            "Cell",
            vec![field("a", 0, Type::Int64), field("b", 8, Type::Int64)],
        )];
        let map = GcTypeMap::build_from_classes(&classes, true);
        assert_eq!(map.type_of(&Type::Struct("Cell".into(), vec![])), Some(5));
        let ref_ty = map.gc_wasm_ty(&Type::Struct("Cell".into(), vec![]));
        assert_eq!(
            ref_ty,
            ValType::Ref(RefType {
                nullable: false,
                heap_type: HeapType::Concrete(5)
            })
        );
        // w66b：叶子类也带 vtable 头（offset 0），字段随之后移：a@4、b@12。
        let cell = map.structs.get("Cell").expect("Cell registered");
        assert_eq!(
            cell.fields.iter().map(|f| (f.name.as_str(), f.offset)).collect::<Vec<_>>(),
            vec![("$vtable", 0), ("a", 4), ("b", 12)]
        );
        assert_eq!(map.field_index("Cell", 12), Some(2));
    }

    #[test]
    fn registers_inheritance_hierarchy_with_flattening() {
        let mut base = leaf("Base", vec![field("x", 0, Type::Int64)]);
        let mut child = leaf("Child", vec![field("y", 0, Type::Int64)]);
        child.extends = Some("Base".into());
        base.is_open = true;
        let classes = vec![base, child];
        let map = GcTypeMap::build_from_classes(&classes, true);
        let b = map.structs.get("Base").expect("Base registered");
        let c = map.structs.get("Child").expect("Child registered");
        // vtable 头（offset 0）+ 展平父字段 + 自身字段
        assert_eq!(b.type_index, 5);
        assert_eq!(c.type_index, 6);
        assert_eq!(c.super_type.as_deref(), Some("Base"));
        assert_eq!(b.fields.iter().map(|f| f.offset).collect::<Vec<_>>(), vec![0, 4]);
        assert_eq!(
            c.fields.iter().map(|f| (f.name.as_str(), f.offset)).collect::<Vec<_>>(),
            vec![("$vtable", 0), ("x", 4), ("y", 12)]
        );
        assert_eq!(c.size, 20);
        assert_eq!(map.field_index("Child", 12), Some(2));
        // 子类 ref 是父类 ref 的 subtype：两者都是 GC ref
        assert!(matches!(
            map.gc_wasm_ty(&Type::Struct("Child".into(), vec![])),
            ValType::Ref(_)
        ));
    }

    #[test]
    fn skips_non_value_and_interface_classes() {
        let stringy = leaf("S", vec![field("s", 0, Type::String)]);
        let mut iface = leaf("I", vec![field("a", 0, Type::Int64)]);
        iface.implements = vec!["Drawable".to_string()];
        // 接口实现类的子类同样整体回退
        let mut sub = leaf("Sub", vec![field("b", 0, Type::Int64)]);
        sub.extends = Some("I".into());
        let classes = vec![stringy, iface, sub];
        let map = GcTypeMap::build_from_classes(&classes, true);
        assert!(map.structs.is_empty());
        assert_eq!(map.gc_wasm_ty(&Type::Struct("Sub".into(), vec![])), ValType::I32);
    }

    #[test]
    fn disabled_when_gc_off() {
        let classes = vec![leaf("Cell", vec![field("a", 0, Type::Int64)])];
        let map = GcTypeMap::build_from_classes(&classes, false);
        assert!(map.structs.is_empty());
        assert_eq!(map.gc_wasm_ty(&Type::Struct("Cell".into(), vec![])), ValType::I32);
    }

    // ─── 任务包 #4（2.1a）：ArrayList<T_ref> 类型登记 ───

    fn al_ty(elem: Type) -> Type {
        Type::Struct("ArrayList".into(), vec![elem])
    }

    const PKG4_SRC: &str = r#"
func take(a: ArrayList<String>, b: ArrayList<Any>): Unit {}
main(): Int64 { return 0 }
"#;

    #[test]
    fn registers_arraylist_string_and_any() {
        let program = crate::pipeline::parse_source(PKG4_SRC).expect("parse ok");
        let map = GcTypeMap::build_with(&program, true, true, true);
        let string_al = al_ty(Type::String);
        let any_al = al_ty(Type::Struct("Any".into(), vec![]));
        let sidx = map.gc_arraylist_type_index(&string_al).expect("ArrayList<String> registered");
        let aidx = map.gc_arraylist_type_index(&any_al).expect("ArrayList<Any> registered");
        // 无 class：anybox=4, anyarray=5, string=6, StrArr=7 → refarr=8,
        // Any=9, String=10（阶段 6：String 后新增 `$GArr$Str`）。
        assert_eq!(map.any_box_type_index, Some(5));
        assert_eq!(map.any_array_type_index, Some(6));
        assert_eq!(map.string_type_index, Some(7));
        assert_eq!(map.string_array_type_index, Some(8));
        assert_eq!(map.gc_arraylist_ref_array_index(), Some(9));
        assert_eq!(aidx, 10);
        assert_eq!(sidx, 11);
        assert_eq!(map.gc_type_count, 8);
        // data 字段：Any 族复用 any_array；String 族用 $RefArr。
        let al = map.arraylists.get("Any").unwrap();
        assert_eq!(Some(al.data_type_index), map.any_array_type_index);
        assert_eq!(al.data_elem_box, map.any_box_type_index);
        let sl = map.arraylists.get("String").unwrap();
        assert_eq!(Some(sl.data_type_index), map.gc_arraylist_ref_array_index());
        assert_eq!(sl.data_elem_box, None);
        // 每个元素族 9 个助手，顺序确定（Any 在前）。
        let names = map.gc_arraylist_rt_names();
        assert_eq!(names.len(), 18);
        assert_eq!(names[0], "__gc_arraylist_new$Any");
        assert_eq!(names[8], "__gc_arraylist_grow$Any");
        assert_eq!(names[9], "__gc_arraylist_new$String");
        assert_eq!(map.gc_arraylist_rt_names(), names);
    }

    #[test]
    fn string_only_registers_nine_helpers() {
        let src = r#"func take(a: ArrayList<String>): Unit {}
main(): Int64 { return 0 }"#;
        let program = crate::pipeline::parse_source(src).expect("parse ok");
        let map = GcTypeMap::build_with(&program, true, true, true);
        let names = map.gc_arraylist_rt_names();
        assert_eq!(names.len(), 9, "single elem family = 9 helpers");
        for op in GC_ARRAYLIST_RT_OPS {
            assert!(names.iter().any(|n| n == &format!("__gc_arraylist_{}$String", op)));
        }
        assert!(map.gc_arraylist_ref_array_index().is_some());
    }

    #[test]
    fn disabling_string_drops_string_family_only() {
        let program = crate::pipeline::parse_source(PKG4_SRC).expect("parse ok");
        let mut map = GcTypeMap::build_with(&program, true, true, true);
        map.disable_string();
        assert!(map.gc_arraylist_type_index(&al_ty(Type::String)).is_none());
        assert!(map
            .gc_arraylist_type_index(&al_ty(Type::Struct("Any".into(), vec![])))
            .is_some());
        // 只剩 Any 族 → 不再需要 $RefArr，助手数 9。
        assert!(map.gc_arraylist_ref_array_index().is_none());
        assert_eq!(map.gc_arraylist_rt_names().len(), 9);
    }

    #[test]
    fn disabling_any_box_drops_any_family_only() {
        let program = crate::pipeline::parse_source(PKG4_SRC).expect("parse ok");
        let mut map = GcTypeMap::build_with(&program, true, true, true);
        map.disable_any_box();
        assert!(map
            .gc_arraylist_type_index(&al_ty(Type::Struct("Any".into(), vec![])))
            .is_none());
        assert!(map.gc_arraylist_type_index(&al_ty(Type::String)).is_some());
    }

    #[test]
    fn arraylist_scan_finds_constructor_type_args_and_locals() {
        let src = r#"
main(): Int64 {
    let xs = ArrayList<String>()
    return 0
}"#;
        let program = crate::pipeline::parse_source(src).expect("parse ok");
        let map = GcTypeMap::build_with(&program, true, true, true);
        assert!(map.gc_arraylist_type_index(&al_ty(Type::String)).is_some());
    }

    #[test]
    fn registers_string_array_after_string() {
        // 阶段 6（6b-1）：Array<String> → `$GArr$Str`，紧跟 String 类型。
        let src = r#"
main(): Int64 {
    let a: Array<String> = ["x", "y"]
    return a.size
}"#;
        let program = crate::pipeline::parse_source(src).expect("parse ok");
        let map = GcTypeMap::build_with(&program, true, true, true);
        let sidx = map.string_type_index.expect("string registered");
        assert_eq!(map.string_array_type_index, Some(sidx + 1));
        let arr_ty = Type::Array(Box::new(Type::String));
        assert_eq!(map.array_index_of(&arr_ty), Some(sidx + 1));
        assert!(matches!(map.gc_wasm_ty(&arr_ty), ValType::Ref(_)));
        // String 回退时 StrArr 一并消失。
        let mut m2 = map.clone();
        m2.disable_string();
        assert!(m2.string_array_type_index.is_none());
        assert!(m2.array_index_of(&arr_ty).is_none());
    }

    #[test]
    fn no_arraylist_types_when_gc_off() {
        let program = crate::pipeline::parse_source(PKG4_SRC).expect("parse ok");
        let map = GcTypeMap::build_with(&program, false, true, true);
        assert!(map.arraylists.is_empty());
        assert!(map.gc_arraylist_ref_array_index().is_none());
        assert!(map.gc_arraylist_rt_names().is_empty());
    }

    const PKG5_SRC: &str = r#"
func take(m: HashMap<String, Int64>, s: HashSet<String>): Unit {}
main(): Int64 { return 0 }
"#;

    #[test]
    fn registers_hashmap_and_hashset_ref_families() {
        let program = crate::pipeline::parse_source(PKG5_SRC).expect("parse ok");
        let map = GcTypeMap::build_with(&program, true, true, true);
        let map_ty = Type::Map(Box::new(Type::String), Box::new(Type::Int64));
        let set_ty = Type::Struct("HashSet".into(), vec![Type::String]);
        let hm = map.gc_hashmap_layout(&map_ty).expect("HashMap<String,Int64> registered");
        let hs = map.gc_hashset_layout(&set_ty).expect("HashSet<String> registered");
        // 无 class、无 ArrayList：anybox=4, anyarray=5, string=6, StrArr=7 →
        // hash ref arr=8，之后 (entry,map)@9,10 与 (entry,set)@11,12。
        assert_eq!(map.string_type_index, Some(7));
        assert_eq!(map.string_array_type_index, Some(8));
        assert_eq!(map.hash_ref_array_index(), Some(9));
        assert_eq!(hm.entry_type_index, 10);
        assert_eq!(hm.type_index, 11);
        assert_eq!(hs.entry_type_index, 12);
        assert_eq!(hs.type_index, 13);
        assert!(matches!(map.gc_wasm_ty(&map_ty), ValType::Ref(_)));
        assert!(matches!(map.gc_wasm_ty(&set_ty), ValType::Ref(_)));
        assert_eq!(map.gc_hashmap_rt_names().len(), 10);
        assert_eq!(map.gc_hashset_rt_names().len(), 8);
    }

    #[test]
    fn no_hash_containers_when_gc_off() {
        let program = crate::pipeline::parse_source(PKG5_SRC).expect("parse ok");
        let map = GcTypeMap::build_with(&program, false, true, true);
        assert!(map.hashmaps.is_empty());
        assert!(map.hashsets.is_empty());
        assert!(map.gc_hash_rt_names().is_empty());
    }

    // ─── 阶段 24a：接口实现类被安全网移出 GC 后 proto 必须回退 ───

    #[test]
    fn retreat_proto_when_impl_class_excluded() {
        let src = r#"
interface I { func f(): Int64 }
class D <: I { init() {} public func f(): Int64 { return 1 } }
class Plain { init() {} }
main(): Int64 { return 0 }
"#;
        let program = crate::pipeline::parse_source(src).expect("parse ok");
        let iface: HashSet<String> =
            program.interfaces.iter().map(|i| i.name.clone()).collect();
        assert!(iface.contains("I"));
        let build = |proto: bool| {
            GcTypeMap::build_from_classes_with(
                &program.classes,
                true,
                &HashSet::new(),
                true,
                true,
                &iface,
                proto,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
        };
        // proto 开启时 extends 指向接口的实现类 D 进入 GC 候选。
        let map0 = build(true);
        assert!(map0.structs.contains_key("D"), "D should be a GC candidate");

        // 动态回退：D 被安全网移出 GC → proto 关闭且 D 不再登记。
        let mut map = build(true);
        let mut excluded = HashSet::new();
        excluded.insert("D".to_string());
        assert!(map.retreat_proto_if_impl_excluded(&program, &excluded));
        assert!(!map.proto_iface);
        assert!(map.iface_names.is_empty());
        assert!(!map.structs.contains_key("D"));

        // 非实现类被移出不会触发 proto 回退。
        let mut map2 = build(true);
        let mut plain = HashSet::new();
        plain.insert("Plain".to_string());
        assert!(!map2.retreat_proto_if_impl_excluded(&program, &plain));
        assert!(map2.proto_iface);
    }
}
