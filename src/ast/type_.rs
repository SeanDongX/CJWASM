//! 仓颉类型 (与 cjc release/1.0 对齐)

use wasm_encoder::ValType;

/// 整数字面量的显式类型后缀（如 `1u8`、`1i64`）。
///
/// 词法器在扫描整数字面量时保留后缀信息，供语义分析判定该字面量的具体
/// 类型；无后缀的整数字面量仍按可适配任意整型的字面量处理（`Ty::IntLit`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntSuffix {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
}

impl IntSuffix {
    /// 后缀对应的仓颉整型。
    pub fn ty(self) -> Type {
        match self {
            IntSuffix::I8 => Type::Int8,
            IntSuffix::I16 => Type::Int16,
            IntSuffix::I32 => Type::Int32,
            IntSuffix::I64 => Type::Int64,
            IntSuffix::U8 => Type::UInt8,
            IntSuffix::U16 => Type::UInt16,
            IntSuffix::U32 => Type::UInt32,
            IntSuffix::U64 => Type::UInt64,
        }
    }

    /// 后缀类型对应的位宽（字节数 * 8）。
    pub fn bit_width(self) -> u32 {
        match self {
            IntSuffix::I8 | IntSuffix::U8 => 8,
            IntSuffix::I16 | IntSuffix::U16 => 16,
            IntSuffix::I32 | IntSuffix::U32 => 32,
            IntSuffix::I64 | IntSuffix::U64 => 64,
        }
    }

    /// 是否为无符号整数。
    pub fn is_unsigned(self) -> bool {
        matches!(
            self,
            IntSuffix::U8 | IntSuffix::U16 | IntSuffix::U32 | IntSuffix::U64
        )
    }
}

/// 浮点字面量的显式类型后缀（如 `1.5f16`、`2.0f32`、`3.0f64`）。
///
/// 词法器在扫描浮点字面量时保留后缀信息，供语义分析判定该字面量的具体
/// 类型（2.1.1.2(5)：算术运算符操作数须同类型，f16/f32/f64 互斥）；
/// 无后缀的浮点字面量按可适配任意浮点类型的字面量处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatSuffix {
    F16,
    F32,
    F64,
}

impl FloatSuffix {
    /// 后缀对应的仓颉浮点类型。
    pub fn ty(self) -> Type {
        match self {
            FloatSuffix::F16 => Type::Float16,
            FloatSuffix::F32 => Type::Float32,
            FloatSuffix::F64 => Type::Float64,
        }
    }
}

/// 仓颉语言类型 (与 cjc release/1.0 对齐)
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Type {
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
    Rune,
    Bool,
    Nothing,
    Unit,
    /// 字符串类型 (指针, 在内存中存储)
    String,
    /// 数组类型 Array<T>
    Array(Box<Type>),
    /// 值类型定长数组 VArray<T, $N>。
    ///
    /// 第二个字段为编译期长度（仅能静态识别出的整数字面量；常量名/常量表达式
    /// 等无法在本地求值时记为 None）。语义分析据此判定 2.1.12 系列规则；
    /// 代码生成阶段将其视作 [`Type::Array`]（二者 WASM 表示一致）。
    VArray(Box<Type>, Option<i64>),
    /// 结构体类型 (可选类型实参，如 Point 或 Pair<Int64,String>)
    Struct(String, Vec<Type>),
    /// 元组类型 (T1, T2, ...)
    Tuple(Vec<Type>),
    /// 范围类型 (start..end 或 start..=end)
    /// 内存布局: [start: i64][end: i64][inclusive: i32] = 20 bytes
    Range,
    /// 函数类型 (param_types) -> return_type，用于 Lambda
    /// 在 WASM 中以 i32 函数表索引表示
    Function {
        params: Vec<Type>,
        ret: Box<Option<Type>>,
    },
    /// Option<T> 类型
    Option(Box<Type>),
    /// Result<T, E> 类型
    Result(Box<Type>, Box<Type>),
    /// 切片类型 Slice<T>，引用数组子区间 [ptr, len]
    Slice(Box<Type>),
    /// Map 类型 Map<K, V>
    Map(Box<Type>, Box<Type>),
    /// 泛型类型参数 (如 T)，仅在泛型定义体内使用，单态化时替换为具体类型
    TypeParam(String),
    /// P2: This 类型 - 表示当前类的类型，用于链式调用
    /// 在类方法中，This 会被解析为当前类的类型
    This,
    /// P1: 限定类型 - 模块化类型引用，如 pkg.Module.Type
    Qualified(Vec<String>), // 路径段，如 ["pkg", "Module", "Type"]
}

impl Type {
    /// 转换为 WASM 值类型
    pub fn to_wasm(&self) -> ValType {
        match self {
            Type::Int8 => ValType::I32,
            Type::Int16 => ValType::I32,
            Type::Int32 => ValType::I32,
            Type::Int64 => ValType::I64,
            Type::IntNative => ValType::I64,
            Type::UInt8 => ValType::I32,
            Type::UInt16 => ValType::I32,
            Type::UInt32 => ValType::I32,
            Type::UInt64 => ValType::I64,
            Type::UIntNative => ValType::I64,
            Type::Float16 => ValType::F32,
            Type::Float32 => ValType::F32,
            Type::Float64 => ValType::F64,
            Type::Rune => ValType::I32,
            Type::Bool => ValType::I32,
            // Nothing 无值；在 cast / Option<Nothing> 等泛化上下文中以 i32 占位（与对象引用一致）
            Type::Nothing => ValType::I32,
            // Unit 作为字段/参数存储时以 i32 占位（与 () 的运行时表示一致）
            Type::Unit => ValType::I32,
            Type::String => ValType::I32,
            Type::Array(_) => ValType::I32,
            Type::VArray(_, _) => ValType::I32,
            Type::Tuple(_) => ValType::I32,
            Type::Struct(..) => ValType::I32,
            Type::Range => ValType::I32,
            Type::Function { .. } => ValType::I32,
            Type::Option(_) => ValType::I32,
            Type::Result(_, _) => ValType::I32,
            Type::Slice(_) => ValType::I32,
            Type::Map(_, _) => ValType::I32,
            Type::TypeParam(_) => {
                ValType::I32 // 未单态化的泛型参数视为对象引用（i32 指针）
            }
            Type::This => ValType::I32, // This 类型表示类对象，使用指针
            Type::Qualified(_) => ValType::I32, // 限定类型通常是类或结构体
        }
    }

    /// 获取类型在内存中的大小 (字节)
    pub fn size(&self) -> u32 {
        match self {
            Type::Int8 | Type::UInt8 => 1,
            Type::Int16 | Type::UInt16 => 2,
            Type::Int32 | Type::UInt32 | Type::Bool | Type::Rune => 4,
            Type::Int64 | Type::UInt64 | Type::IntNative | Type::UIntNative => 8,
            // w112b：Float16 在 WASM 存储层以 f32（4 字节）表示（字段/元组/容器槽均按
            // f32 存取）。此前按 binary16 的 2 字节计布局，导致「Float16 字段后紧跟另一
            // 字段」时偏移重叠（f32.store 覆盖后续字段，读回 0.0）。值语义布局须与存取
            // 宽度一致，故计 4 字节。
            Type::Float16 => 4,
            Type::Float32 => 4,
            Type::Float64 => 8,
            Type::Nothing => 0,
            Type::Unit => 0,
            Type::String => 4,
            Type::Array(_) => 4,
            Type::VArray(_, _) => 4,
            Type::Tuple(_) => 4,
            Type::Struct(..) => 4,
            Type::Range => 4,
            Type::Function { .. } => 4,
            Type::Option(_) => 4,
            Type::Result(_, _) => 4,
            Type::Slice(_) => 4,
            Type::Map(_, _) => 4,
            Type::TypeParam(_) => 4, // 未单态化泛型参数视为对象指针（4 字节）
            Type::This => 4,         // This 类型表示类对象指针
            Type::Qualified(_) => 4, // 限定类型通常是类或结构体指针
        }
    }

    /// 获取 Range 类型在堆上的实际大小
    pub fn range_heap_size() -> u32 {
        20
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_encoder::ValType;

    #[test]
    fn test_to_wasm_all_types() {
        assert_eq!(Type::Int8.to_wasm(), ValType::I32);
        assert_eq!(Type::Int64.to_wasm(), ValType::I64);
        assert_eq!(Type::Float32.to_wasm(), ValType::F32);
        assert_eq!(Type::Float64.to_wasm(), ValType::F64);
        assert_eq!(Type::String.to_wasm(), ValType::I32);
        assert_eq!(Type::Array(Box::new(Type::Int64)).to_wasm(), ValType::I32);
        assert_eq!(Type::Option(Box::new(Type::Int64)).to_wasm(), ValType::I32);
    }

    #[test]
    fn test_to_wasm_nothing_as_i32() {
        // Nothing 在 cast / Option<Nothing> 等泛化上下文以 i32 占位（与对象引用一致）
        assert_eq!(Type::Nothing.to_wasm(), ValType::I32);
    }

    #[test]
    fn test_to_wasm_unit_as_i32() {
        // Unit 兼容降级为 i32（w3d: 表达式语境中 Unit 需要有 wasm 表示）
        assert_eq!(Type::Unit.to_wasm(), ValType::I32);
    }

    #[test]
    fn test_to_wasm_typeparam() {
        // 未单态化的 TypeParam 视为对象指针 (i32)
        assert_eq!(Type::TypeParam("T".to_string()).to_wasm(), ValType::I32);
    }

    #[test]
    fn test_size_all_types() {
        assert_eq!(Type::Int8.size(), 1);
        assert_eq!(Type::Int64.size(), 8);
        assert_eq!(Type::Float16.size(), 4);
        assert_eq!(Type::Float32.size(), 4);
        assert_eq!(Type::Float64.size(), 8);
        assert_eq!(Type::Unit.size(), 0);
        assert_eq!(Type::String.size(), 4);
    }

    /// w112b：Float16 在 WASM 存储层是 f32（4 字节）。布局宽度必须与
    /// `to_wasm()`（F32）、字段存取（f32.load/store）一致，否则「Float16
    /// 字段后紧跟其它字段」时偏移按 2 字节计算会重叠、读回 0.0。
    #[test]
    fn test_w112b_float16_layout_width_matches_f32_storage() {
        assert_eq!(Type::Float16.to_wasm(), ValType::F32);
        assert_eq!(Type::Float16.size(), Type::Float32.size());
        // 结构体布局：Float16 占 4 字节，后一字段偏移为 4。
        let fields = vec![
            crate::ast::FieldDef {
                name: "f".to_string(),
                ty: Type::Float16,
                default: None,
                is_mut: false,
                is_static: false,
                visibility: crate::ast::Visibility::Public,
                decl_kw: false,
                is_const: false,
            },
            crate::ast::FieldDef {
                name: "g".to_string(),
                ty: Type::Float32,
                default: None,
                is_mut: false,
                is_static: false,
                visibility: crate::ast::Visibility::Public,
                decl_kw: false,
                is_const: false,
            },
        ];
        let mut offset = 0u32;
        let mut offsets = Vec::new();
        for f in &fields {
            offsets.push((f.name.clone(), offset));
            offset += f.ty.size();
        }
        assert_eq!(offsets, vec![("f".to_string(), 0), ("g".to_string(), 4)]);
        assert_eq!(offset, 8);
    }

    #[test]
    fn test_size_typeparam_default() {
        // 未单态化的 TypeParam 视为对象指针（4 字节）
        assert_eq!(Type::TypeParam("T".to_string()).size(), 4);
    }

    #[test]
    fn test_range_heap_size() {
        assert_eq!(Type::range_heap_size(), 20);
    }

    #[test]
    fn test_to_wasm_more_types() {
        assert_eq!(Type::Int16.to_wasm(), ValType::I32);
        assert_eq!(Type::Int32.to_wasm(), ValType::I32);
        assert_eq!(Type::IntNative.to_wasm(), ValType::I64);
        assert_eq!(Type::UInt8.to_wasm(), ValType::I32);
        assert_eq!(Type::UInt64.to_wasm(), ValType::I64);
        assert_eq!(Type::Float16.to_wasm(), ValType::F32);
        assert_eq!(Type::Rune.to_wasm(), ValType::I32);
        assert_eq!(Type::Bool.to_wasm(), ValType::I32);
        assert_eq!(Type::Tuple(vec![Type::Int64, Type::Float64]).to_wasm(), ValType::I32);
        assert_eq!(Type::Struct("Point".to_string(), vec![]).to_wasm(), ValType::I32);
        assert_eq!(Type::Range.to_wasm(), ValType::I32);
        assert_eq!(
            Type::Function {
                params: vec![Type::Int64],
                ret: Box::new(Some(Type::Bool)),
            }
            .to_wasm(),
            ValType::I32
        );
        assert_eq!(
            Type::Result(Box::new(Type::Int64), Box::new(Type::String)).to_wasm(),
            ValType::I32
        );
        assert_eq!(Type::Slice(Box::new(Type::Int64)).to_wasm(), ValType::I32);
        assert_eq!(
            Type::Map(Box::new(Type::String), Box::new(Type::Int64)).to_wasm(),
            ValType::I32
        );
        assert_eq!(Type::This.to_wasm(), ValType::I32);
        assert_eq!(
            Type::Qualified(vec!["pkg".to_string(), "Mod".to_string()]).to_wasm(),
            ValType::I32
        );
    }

    #[test]
    fn test_size_more_types() {
        assert_eq!(Type::Int16.size(), 2);
        assert_eq!(Type::UInt16.size(), 2);
        assert_eq!(Type::Int32.size(), 4);
        assert_eq!(Type::UInt32.size(), 4);
        assert_eq!(Type::Bool.size(), 4);
        assert_eq!(Type::Rune.size(), 4);
        // w112b：Float16 在 WASM 存储层为 f32（4 字节），布局宽度随存储宽度。
        assert_eq!(Type::Float16.size(), 4);
        assert_eq!(Type::Float32.size(), 4);
        assert_eq!(Type::Nothing.size(), 0);
        assert_eq!(Type::Array(Box::new(Type::Int64)).size(), 4);
        assert_eq!(Type::Tuple(vec![Type::Int64, Type::Int64]).size(), 4);
        assert_eq!(Type::Struct("Point".to_string(), vec![]).size(), 4);
        assert_eq!(Type::Range.size(), 4);
        assert_eq!(
            Type::Function {
                params: vec![],
                ret: Box::new(None),
            }
            .size(),
            4
        );
        assert_eq!(Type::Option(Box::new(Type::Int64)).size(), 4);
        assert_eq!(
            Type::Result(Box::new(Type::Int64), Box::new(Type::String)).size(),
            4
        );
        assert_eq!(Type::Slice(Box::new(Type::Int64)).size(), 4);
        assert_eq!(
            Type::Map(Box::new(Type::String), Box::new(Type::Int64)).size(),
            4
        );
        assert_eq!(Type::This.size(), 4);
        assert_eq!(Type::Qualified(vec!["a".to_string()]).size(), 4);
    }
}
