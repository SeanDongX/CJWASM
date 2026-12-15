//! CHIR (Cangjie High-level IR) - 中间表示层
//!
//! CHIR 是 AST 和 WASM 之间的中间表示，提供完整的类型信息和符号解析。
//!
//! 架构: AST → CHIR → WASM
//!
//! CHIR 的优势:
//! - 每个表达式都有完整的类型信息（AST 类型 + WASM 类型）
//! - 所有符号都已解析（函数索引、局部变量索引、字段偏移）
//! - 类型转换显式表示，便于生成正确的 WASM 指令
//! - 便于添加优化 Pass

pub mod types;
pub mod srcmap;
pub mod builder;
pub mod gc;
pub mod type_inference;
pub mod lower_expr;
pub mod lower_stmt;
pub mod lower;
pub mod optimize;

#[cfg(test)]
mod w112a_tests;

pub use types::*;
pub use builder::CHIRBuilder;
pub use gc::{GcTypeMap, GcStructLayout, GcField, GcArrayLayout, GcArrayListLayout,
    GcHashMapLayout, GcHashSetLayout, GC_TYPE_BASE,
    AL_FIELD_LEN, AL_FIELD_CAP, AL_FIELD_DATA, AL_FIELD_MODCOUNT, GC_ARRAYLIST_RT_OPS,
    HM_FIELD_SIZE, HM_FIELD_CAP, HM_FIELD_DATA, HM_FIELD_MODCOUNT, HM_FIELD_ORDER,
    HM_FIELD_ORDCAP, HM_FIELD_ORDLEN, HME_FIELD_HASH, HME_FIELD_KEY, HME_FIELD_VAL,
    GC_HASHMAP_RT_OPS, GC_HASHSET_RT_OPS,
    ANY_BOX_FIELD_TAG, ANY_BOX_FIELD_I32, ANY_BOX_FIELD_I64, ANY_BOX_FIELD_F32,
    ANY_BOX_FIELD_F64, ANY_BOX_FIELD_REF, ANY_BOX_FIELD_COUNT};
pub use type_inference::TypeInferenceContext;
pub use lower::{lower_program, lower_function};
