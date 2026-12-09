//! CHIR → WASM 代码生成

use crate::chir::{
    CHIRExpr, CHIRExprKind, CHIRStmt, CHIRBlock, CHIRFunction, CHIRProgram,
    CHIRLValue,
};
use crate::ast::{BinOp, UnaryOp, Type};
use wasm_encoder::{
    BlockType, CodeSection, EntityType, ExportKind, ExportSection, FunctionSection,
    GlobalSection, GlobalType, ImportSection, Instruction, MemArg, MemorySection,
    MemoryType, Module, TypeSection, ValType, ConstExpr,
};
use std::collections::HashMap;

// ─── WASI 导入配置 ───────────────────────────────────────────────────────────

/// WASI fd_write: (fd: i32, iovs_ptr: i32, iovs_len: i32, nwritten_ptr: i32) -> i32
const WASI_FD_WRITE_PARAMS: &[ValType] = &[ValType::I32, ValType::I32, ValType::I32, ValType::I32];
const WASI_FD_WRITE_RESULTS: &[ValType] = &[ValType::I32];

/// WASI proc_exit: (code: i32) -> !
const WASI_PROC_EXIT_PARAMS: &[ValType] = &[ValType::I32];
const WASI_PROC_EXIT_RESULTS: &[ValType] = &[];

/// 导入函数的 WASM 函数索引（在所有用户函数之前）
#[allow(dead_code)]
const IDX_FD_WRITE: u32 = 0;
#[allow(dead_code)]
const IDX_PROC_EXIT: u32 = 1;
#[allow(dead_code)]
const IDX_CLOCK_TIME_GET: u32 = 2;
#[allow(dead_code)]
const IDX_RANDOM_GET: u32 = 3;
const IMPORT_COUNT: u32 = 4;

/// 内存起始页（1页 = 64 KiB）
const MEMORY_PAGES_MIN: u64 = 4; // 256KB 初始容量（覆盖绝大多数一次性运行）
/// 最大页数：__alloc 在容量不足时按需 memory.grow，最多可长到 8192 页 = 512MB
///（w80b：原 256 页 = 16MB 过于保守，线性堆大拼接会触顶 trap；512MB 覆盖大字符串
/// 拼接探针。wasmtime 默认允许该上限。）
const MEMORY_PAGES_MAX: u64 = 8192;

// ─── I/O 内存布局 ─────────────────────────────────────────────────────────────

/// iovec 结构体偏移（8 字节：buf_ptr[0..4] + buf_len[4..8]）
const IOVEC_OFFSET: i32 = 64;
/// fd_write nwritten 输出指针偏移
const NWRITTEN_OFFSET: i32 = 72;
/// 数据段起始地址（w183a：前 2048 字节保留——I/O 缓冲区在前 128 字节，
/// 其余空档使数据/堆指针恒 `>= ENUM_DISC_LIMIT`=2048，从而无载荷枚举的内联
/// 判别值（`[0, 变体数)` ≤ 2048）与任何指针天然不相交）。
const DATA_SECTION_BASE: u32 = crate::chir::lower_expr::ENUM_DISC_LIMIT as u32;

// ─── 运行时助手函数名 ─────────────────────────────────────────────────────────

const RT_PRINTLN_I64:   &str = "__rt_println_i64";
const RT_PRINT_I64:     &str = "__rt_print_i64";
const RT_PRINTLN_STR:   &str = "__rt_println_str";
const RT_PRINT_STR:     &str = "__rt_print_str";
const RT_PRINTLN_BOOL:  &str = "__rt_println_bool";
const RT_PRINT_BOOL:    &str = "__rt_print_bool";
const RT_PRINTLN_EMPTY: &str = "__rt_println_empty";
// w59b：stderr（fd=2）字符串打印助手，用于未捕获异常文本与 eprintln。
const RT_EPRINT_STR:    &str = "__rt_eprint_str";
const RT_EPRINTLN_STR:  &str = "__rt_eprintln_str";
// w59b：哈希容器扩容助手（负载因子 ≥ 0.75 时桶数翻倍并 rehash）。
const RT_HASHMAP_GROW:  &str = "__hashmap_grow";
const RT_HASHSET_GROW:  &str = "__hashset_grow";
const RT_HASHMAP_GROW_STR: &str = "__hashmap_grow_str";
const RT_ALLOC: &str = "__alloc";
const RT_MATH_SIN: &str = "sin";
const RT_MATH_COS: &str = "cos";
const RT_MATH_TAN: &str = "tan";
const RT_MATH_EXP: &str = "exp";
const RT_MATH_LOG: &str = "log";
const RT_MATH_POW: &str = "pow";
/// w85b（D10）：双参 atan2(y, x)，四象限反正切（追加于 RT_NAMES 尾部）。
const RT_MATH_ATAN2: &str = "atan2";
const RT_I64_TO_STR: &str = "__i64_to_str";
const RT_F64_INT_STR: &str = "__f64_int_str";
const RT_BOOL_TO_STR: &str = "__bool_to_str";
const RT_STR_TO_I64: &str = "__str_to_i64";
const RT_STR_CONCAT: &str = "__str_concat";
const RT_F64_TO_STR: &str = "__f64_to_str";
const RT_NOW: &str = "now";
const RT_RANDOM_INT64: &str = "randomInt64";
const RT_RANDOM_FLOAT64: &str = "randomFloat64";
const RT_STR_CONTAINS: &str = "__str_contains";
const RT_STR_STARTS_WITH: &str = "__str_starts_with";
const RT_STR_ENDS_WITH: &str = "__str_ends_with";
const RT_STR_TRIM: &str = "__str_trim";
const RT_STR_TO_ARRAY: &str = "__str_to_array";
const RT_STR_INDEX_OF: &str = "__str_index_of";
const RT_STR_REPLACE: &str = "__str_replace";
const RT_POW_I64: &str = "__pow_i64";
const RT_POW_F64: &str = "__pow_f64";
const RT_STR_REPEAT: &str = "__str_repeat";
// w52b: String.indexOf(UInt8) / lastIndexOf 余项（追加于末尾，保持既有助手索引稳定）
const RT_STR_INDEX_OF_BYTE: &str = "__str_index_of_byte";
const RT_STR_LAST_INDEX_OF: &str = "__str_last_index_of";
const RT_STR_LAST_INDEX_OF_BYTE: &str = "__str_last_index_of_byte";
// w54a: Array API 余项（追加于末尾，保持既有助手索引稳定）
const RT_ARR_INDEX_OF: &str = "__arr_index_of";
const RT_ARR_INDEX_OF_F: &str = "__arr_index_of_f";
const RT_ARR_SLICE: &str = "__arr_slice";
const RT_ARR_CONCAT: &str = "__arr_concat";
/// w67d：数组切片边界守卫（越界抛 IndexOutOfBoundsException，消息对齐 cjc）。
const RT_ARR_SLICE_GUARD: &str = "__arr_slice_guard";
/// w67d：HashSet<struct> 元素按用户 hashCode/operator == 去重与查找。
const RT_HASHSET_ADD_STRUCT: &str = "__hashset_add_struct";
const RT_HASHSET_CONTAINS_STRUCT: &str = "__hashset_contains_struct";
const RT_HASHSET_REMOVE_STRUCT: &str = "__hashset_remove_struct";
// w67c: 内层数组展平（Array<Array<T>>.flatten）。
const RT_ARR_FLAT: &str = "__arr_flat";
// w67c: 柯里化 zip(b)(a) 的双数组配对（Array<T> × Array<R> → Array<(T,R)>）。
const RT_ARR_ZIP: &str = "__arr_zip";
// w70b（项 1）：zip(b) 部分应用闭包的调用目标 —— 从闭包环境取出 b 与元素宽度，
// 调用 __arr_zip(a, b, esize_a, esize_b)。
const RT_ZIP_CURRIED: &str = "__zip_curried";
// w70b（项 3）：HashMap.toArray() → Array<(K,V)>（插入序键表 + 当前值）。
const RT_HASHMAP_TO_ARRAY: &str = "__hashmap_to_array";
// w72a（D5）：HashMap 以「实现 Hashable 的 struct」为键 —— put/get/contains/remove
// 走用户 hashCode/operator ==（桶内按值为指针，查找用全表扫描 operator == 判定）。
const RT_HASHMAP_PUT_STRUCT: &str = "__hashmap_put_struct";
const RT_HASHMAP_GET_STRUCT: &str = "__hashmap_get_struct";
const RT_HASHMAP_CONTAINS_STRUCT: &str = "__hashmap_contains_struct";
const RT_HASHMAP_REMOVE_STRUCT: &str = "__hashmap_remove_struct";
/// w146b：用户键 contains/get/remove 带 hashCode 预筛的哈希桶查找。
/// `(map:i32, key:i64, hash:i64, hash_fn:i32, eq_fn:i32, mode:i32) -> i64`，
/// 返回命中桶地址（0=未命中）；mode 0=contains、1=get、2=remove（清占用位）。
const RT_HASHMAP_STRUCT_HASHOP: &str = "__hashmap_struct_hashop";
/// w146b：HashSet 用户元素 contains 带 hashCode 预筛的哈希桶查找。
/// `(set:i32, val:i64, hash:i64, hash_fn:i32, eq_fn:i32, mode:i32) -> i64`，
/// 返回命中桶地址（0=未命中）；mode 0=contains、2=remove（清占用位）。
const RT_HASHSET_STRUCT_HASHOP: &str = "__hashset_struct_hashop";
// w74b（D5）：Option<Int64> 等 i64 载荷 Option 作 HashMap 键的哈希/相等助手。
// 与 w72a 的 struct 键助手复用同一套桶操作（键槽存 Option 盒指针，查找经
// call_indirect 派发到 __option_eq_i64；put 的桶选择用 __option_hash_i64）。
const RT_OPTION_HASH_I64: &str = "__option_hash_i64";
const RT_OPTION_EQ_I64: &str = "__option_eq_i64";
// w75b（项 3）：Option<String> 键按字符串内容哈希/相等；Option<class> 键按
// 对象指针（载荷即对象指针）哈希/相等。
const RT_OPTION_HASH_STR: &str = "__option_hash_str";
const RT_OPTION_EQ_STR: &str = "__option_eq_str";
const RT_OPTION_HASH_PTR: &str = "__option_hash_ptr";
const RT_OPTION_EQ_PTR: &str = "__option_eq_ptr";
// w94a：Option<值类型载荷> 作 HashMap/HashSet 键的哈希/相等助手。
// 载荷按声明值类型宽度存放在盒 offset 4：i32 族/Bool/Rune（4B）、Float32（4B）、
// Float64（8B）。None 固定哈希 0；Some 按对应 Wasm 标量比较（浮点用 Wasm 原生
// == 语义，与 cjc 一致：NaN != NaN，-0.0 == 0.0）。
const RT_OPTION_HASH_I32: &str = "__option_hash_i32";
const RT_OPTION_EQ_I32: &str = "__option_eq_i32";
const RT_OPTION_HASH_F32: &str = "__option_hash_f32";
const RT_OPTION_EQ_F32: &str = "__option_eq_f32";
const RT_OPTION_HASH_F64: &str = "__option_hash_f64";
const RT_OPTION_EQ_F64: &str = "__option_eq_f64";
// w104b：Float16 二元算术结果按 half 精度舍回（f32 → binary16 可表示值 → f32）。
const RT_F16_ROUND: &str = "__f16_round";
// w94a：HashSet<用户键> 的插入序元素快照（ord 表 + contains_struct 判存活）。
const RT_HASHSET_ITER_ARRAY: &str = "__hashset_iter_array";
// w156：Iterable/Collection 接口静态类型 for-in 的 RT 接收者快照——运行期对象
// 可能是 RT ArrayList（无 RTTI 头，[len@0][cap@4][data@8][mod@12]）或 HashSet/
// 原生数组。先按 HashSet 壳启发式分流，再按 ArrayList 布局拷贝元素；其余交给
// __hashset_iter_array（其数组通道处理原生数组/Map.keys 视图）。
const RT_IFACE_ITER_ARRAY: &str = "__iface_iter_array";
// w158c：std 容器接口运行期判型 `__iface_kind(obj: i32) -> i32`。读取内建 RT
// 容器/数组的布局特征（构造器写入的 magic + 头部形状；用户 RTTI 对象排除）
// 返回接口能力位。位常量须与 src/chir/lower_expr.rs 的 STD_IFACE_* 一致。
const RT_IFACE_KIND: &str = "__iface_kind";
// w168a：std.random.Random(seed) —— MT19937-64 逐值对齐 cjc。
//   __random_new(seed: i64) -> i32：分配 2520B 状态块（mti@0，mt[312]@8..），
//   按标准 init_genrand64 初始化（mt[0]=seed，
//   mt[i]=6364136223846793005*(mt[i-1]^(mt[i-1]>>62))+i），mti=312。
//   __random_next(ptr: i32) -> i64：mti>=312 时先 twist（312 轮），再取
//   mt[mti++] 做标准 64 位 temper 输出。
const RT_RANDOM_NEW: &str = "__random_new";
const RT_RANDOM_NEXT: &str = "__random_next";
// w169a：带 upper 实参的 Random 抽取（cjc 1.0.5 逐值实测口径）：
//   __random_next_upper(ptr: i32, upper: i64, mask: i64, signbit: i64) -> i64
//   无符号：v = nextBits(bits)（temper 值低位截断）；返回 v % upper（无阈值）。
//   有符号：v 的符号位为 1 时重抽；否则 v % upper。
const RT_RANDOM_NEXT_UPPER: &str = "__random_next_upper";
// w175a：Random.nextBits(bits: UInt64) -> UInt64（cjc 1.0.5 逐值实测）：
//   bits==0 → IllegalArgumentException("Bits cannot be 0.")；
//   bits>64 → IllegalArgumentException("Bits must be less than or equal to 64.")；
//   否则返回 next(ptr) 的**低** bits 位（bits==64 即完整 u64）。
//   校验先于抽取（错误调用不消耗 MT 状态）。
const RT_RANDOM_NEXT_BITS: &str = "__random_next_bits";
// w175a：Random.nextGaussianFloat64/Float32/Float16（cjc 1.0.5 Box-Muller 逐值反解）：
//   `__random_gauss(ptr: i32, mean: f64, sigma: f64) -> f64`。
//   首次调用取 u1,u2 = nextBits(53)/2^53，制造 mag=sqrt(-2*ln u1)，
//   返回 mean+sigma*mag*sin(2πu2)，并把 mag*cos(2πu2) 缓存到状态块
//   （have@2504, cache@2512）；下次调用直接取缓存并清标志。
//   Float32/Float16 变体在 lowering 侧把本函数结果窄化（cjc 同样以 f64 计算）。
const RT_RANDOM_GAUSS: &str = "__random_gauss";
// w168a：@OverflowWrapping 下的整数幂（平方-乘，i64 乘法自然模 2^64 回绕）。
const RT_POW_I64_WRAP: &str = "__pow_i64_wrap";
// 构造器 magic（HashMap @28 / HashSet @40 / ArrayList modCount@12 高字节）。
const IFACE_MAGIC_MAP: i32 = 0x4D415021;
const IFACE_MAGIC_SET: i32 = 0x53455421;
const IFACE_MAGIC_LIST_MASK: i32 = 0xFF0000_00u32 as i32;
const IFACE_MAGIC_LIST_VAL: i32 = 0x4C00_0000u32 as i32;
const IFACE_BIT_ITER: i32 = 1;
const IFACE_BIT_COLL: i32 = 2;
const IFACE_BIT_SET: i32 = 4;
const IFACE_BIT_LIST: i32 = 8;
const IFACE_BIT_MAP: i32 = 16;
const IFACE_BIT_EQCOLL: i32 = 32;
// w158c：Map.keys() 快照数组的前置 4 字节标记（数组指针 -4），供
// __iface_kind 识别 `EquatableCollection`（cjc：keys() is EquatableCollection=true，
// 普通 Array 为 false）。values() 快照写 0。
const IFACE_MAGIC_KEYS: i32 = 0x4B45_5953u32 as i32;
// w95a：HashSet<String> 按内容去重的扩容/插入/判定/删除（对照 __hashmap_*_str）。
const RT_HASHSET_GROW_STR: &str = "__hashset_grow_str";
const RT_HASHSET_ADD_STR: &str = "__hashset_add_str";
const RT_HASHSET_CONTAINS_STR: &str = "__hashset_contains_str";
const RT_HASHSET_REMOVE_STR: &str = "__hashset_remove_str";
// w78b（项 2）：String.hashCode() —— 与 cjc 1.0.5 一致的 wyhash（seed=0，secret 为
// 标准 _wyp[4]），对 UTF-8 字节求 64 位哈希。
const RT_STR_WYHASH: &str = "__str_wyhash";
// w54c: 无符号 i64 → 字符串（UInt64/UIntNative 打印）
const RT_U64_TO_STR: &str = "__u64_to_str";
// w54b: String API / 迭代 / 插值余项（追加于末尾，保持既有助手索引稳定）
const RT_STR_SPLIT: &str = "__str_split";
const RT_STR_SUBSTRING: &str = "__str_substring";
const RT_STR_PAD_START: &str = "__str_pad_start";
const RT_STR_PAD_END: &str = "__str_pad_end";
const RT_STR_ASCII_LOWER: &str = "__str_ascii_lower";
const RT_STR_ASCII_UPPER: &str = "__str_ascii_upper";
const RT_STR_COUNT: &str = "__str_count";
const RT_STR_COMPARE: &str = "__str_compare";
const RT_STR_LINES: &str = "__str_lines";
const RT_STR_BYTE_AT: &str = "__str_byte_at";
const RT_RUNE_TO_STR: &str = "__rune_to_str";
// w62b：编码偏移处的 UTF-8 字符（Rune 码点），供 String.runes() 迭代使用。
const RT_STR_RUNE_AT: &str = "__str_rune_at";
// w55c: HashMap<String,_> 内容哈希（键按字符串内容哈希，桶遍历用 __checked_str_eq 比较）
const RT_STR_HASH: &str = "__str_hash";
const RT_HASHMAP_PUT_STR: &str = "__hashmap_put_str";
const RT_HASHMAP_GET_STR: &str = "__hashmap_get_str";
const RT_HASHMAP_CONTAINS_STR: &str = "__hashmap_contains_str";
// Collection runtime functions
const RT_ARRAYLIST_NEW: &str = "__arraylist_new";
const RT_ARRAYLIST_APPEND: &str = "__arraylist_append";
const RT_ARRAYLIST_GET: &str = "__arraylist_get";
const RT_ARRAYLIST_SET: &str = "__arraylist_set";
// w86a（项 2）：checked 模式下带越界检查的 ArrayList 下标读/写。
const RT_ARRAYLIST_GET_CHK: &str = "__arraylist_get_chk";
const RT_ARRAYLIST_SET_CHK: &str = "__arraylist_set_chk";
const RT_ARRAYLIST_REMOVE: &str = "__arraylist_remove";
const RT_ARRAYLIST_SIZE: &str = "__arraylist_size";
const RT_HASHMAP_NEW: &str = "__hashmap_new";
const RT_HASHMAP_PUT: &str = "__hashmap_put";
const RT_HASHMAP_GET: &str = "__hashmap_get";
const RT_HASHMAP_CONTAINS: &str = "__hashmap_contains";
const RT_HASHMAP_REMOVE: &str = "__hashmap_remove";
const RT_HASHMAP_SIZE: &str = "__hashmap_size";
const RT_HASHSET_NEW: &str = "__hashset_new";
const RT_HASHSET_ADD: &str = "__hashset_add";
const RT_HASHSET_CONTAINS: &str = "__hashset_contains";
const RT_HASHSET_SIZE: &str = "__hashset_size";
// w56d: 容器方法余项
const RT_ARRAYLIST_INSERT: &str = "__arraylist_insert";
const RT_HASHMAP_REMOVE_STR: &str = "__hashmap_remove_str";
const RT_HASHSET_REMOVE: &str = "__hashset_remove";
const RT_HASHMAP_KEYS: &str = "__hashmap_keys";
// w31a: 检查模式运行时助手（追加在末尾，保持已有助手索引稳定）
const RT_CHK_ADD_I32: &str = "__checked_add_i32";
const RT_CHK_SUB_I32: &str = "__checked_sub_i32";
const RT_CHK_MUL_I32: &str = "__checked_mul_i32";
const RT_CHK_ADD_I64: &str = "__checked_add_i64";
const RT_CHK_SUB_I64: &str = "__checked_sub_i64";
const RT_CHK_MUL_I64: &str = "__checked_mul_i64";
const RT_CHK_ADDU_I32: &str = "__checked_addu_i32";
const RT_CHK_SUBU_I32: &str = "__checked_subu_i32";
const RT_CHK_MULU_I32: &str = "__checked_mulu_i32";
const RT_CHK_ADDU_I64: &str = "__checked_addu_i64";
const RT_CHK_SUBU_I64: &str = "__checked_subu_i64";
const RT_CHK_MULU_I64: &str = "__checked_mulu_i64";
const RT_CHK_STR_EQ: &str = "__checked_str_eq";
// w124a：@OverflowSaturating 下整数加/减/乘的饱和助手（有符号/无符号 × i32/i64）。
const RT_SAT_ADD_I32_S: &str = "__sat_add_i32_s";
const RT_SAT_SUB_I32_S: &str = "__sat_sub_i32_s";
const RT_SAT_MUL_I32_S: &str = "__sat_mul_i32_s";
const RT_SAT_ADD_I64_S: &str = "__sat_add_i64_s";
const RT_SAT_SUB_I64_S: &str = "__sat_sub_i64_s";
const RT_SAT_MUL_I64_S: &str = "__sat_mul_i64_s";
const RT_SAT_ADD_I32_U: &str = "__sat_add_i32_u";
const RT_SAT_SUB_I32_U: &str = "__sat_sub_i32_u";
const RT_SAT_MUL_I32_U: &str = "__sat_mul_i32_u";
const RT_SAT_ADD_I64_U: &str = "__sat_add_i64_u";
const RT_SAT_SUB_I64_U: &str = "__sat_sub_i64_u";
const RT_SAT_MUL_I64_U: &str = "__sat_mul_i64_u";
/// w127c：std.convert 的 `toString(radix:)` —— 整数按 2..=36 进制文本化。
const RT_I64_TO_STR_RADIX: &str = "__i64_to_str_radix";
const RT_U64_TO_STR_RADIX: &str = "__u64_to_str_radix";
const RT_CHK_ARR_GET_I32: &str = "__arr_get_i32";
const RT_CHK_ARR_GET_I64: &str = "__arr_get_i64";
const RT_CHK_ARR_GET_F64: &str = "__arr_get_f64";
const RT_CHK_ARR_SET_I32: &str = "__arr_set_i32";
const RT_CHK_ARR_SET_I64: &str = "__arr_set_i64";
const RT_CHK_ARR_SET_F64: &str = "__arr_set_f64";
/// w61a：异常抛出时的调用栈快照复制（无参，读写模块级全局）。
const RT_EXC_SNAPSHOT: &str = "__exc_snapshot";
/// w61a：stdout 行缓冲写入/刷新（对齐 cjc 重定向输出的缓冲语义）。
const RT_OUT_WRITE: &str = "__out_write";
const RT_OUT_FLUSH: &str = "__out_flush";
/// w62c：std.convert 的 Int64/Float64 严格解析助手（非法/溢出抛
/// IllegalArgumentException）。扫描 String 字节并按 checked 累加。
const RT_PARSE_I64: &str = "__parse_i64";
const RT_PARSE_F64: &str = "__parse_f64";
/// w128c：修订版整数 parse 助手（每目标类型一个，签名 (str, radix, flags)）。
const RT_PARSE_INT_I8: &str = "__parse_int_i8";
const RT_PARSE_INT_I16: &str = "__parse_int_i16";
const RT_PARSE_INT_I32: &str = "__parse_int_i32";
const RT_PARSE_INT_I64: &str = "__parse_int_i64";
const RT_PARSE_INT_U8: &str = "__parse_int_u8";
const RT_PARSE_INT_U16: &str = "__parse_int_u16";
const RT_PARSE_INT_U32: &str = "__parse_int_u32";
const RT_PARSE_INT_U64: &str = "__parse_int_u64";
/// w135b：Range 变量作数组下标切片时的 step 校验（step != 1 抛
/// IllegalArgumentException）。
const RT_RANGE_STEP_CHECK: &str = "__range_step_check";
/// w143a：`Array.copyTo(dst, srcStart, dstStart, count)` 区间拷贝。
/// cjc 1.0.5 实测：count<0 → IAE "Negative copy length."；count>0 且
/// srcStart/dstStart<0 → IOOB "Array negative index access."；越界 →
/// IOOB "Copy length out of bounds."；重叠区间按 memmove 语义（memory.copy）。
const RT_ARR_COPY_TO_RANGE: &str = "__arr_copy_to_range";
/// w143a：`Array.clone(Range)` 的边界核验 + 元素个数计算（步长可为负）。
/// 越界抛 IOOB "The length of the array is N, and the range is out of bounds."。
const RT_ARR_RANGE_COUNT: &str = "__arr_range_count";
/// w69d：String.toRuneArray() —— 按 UTF-8 解码为 Array<Rune>（元素 4 字节码点）。
const RT_STR_TO_RUNE_ARRAY: &str = "__str_to_rune_array";
/// w69d：String(Array<Rune>) —— 逐 Rune 编码为 UTF-8 字符串。
const RT_RUNES_TO_STR: &str = "__runes_to_str";
/// w69d：String.fromUtf8(Array<UInt8>) —— 字节数组直接复制为字符串。
const RT_ARR_BYTES_TO_STR: &str = "__arr_bytes_to_str";
/// w61a：stdout 缓冲容量（字节）。
const OUT_BUF_CAP: u32 = 16384;
/// w61a：调用栈缓冲容量（帧数）；两缓冲合计 2*512*8 = 8KB。
const FRAME_CAP: u32 = 512;
/// WASI scratch area for clock_time_get / random_get
const WASI_SCRATCH: i32 = 80;
const RT_NAMES: &[&str] = &[
    RT_PRINTLN_I64, RT_PRINT_I64,
    RT_PRINTLN_STR, RT_PRINT_STR,
    RT_PRINTLN_BOOL, RT_PRINT_BOOL,
    RT_PRINTLN_EMPTY,
    RT_ALLOC,
    RT_MATH_SIN, RT_MATH_COS, RT_MATH_TAN,
    RT_MATH_EXP, RT_MATH_LOG, RT_MATH_POW,
    RT_I64_TO_STR, RT_BOOL_TO_STR, RT_STR_TO_I64,
    RT_STR_CONCAT, RT_F64_TO_STR,
    RT_NOW, RT_RANDOM_INT64, RT_RANDOM_FLOAT64,
    RT_STR_CONTAINS, RT_STR_STARTS_WITH, RT_STR_ENDS_WITH, RT_STR_TRIM,
    RT_STR_TO_ARRAY, RT_STR_INDEX_OF, RT_STR_REPLACE,
    // Collections
    RT_ARRAYLIST_NEW, RT_ARRAYLIST_APPEND, RT_ARRAYLIST_GET, RT_ARRAYLIST_SET, RT_ARRAYLIST_REMOVE, RT_ARRAYLIST_SIZE,
    RT_HASHMAP_NEW, RT_HASHMAP_PUT, RT_HASHMAP_GET, RT_HASHMAP_CONTAINS, RT_HASHMAP_REMOVE, RT_HASHMAP_SIZE,
    RT_HASHSET_NEW, RT_HASHSET_ADD, RT_HASHSET_CONTAINS, RT_HASHSET_SIZE,
    RT_POW_I64, RT_POW_F64,
    RT_STR_REPEAT,
    // w31a: checked 模式助手
    RT_CHK_ADD_I32, RT_CHK_SUB_I32, RT_CHK_MUL_I32,
    RT_CHK_ADD_I64, RT_CHK_SUB_I64, RT_CHK_MUL_I64,
    RT_CHK_ADDU_I32, RT_CHK_SUBU_I32, RT_CHK_MULU_I32,
    RT_CHK_ADDU_I64, RT_CHK_SUBU_I64, RT_CHK_MULU_I64,
    RT_CHK_STR_EQ,
    RT_CHK_ARR_GET_I32, RT_CHK_ARR_GET_I64, RT_CHK_ARR_GET_F64,
    RT_CHK_ARR_SET_I32, RT_CHK_ARR_SET_I64, RT_CHK_ARR_SET_F64,
    // w52b: String API 余项（追加于末尾）
    RT_STR_INDEX_OF_BYTE, RT_STR_LAST_INDEX_OF, RT_STR_LAST_INDEX_OF_BYTE,
    // w54a: Array API 余项（追加于末尾）
    RT_ARR_INDEX_OF, RT_ARR_INDEX_OF_F, RT_ARR_SLICE, RT_ARR_CONCAT,
    // w54c: 无符号整数打印
    RT_U64_TO_STR,
    // w54b: String API / 迭代 / 插值余项（追加于末尾）
    RT_STR_SPLIT, RT_STR_SUBSTRING, RT_STR_PAD_START, RT_STR_PAD_END,
    RT_STR_ASCII_LOWER, RT_STR_ASCII_UPPER, RT_STR_COUNT, RT_STR_COMPARE,
    RT_STR_LINES, RT_STR_BYTE_AT, RT_RUNE_TO_STR,
    // w55c: HashMap<String,_> 键按内容哈希（追加于末尾）
    RT_STR_HASH, RT_HASHMAP_PUT_STR, RT_HASHMAP_GET_STR, RT_HASHMAP_CONTAINS_STR,
    // w56d: 容器方法余项（追加于末尾）
    RT_ARRAYLIST_INSERT, RT_HASHMAP_REMOVE_STR, RT_HASHSET_REMOVE,
    // w56d: 大整数部分浮点格式化（追加于末尾）
    RT_F64_INT_STR,
    // w56d: HashMap keys()/values() 快照（追加于末尾）
    RT_HASHMAP_KEYS,
    // w59b: stderr 字符串打印（追加于末尾）
    RT_EPRINT_STR, RT_EPRINTLN_STR,
    // w59b: 哈希容器扩容（追加于末尾）
    RT_HASHMAP_GROW, RT_HASHSET_GROW,
    // w59b: String 键 HashMap 扩容（追加于末尾）
    RT_HASHMAP_GROW_STR,
    // w61a: 异常调用栈快照（追加于末尾；lower.rs 镜像须同步）
    RT_EXC_SNAPSHOT,
    RT_OUT_WRITE, RT_OUT_FLUSH,
    // w62b: String.runes() 逐 Rune 解码（追加于末尾；lower.rs 镜像须同步）
    RT_STR_RUNE_AT,
    // w62c: std.convert parse 助手（追加于末尾；lower.rs 镜像须同步）
    RT_PARSE_I64, RT_PARSE_F64,
    // w67d: 切片边界守卫与 HashSet<struct> 自定义哈希/相等（追加于末尾；lower.rs 镜像须同步）
    RT_ARR_SLICE_GUARD,
    RT_HASHSET_ADD_STRUCT, RT_HASHSET_CONTAINS_STRUCT, RT_HASHSET_REMOVE_STRUCT,
    // w67c: Array<Array<T>>.flatten 助手（追加于末尾；lower.rs 镜像须同步）
    RT_ARR_FLAT,
    // w67c: zip(b)(a) 配对助手（追加于末尾；lower.rs 镜像须同步）
    RT_ARR_ZIP,
    // w69d: String.toRuneArray 逐 Rune 解码为数组（追加于末尾；lower.rs 镜像须同步）
    RT_STR_TO_RUNE_ARRAY,
    // w69d: Rune 数组/字节数组 → String（追加于末尾；lower.rs 镜像须同步）
    RT_RUNES_TO_STR,
    RT_ARR_BYTES_TO_STR,
    // w70b（项 1）：zip(b) 部分应用闭包调用目标（追加于末尾；lower.rs 镜像须同步）
    RT_ZIP_CURRIED,
    // w70b（项 3）：HashMap.toArray() 插入序元组数组（追加于末尾；lower.rs 镜像须同步）
    RT_HASHMAP_TO_ARRAY,
    // w72a（D5）：HashMap 以 Hashable struct 为键的 put/get/contains/remove（追加于末尾；lower.rs 镜像须同步）
    RT_HASHMAP_PUT_STRUCT, RT_HASHMAP_GET_STRUCT, RT_HASHMAP_CONTAINS_STRUCT, RT_HASHMAP_REMOVE_STRUCT,
    // w74b（D5）：Option<i64 载荷> 作 HashMap 键的哈希/相等（追加于末尾；lower.rs 镜像须同步）
    RT_OPTION_HASH_I64, RT_OPTION_EQ_I64,
    // w75b（项 3）：Option<String> 按内容、Option<class> 按对象指针作 HashMap 键
    // 的哈希/相等（追加于末尾；lower.rs 镜像须同步）
    RT_OPTION_HASH_STR, RT_OPTION_EQ_STR, RT_OPTION_HASH_PTR, RT_OPTION_EQ_PTR,
    // w78b（项 2）：String.hashCode() 的 wyhash 内容哈希（追加于末尾；lower.rs 镜像须同步）
    RT_STR_WYHASH,
    // w85b（D10）：std.math.atan2 四象限反正切（追加于末尾；lower.rs 镜像须同步）
    RT_MATH_ATAN2,
    // w86a（项 2）：checked 模式 ArrayList 越界检查读/写（追加于末尾；lower.rs 镜像须同步）
    RT_ARRAYLIST_GET_CHK, RT_ARRAYLIST_SET_CHK,
    // w94a：Option<值类型载荷> 作 HashMap/HashSet 键的哈希/相等（追加于末尾；lower.rs 镜像须同步）
    RT_OPTION_HASH_I32, RT_OPTION_EQ_I32,
    RT_OPTION_HASH_F32, RT_OPTION_EQ_F32,
    RT_OPTION_HASH_F64, RT_OPTION_EQ_F64,
    // w94a：HashSet 用户元素插入序快照（追加于末尾；lower.rs 镜像须同步）
    RT_HASHSET_ITER_ARRAY,
    // w95a：HashSet<String> 内容哈希扩容/插入/判定/删除（追加于末尾；lower.rs 镜像须同步）
    RT_HASHSET_GROW_STR, RT_HASHSET_ADD_STR, RT_HASHSET_CONTAINS_STR, RT_HASHSET_REMOVE_STR,
    // w104b：Float16 算术结果 half 精度舍回（追加于末尾；lower.rs 镜像须同步）
    RT_F16_ROUND,
    // w124a：@OverflowSaturating 下 int 加/减/乘饱和助手（追加于末尾；lower.rs 镜像须同步）
    RT_SAT_ADD_I32_S, RT_SAT_SUB_I32_S, RT_SAT_MUL_I32_S,
    RT_SAT_ADD_I64_S, RT_SAT_SUB_I64_S, RT_SAT_MUL_I64_S,
    RT_SAT_ADD_I32_U, RT_SAT_SUB_I32_U, RT_SAT_MUL_I32_U,
    RT_SAT_ADD_I64_U, RT_SAT_SUB_I64_U, RT_SAT_MUL_I64_U,
    // w127c：整数按指定进制文本化（追加于末尾；lower.rs 镜像须同步）
    RT_I64_TO_STR_RADIX, RT_U64_TO_STR_RADIX,
    // w128c：修订版整数 parse（显式 radix / 范围校验 / UInt64 全范围；追加于
    // 末尾；lower.rs 镜像须同步）
    RT_PARSE_INT_I8, RT_PARSE_INT_I16, RT_PARSE_INT_I32, RT_PARSE_INT_I64,
    RT_PARSE_INT_U8, RT_PARSE_INT_U16, RT_PARSE_INT_U32, RT_PARSE_INT_U64,
    // w135b：Range 变量切片 step 校验（追加于末尾；lower.rs 镜像须同步）
    RT_RANGE_STEP_CHECK,
    // w143a：Array.copyTo 4 参区间拷贝 / Array.clone(Range) 计数核验（追加于末尾）
    RT_ARR_COPY_TO_RANGE, RT_ARR_RANGE_COUNT,
    // w146b：用户键 contains/get/remove 的 hashCode 预筛桶查找（追加于末尾；lower.rs 镜像须同步）
    RT_HASHMAP_STRUCT_HASHOP, RT_HASHSET_STRUCT_HASHOP,
    // w156：Iterable/Collection 接口 for-in 的 RT 容器快照（ArrayList/HashSet/数组；
    // 追加于末尾；lower.rs 镜像须同步）
    RT_IFACE_ITER_ARRAY,
    // w158c：std 容器接口运行期判型（追加于末尾；lower.rs 镜像须同步）
    RT_IFACE_KIND,
    // w168a：std.random.Random(seed) 构造与 MT19937-64 抽取（追加于末尾；lower.rs 镜像须同步）
    RT_RANDOM_NEW, RT_RANDOM_NEXT,
    // w168a：@OverflowWrapping 整数幂（追加于末尾；lower.rs 镜像须同步）
    RT_POW_I64_WRAP,
    // w169a：Random 带 upper 实参抽取（追加于末尾；lower.rs 镜像须同步）
    RT_RANDOM_NEXT_UPPER,
    // w175a：Random.nextBits / nextGaussian*（追加于末尾；lower.rs 镜像须同步）
    RT_RANDOM_NEXT_BITS, RT_RANDOM_GAUSS,
];

// ─── CHIRCodeGen ──────────────────────────────────────────────────────────────

/// CHIR 代码生成器
pub struct CHIRCodeGen {
    /// 用户函数名 → WASM 函数索引（已加 IMPORT_COUNT 偏移）
    func_indices: HashMap<String, u32>,
    /// 函数索引 → 是否为 void（无返回值）函数
    func_void_map: HashMap<u32, bool>,
    /// 当前循环上下文中 break 所需的 Br 深度
    /// 0 = 不在循环内；1 = 直接在 loop body 内；每进入一个 if/block +1
    loop_break_depth: std::cell::Cell<u32>,
    /// 字符串常量池：(内容, 内存地址)
    string_data: Vec<(String, u32)>,
    /// 字符串内容 → 内存地址快速查找
    string_addresses: HashMap<String, u32>,
    /// 数据段当前写入位置
    data_offset: u32,
    /// 结构体字段偏移表
    struct_field_offsets: HashMap<String, HashMap<String, (u32, Type)>>,
    /// 类字段偏移表
    class_field_offsets: HashMap<String, HashMap<String, (u32, Type)>>,
    /// 类对象大小（user data，不含 alloc header）
    class_object_sizes: HashMap<String, u32>,
    /// w62a/w201a：类/结构体声明顺序（`decl_order`，多文件已由 merge_programs
    /// 重映射为「文件初始化名次 * stride + 文件内声明序」）。main 序言据此与
    /// 顶层绑定初始化单元（`__init_global_{序号}`）按声明序号归并，交错执行。
    class_order: Vec<(usize, String)>,
    /// 类是否需要 vtable
    class_has_vtable: HashMap<String, bool>,
    /// w56a：static 字段 → (wasm 全局索引, 值类型)。索引从 2 开始（0=heap_ptr，
    /// 1=free_list_head），跨实例/跨方法共享同一存储。
    static_global_indices: HashMap<String, (u32, ValType)>,
    /// w56b：类名 → 运行期类型 id（= program.classes 中的下标），
    /// 写入继承类对象头部 offset 0，供虚派发 / as-is 判型。
    class_type_ids: HashMap<String, u32>,
    /// 函数类型签名 → 类型索引缓存（用于 call_indirect）
    func_type_by_sig: std::cell::RefCell<HashMap<(Vec<ValType>, Vec<ValType>), u32>>,
    /// 当前函数的 local 索引 → 声明 WASM 类型（含参数和局部变量）
    current_local_types: std::cell::RefCell<HashMap<u32, ValType>>,
    /// 函数索引 → 参数 WASM 类型列表（用于 call 指令前的参数类型修正）
    func_param_types: HashMap<u32, Vec<ValType>>,

    /// w31a：运行时检查模式（`--checked`）。开启后整数算术/数组下标经检查
    /// 版运行时助手（溢出/越界 trap），`_start` 按 main 返回值退出。
    /// 默认关闭，生产代码生成路径不变。
    checked: bool,

    /// 复合字面量（数组/元组/结构体构造）的嵌套深度：用于为每层分配独立的临时
    /// 内存槽，避免内层表达式在求值时覆盖外层尚未用完的指针暂存
    /// （见 `expr_scratch_enter`）。
    expr_scratch_depth: std::cell::Cell<u32>,

    /// w61a：多帧调用栈缓冲（数据区保留，不进入字符串表）。
    /// `frame_buf_addr` 存活动帧，`exc_frames_addr` 存异常快照。
    frame_buf_addr: u32,
    exc_frames_addr: u32,
    /// 函数名 → 栈帧显示名（"default.f(Int64)"）字符串地址。
    frame_name_addrs: HashMap<String, u32>,
    /// 全局槽索引 → 非零初值（用于 __frame_buf/__exc_frames 的基址常量）。
    global_init_values: HashMap<u32, i64>,
    /// w61a：stdout 缓冲基址（数据区保留）。
    out_buf_addr: u32,
    /// 当前正在发射的函数是否为 main（决定返回前 flush stdout）。
    current_is_main: std::cell::Cell<bool>,
    /// w166a：当前发射函数的返回值 wasm 类型（None=Unit/无返回值）。
    /// 裸 `return` 在非 void 函数中须补一个零值，否则生成
    /// 「expected iN but nothing on stack」的非法 wasm（spawn 体 `return` 簇）。
    current_return_ty: std::cell::Cell<Option<ValType>>,
    /// w124a：当前发射函数的运行期整数溢出策略（`@OverflowSaturating`/
    /// `@OverflowWrapping`）。`Checked` 时整数加/减/乘按此选择饱和助手或
    /// 原生回绕指令，而非抛 OverflowException。
    current_overflow_mode: std::cell::Cell<crate::chir::lower_expr::OverflowMode>,
}

/// w99b（NFC4）：HashSet 插入序表删除时的槽键比较方式。
enum HashsetOrdCmp {
    /// Int64 等标量键：直接 i64 比较。
    I64,
    /// String 键：按内容比较（__checked_str_eq 函数索引）。
    Str(u32),
    /// 用户 Hashable 键：call_indirect 到 operator ==（eq 函数表类型 + eq 局部编号）。
    Struct { eq_ty: u32, eq_local: u32 },
}

impl CHIRCodeGen {
    pub fn new() -> Self {
        CHIRCodeGen {
            func_indices: HashMap::new(),
            func_void_map: HashMap::new(),
            loop_break_depth: std::cell::Cell::new(0),
            string_data: Vec::new(),
            string_addresses: HashMap::new(),
            data_offset: DATA_SECTION_BASE,
            struct_field_offsets: HashMap::new(),
            class_field_offsets: HashMap::new(),
            class_object_sizes: HashMap::new(),
            class_order: Vec::new(),
            class_has_vtable: HashMap::new(),
            static_global_indices: HashMap::new(),
            class_type_ids: HashMap::new(),
            func_type_by_sig: std::cell::RefCell::new(HashMap::new()),
            current_local_types: std::cell::RefCell::new(HashMap::new()),
            func_param_types: HashMap::new(),
            checked: crate::checked_mode(),
            expr_scratch_depth: std::cell::Cell::new(0),
            frame_buf_addr: 0,
            exc_frames_addr: 0,
            frame_name_addrs: HashMap::new(),
            global_init_values: HashMap::new(),
            out_buf_addr: 0,
            current_is_main: std::cell::Cell::new(false),
            current_return_ty: std::cell::Cell::new(None),
            current_overflow_mode: std::cell::Cell::new(
                crate::chir::lower_expr::OverflowMode::Normal,
            ),
        }
    }

    /// 取得一个 4 字节临时内存槽（供复合字面量在求值子表达式期间暂存指针）。
    ///
    /// 使用 88..128 的保留区（WASI_SCRATCH 占 80..88，数据段从 128 开始），
    /// 按嵌套深度分配不同槽位：内层字面量覆盖不到外层的暂存值。
    /// 深度超过槽数时退回 48（与旧行为一致）。
    fn expr_scratch_enter(&self) -> i32 {
        const BASE: i32 = 88;
        const SLOTS: u32 = 10;
        let d = self.expr_scratch_depth.get();
        let slot = if d < SLOTS { BASE + (d as i32) * 4 } else { 48 };
        self.expr_scratch_depth.set(d + 1);
        slot
    }

    fn expr_scratch_exit(&self) {
        self.expr_scratch_depth.set(self.expr_scratch_depth.get().saturating_sub(1));
    }

    fn find_or_create_func_type_idx(&self, params: &[ValType], results: &[ValType]) -> u32 {
        let key = (params.to_vec(), results.to_vec());
        let map = self.func_type_by_sig.borrow();
        if let Some(&idx) = map.get(&key) {
            return idx;
        }
        drop(map);
        0 // fallback; will be resolved during type section build
    }

    /// 构建结构体/类的字段偏移和对象大小信息
    fn build_type_layout_info(&mut self, program: &CHIRProgram) {
        // w74d：直接实现接口的结构体带 4B RTTI 头（与 lowering 端一致）。其 type-id
        // 使用独立命名空间（10001 起），字段偏移整体 +4。
        let struct_rtti_names = crate::chir::lower::struct_rtti_names(&program.structs);
        let struct_rtti: std::collections::HashSet<String> =
            struct_rtti_names.iter().cloned().collect();
        for (i, n) in struct_rtti_names.iter().enumerate() {
            self.class_has_vtable.insert(n.clone(), true);
            self.class_type_ids.insert(n.clone(), 10001 + i as u32);
        }
        // 结构体字段偏移 + 对象大小
        for sd in &program.structs {
            let mut fields = HashMap::new();
            let mut offset = if struct_rtti.contains(&sd.name) { 4u32 } else { 0u32 };
            for f in &sd.fields {
                fields.insert(f.name.clone(), (offset, f.ty.clone()));
                offset += f.ty.size();
            }
            self.struct_field_offsets.insert(sd.name.clone(), fields.clone());
            self.class_object_sizes.insert(sd.name.clone(), offset.max(8));
            self.class_field_offsets.insert(sd.name.clone(), fields);
        }
        // w66b：所有类实例统一带 RTTI 头（与 lowering 端一致）。运行时判型/虚派发
        // 依赖对象头 type id，全局统一可避免无头类的首字段值与真实 id 碰撞。
        for cd in &program.classes {
            self.class_has_vtable.insert(cd.name.clone(), true);
        }
        // w56b：类型 id = program.classes 中的下标（与 lowering 端一致）
        // w108a（方案 A）：基址从 1 迁到 CLASS_TYPE_ID_BASE（=128），与 lowering 端一致，
        // 使 class id 恒 >= 128，不再落进带载荷枚举盒头判别值区间 `[0, 变体数)`。
        // 0 仍保留为「无 RTTI 头」哨兵。
        for (id, cd) in program.classes.iter().enumerate() {
            // w154m：优先采用 lowering 端权威表（CHIRProgram.class_ids，与
            // ladder 候选 id 同源）；缺名回退枚举（旧单测路径）。
            let fid = program
                .class_ids
                .get(&cd.name)
                .copied()
                .unwrap_or_else(|| crate::chir::lower_expr::class_type_id(id));
            self.class_type_ids.insert(cd.name.clone(), fid);
            if std::env::var("CJW_CLASS_IDS").is_ok()
                && (cd.name.contains("FastLookupDirectedSpecifics")
                    || cd.name.contains("KeyMapSet")
                    || cd.name.contains("UnmodifiableSet")
                    || cd.name.contains("Specifics")
                    || cd.name.contains("HashSet"))
            {
                eprintln!(
                    "[CLASS-ID] id={} name={}",
                    crate::chir::lower_expr::class_type_id(id),
                    cd.name
                );
            }
        }
        // 类字段偏移（父类字段在前，含祖先的成员变量参数合成字段）
        let class_defs: HashMap<&str, &crate::ast::ClassDef> = program.classes.iter()
            .map(|c| (c.name.as_str(), c)).collect();
        // w108b：递归构建扁平布局（父类布局 + 自身字段 + 自身成员变量参数），与
        // lowering 端 `build_class_fields` 同口径。此前仅把 `cd.fields` 当作父类字段
        // 收集：父类以类名主构造函数 `Base(let b: Int64) {}` 声明的成员参数字段
        // （parser 为兼容 sema 6.1.2.1(16) 未写入 `cd.fields`）不进入子类布局，导致
        // `class Mid <: Base { Mid(v) { super(v) } }` 这类无自身字段的子类只按 4 字节
        // 分配，而继承字段按 lowering 偏移写入/读出 → 越界写，Int64 值高位读出
        // 堆垃圾（低 32 位正确）。
        fn build_class_layout(
            name: &str,
            defs: &HashMap<&str, &crate::ast::ClassDef>,
            cache: &mut HashMap<String, (HashMap<String, (u32, Type)>, u32)>,
            header: u32,
        ) -> Option<(HashMap<String, (u32, Type)>, u32)> {
            if let Some(v) = cache.get(name) { return Some(v.clone()); }
            let cd = *defs.get(name)?;
            let (mut fields, mut offset) = match cd.extends.as_deref() {
                Some(p) => build_class_layout(p, defs, cache, header).unwrap_or_default(),
                None => (HashMap::new(), header),
            };
            if offset < header { offset = header; }
            // 自身字段（同名继承字段保留父类偏移）。
            for f in &cd.fields {
                if !fields.contains_key(&f.name) {
                    fields.insert(f.name.clone(), (offset, f.ty.clone()));
                    offset += f.ty.size();
                }
            }
            // w101a：类名形式主构造函数的成员变量参数（`C(let a: Int64) {}`）隐式
            // 定义实例字段，parser 为与 sema 6.1.2.1(16) 兼容未写入 `cd.fields`，改由
            // lowering 端按 member_param_flags 合成偏移；此处按同一口径补入。
            for init in cd.init.iter().chain(cd.inits.iter()) {
                for (p, flag) in init.params.iter().zip(init.member_param_flags.iter()) {
                    if *flag && !fields.contains_key(&p.name) {
                        fields.insert(p.name.clone(), (offset, p.ty.clone()));
                        offset += p.ty.size();
                    }
                }
            }
            cache.insert(name.to_string(), (fields.clone(), offset));
            Some((fields, offset))
        }
        let mut layout_cache: HashMap<String, (HashMap<String, (u32, Type)>, u32)> = HashMap::new();
        for cd in &program.classes {
            let has_vtable = *self.class_has_vtable.get(&cd.name).unwrap_or(&false);
            let header = if has_vtable { 4u32 } else { 0 };
            let (fields, size) = build_class_layout(&cd.name, &class_defs, &mut layout_cache, header)
                .unwrap_or_else(|| (HashMap::new(), header));
            self.class_object_sizes.insert(cd.name.clone(), size);
            self.class_field_offsets.insert(cd.name.clone(), fields);
        }
    }

    /// w56a：为每个 static 字段分配一个模块级 wasm 全局槽（索引从 2 起）。
    /// 槽名 `__static_<Class>_<field>` 与 lowering 端一致。
    fn build_static_globals(&mut self, program: &CHIRProgram) {
        // w58a：异常状态槽占用 global 2（__exc_flag：0/1）与 global 3
        // （__exc_val：异常对象指针 i32）。
        // w59a：__in_try 计数据占用 global 4（运行期 try 体嵌套计数；checked
        // 助手据此决定「抛可捕获异常」还是「unreachable trap」）。static 字段槽从 5 起。
        // 全局段发射按 idx 升序，故 2、3、4 先于 static 槽发射，索引一致。
        self.static_global_indices.insert("__exc_flag".to_string(), (2, ValType::I32));
        self.static_global_indices.insert("__exc_val".to_string(), (3, ValType::I32));
        self.static_global_indices.insert("__in_try".to_string(), (4, ValType::I32));
        let mut idx: u32 = 5;
        for cd in &program.classes {
            for f in &cd.fields {
                if !f.is_static {
                    continue;
                }
                let wt = match &f.ty {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                self.static_global_indices
                    .insert(format!("__static_{}_{}", cd.name, f.name), (idx, wt));
                idx += 1;
            }
        }
        // w104a：struct 的 static 字段同样需要模块级全局槽（此前遗漏，struct 的
        // `S.staticField` 读写落到不存在的槽/零值）。class 在前、struct 在后，
        // 与 lowering 端 `__static_fields_init` 生成顺序一致。
        for sd in &program.structs {
            for f in &sd.fields {
                if !f.is_static {
                    continue;
                }
                let wt = match &f.ty {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                self.static_global_indices
                    .insert(format!("__static_{}_{}", sd.name, f.name), (idx, wt));
                idx += 1;
            }
        }
        // w60a：未捕获异常栈槽 —— 源码行（i32）+ 类型名指针（i32）+ 消息指针（i32）。
        // 分配在 static 字段之后，避免改变既有 static 字段索引；按 idx 升序发射。
        self.static_global_indices.insert("__exc_line".to_string(), (idx, ValType::I32));
        idx += 1;
        self.static_global_indices.insert("__exc_name".to_string(), (idx, ValType::I32));
        idx += 1;
        self.static_global_indices.insert("__exc_msg".to_string(), (idx, ValType::I32));
        idx += 1;
        // w60a：抛出时刻的源码行快照（脱离与后续语句行号的覆盖竞争）。
        self.static_global_indices.insert("__exc_frame_line".to_string(), (idx, ValType::I32));
        idx += 1;
        // w61a：多帧调用栈 —— 深度计数、异常快照深度、ConcurrentModification
        // 专用 std 帧标志，以及两块固定缓冲的基址（初值在 generate 中回填）。
        self.static_global_indices.insert("__exc_std_frames".to_string(), (idx, ValType::I32));
        idx += 1;
        self.static_global_indices.insert("__frame_depth".to_string(), (idx, ValType::I32));
        idx += 1;
        self.static_global_indices.insert("__exc_depth".to_string(), (idx, ValType::I32));
        idx += 1;
        self.static_global_indices.insert("__frame_buf".to_string(), (idx, ValType::I32));
        self.global_init_values.insert(idx, self.frame_buf_addr as i64);
        idx += 1;
        self.static_global_indices.insert("__exc_frames".to_string(), (idx, ValType::I32));
        self.global_init_values.insert(idx, self.exc_frames_addr as i64);
        idx += 1;
        // w61a：stdout 缓冲长度与「异常文本直接输出」标志。
        self.static_global_indices.insert("__out_len".to_string(), (idx, ValType::I32));
        idx += 1;
        self.static_global_indices.insert("__out_direct".to_string(), (idx, ValType::I32));
        idx += 1;
        // w62a/w201a：类/结构体声明顺序（main 序言据此与顶层绑定初始化单元
        // 按声明序号归并）。
        // w119c：类与结构体统一按 `decl_order`（源文件文本序；多文件已重映射
        // 为全局序号）交错排列。此前固定「先全部类、再全部结构体」，使类的
        // 静态初始化器读取文本上更早声明的结构体静态字段时读到 0。
        let mut static_init_order: Vec<(usize, String)> = program
            .classes
            .iter()
            .map(|c| (c.decl_order, c.name.clone()))
            .chain(program.structs.iter().map(|s| (s.decl_order, s.name.clone())))
            .collect();
        static_init_order.sort_by_key(|(ord, _)| *ord);
        self.class_order = static_init_order;
        // w62a：顶层 let/const/var 绑定 → 模块级全局槽。分配在既有槽之后，
        // 不改动任何既有索引；初值由 `__init_globals` 在启动时写入。
        for g in &program.globals {
            let key = format!("__global_{}", g.name);
            // w166a：防御性去重——同名（跨包扁平合并）仅首个登记，避免
            // 索引空洞（全局段按登记项顺序发射，而引用使用登记索引）。
            if self.static_global_indices.contains_key(&key) {
                continue;
            }
            self.static_global_indices
                .insert(key, (idx, g.wasm_ty));
            idx += 1;
        }
    }

    /// w61a：在数据区保留 size 字节（零初始化，不写入字符串表），返回起始地址。
    fn reserve_data(&mut self, size: u32) -> u32 {
        let addr = self.data_offset;
        self.data_offset += (size + 7) & !7;
        addr
    }

    /// w61a：栈帧显示用参数类型名（贴近 cjc `default.f(Int64)` 形态）。
    fn frame_type_display(t: &Type) -> String {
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
            Type::Rune => "Rune".into(),
            Type::Bool => "Bool".into(),
            Type::Nothing => "Nothing".into(),
            Type::Unit => "Unit".into(),
            Type::String => "String".into(),
            Type::Array(e) => format!("Array<{}>", Self::frame_type_display(e)),
            Type::VArray(e, _) => format!("VArray<{}>", Self::frame_type_display(e)),
            Type::Struct(n, args) => {
                if args.is_empty() {
                    n.clone()
                } else {
                    let inner: Vec<String> = args.iter().map(Self::frame_type_display).collect();
                    format!("{}<{}>", n, inner.join(","))
                }
            }
            Type::Tuple(ts) => {
                let inner: Vec<String> = ts.iter().map(Self::frame_type_display).collect();
                format!("({})", inner.join(","))
            }
            Type::Option(e) => format!("Option<{}>", Self::frame_type_display(e)),
            Type::Map(k, v) => format!(
                "HashMap<{},{}>",
                Self::frame_type_display(k),
                Self::frame_type_display(v)
            ),
            Type::Qualified(parts) => parts.join("."),
            _ => "Any".into(),
        }
    }

    /// 注册字符串到字符串池，返回内存地址（格式：[len:i32][bytes...]）
    fn intern_string(&mut self, s: &str) -> u32 {        if let Some(&addr) = self.string_addresses.get(s) {
            return addr;
        }
        let addr = self.data_offset;
        self.string_addresses.insert(s.to_string(), addr);
        self.string_data.push((s.to_string(), addr));
        // 格式：[length: 4 bytes][utf8 bytes]，8字节对齐
        let total = 4 + s.len() as u32;
        let aligned = (total + 7) & !7; // 对齐到 8 字节
        self.data_offset += aligned;
        addr
    }

    /// 遍历 CHIR 程序，预先收集所有字符串字面量
    fn collect_strings_from_program(&mut self, program: &CHIRProgram) {
        for func in &program.functions {
            self.collect_strings_from_block(&func.body);
        }
    }

    fn collect_strings_from_block(&mut self, block: &CHIRBlock) {
        for stmt in &block.stmts {
            self.collect_strings_from_stmt(stmt);
        }
        if let Some(r) = &block.result {
            self.collect_strings_from_expr(r);
        }
    }

    fn collect_strings_from_stmt(&mut self, stmt: &CHIRStmt) {
        match stmt {
            CHIRStmt::Let { value, .. } => self.collect_strings_from_expr(value),
            CHIRStmt::Assign { value, .. } => self.collect_strings_from_expr(value),
            CHIRStmt::Expr(e) => self.collect_strings_from_expr(e),
            CHIRStmt::Return(Some(e)) => self.collect_strings_from_expr(e),
            CHIRStmt::While { cond, body } => {
                self.collect_strings_from_expr(cond);
                self.collect_strings_from_block(body);
            }
            CHIRStmt::Loop { body } => self.collect_strings_from_block(body),
            _ => {}
        }
    }

    fn collect_strings_from_expr(&mut self, expr: &CHIRExpr) {
        match &expr.kind {
            CHIRExprKind::String(s) => { self.intern_string(s); }
            CHIRExprKind::Print { arg, .. } => {
                if let Some(a) = arg { self.collect_strings_from_expr(a); }
            }
            CHIRExprKind::Binary { left, right, .. } => {
                self.collect_strings_from_expr(left);
                self.collect_strings_from_expr(right);
            }
            CHIRExprKind::Unary { expr: inner, .. } => self.collect_strings_from_expr(inner),
            CHIRExprKind::Call { args, .. } => {
                for a in args { self.collect_strings_from_expr(a); }
            }
            CHIRExprKind::MethodCall { receiver, args, .. } => {
                self.collect_strings_from_expr(receiver);
                for a in args { self.collect_strings_from_expr(a); }
            }
            CHIRExprKind::If { cond, then_block, else_block } => {
                self.collect_strings_from_expr(cond);
                self.collect_strings_from_block(then_block);
                if let Some(b) = else_block { self.collect_strings_from_block(b); }
            }
            CHIRExprKind::Block(b) => self.collect_strings_from_block(b),
            CHIRExprKind::Match { subject, arms } => {
                self.collect_strings_from_expr(subject);
                for arm in arms {
                    // w71b(D9)：字符串字面量模式也需 intern，否则内容比较拿到地址 0。
                    self.collect_strings_from_pattern(&arm.pattern);
                    if let Some(g) = &arm.guard {
                        self.collect_strings_from_expr(g);
                    }
                    self.collect_strings_from_block(&arm.body);
                }
            }
            CHIRExprKind::Cast { expr: inner, .. } => self.collect_strings_from_expr(inner),
            CHIRExprKind::FieldGet { object, .. } => self.collect_strings_from_expr(object),
            CHIRExprKind::FieldSet { object, value, .. } => {
                self.collect_strings_from_expr(object);
                self.collect_strings_from_expr(value);
            }
            CHIRExprKind::ArrayGet { array, index } => {
                self.collect_strings_from_expr(array);
                self.collect_strings_from_expr(index);
            }
            CHIRExprKind::ArraySet { array, index, value } => {
                self.collect_strings_from_expr(array);
                self.collect_strings_from_expr(index);
                self.collect_strings_from_expr(value);
            }
            CHIRExprKind::ArrayNew { len, init } => {
                self.collect_strings_from_expr(len);
                self.collect_strings_from_expr(init);
            }
            CHIRExprKind::ArrayLiteral { elements } => {
                for e in elements { self.collect_strings_from_expr(e); }
            }
            CHIRExprKind::TupleGet { tuple, .. } => self.collect_strings_from_expr(tuple),
            CHIRExprKind::TupleNew { elements } => {
                for e in elements { self.collect_strings_from_expr(e); }
            }
            CHIRExprKind::StructNew { fields, .. } => {
                for (_, v) in fields { self.collect_strings_from_expr(v); }
            }
            CHIRExprKind::Store { ptr, value, .. } => {
                self.collect_strings_from_expr(ptr);
                self.collect_strings_from_expr(value);
            }
            CHIRExprKind::Load { ptr, .. } => {
                self.collect_strings_from_expr(ptr);
            }
            // w69d（D14）：以下内置节点含子表达式，此前落入 `_ => {}` 导致其内部
            // 字符串字面量未被 intern——典型如 `"".isEmpty()` 中空串回退到地址 0，
            // 读到非零字节故 isEmpty 恒为 false。补齐全部内置节点的递归收集。
            CHIRExprKind::MathUnary { arg, .. } => self.collect_strings_from_expr(arg),
            CHIRExprKind::MathBinary { left, right, .. } => {
                self.collect_strings_from_expr(left);
                self.collect_strings_from_expr(right);
            }
            CHIRExprKind::BuiltinAbs { val, .. } => self.collect_strings_from_expr(val),
            CHIRExprKind::BuiltinCompareTo { left, right } => {
                self.collect_strings_from_expr(left);
                self.collect_strings_from_expr(right);
            }
            CHIRExprKind::BuiltinStringIsEmpty { val } => self.collect_strings_from_expr(val),
            CHIRExprKind::CallIndirect { args, callee, .. } => {
                for a in args { self.collect_strings_from_expr(a); }
                self.collect_strings_from_expr(callee);
            }
            _ => {}
        }
    }

    /// w71b(D9)：递归收集模式内嵌的字符串字面量（String 常量模式按内容比较需要 intern 地址）。
    fn collect_strings_from_pattern(&mut self, pat: &crate::chir::CHIRPattern) {
        use crate::chir::CHIRPattern;
        match pat {
            CHIRPattern::Literal(crate::chir::CHIRLiteral::String(s)) => {
                self.intern_string(s);
            }
            // w148a：元组模式内嵌字符串常量（`case ("abc", _)`）同样需要 intern。
            CHIRPattern::Tuple { elements } => {
                for e in elements {
                    if let crate::chir::CHIRTuplePatElem::StringLiteral { value, .. } = e {
                        self.intern_string(value);
                    }
                }
            }
            // w148a：枚举载荷位置的字符串常量（`case S("abc")`）需要 intern。
            CHIRPattern::Variant { payload_lit_checks, .. } => {
                for c in payload_lit_checks {
                    if let Some(s) = &c.str_value {
                        self.intern_string(s);
                    }
                }
            }
            _ => {}
        }
    }


    /// w89b：赋值目标（左值）对象/下标表达式中的 CallIndirect 预注册。
    fn collect_call_indirect_types_lvalue(
        &self,
        target: &crate::chir::CHIRLValue,
        types: &mut wasm_encoder::TypeSection,
    ) {
        use crate::chir::CHIRLValue;
        match target {
            CHIRLValue::Field { object, .. } => {
                self.collect_call_indirect_types_expr(object, types)
            }
            CHIRLValue::Index { array, index } => {
                self.collect_call_indirect_types_expr(array, types);
                self.collect_call_indirect_types_expr(index, types);
            }
            CHIRLValue::Slice { array, start, end } => {
                self.collect_call_indirect_types_expr(array, types);
                self.collect_call_indirect_types_expr(start, types);
                self.collect_call_indirect_types_expr(end, types);
            }
            CHIRLValue::Local(_) | CHIRLValue::Global(_) => {}
        }
    }

    fn collect_call_indirect_types(&self, block: &CHIRBlock, types: &mut wasm_encoder::TypeSection) {        for stmt in &block.stmts {
            match stmt {
                CHIRStmt::Let { value, .. } => self.collect_call_indirect_types_expr(value, types),
                CHIRStmt::Assign { target, value } => {
                    self.collect_call_indirect_types_expr(value, types);
                    // w89b：赋值目标里的对象表达式（如 `f?(7).x = v` 的调用、
                    // `g()[i] %= v` 的调用）同样可能含 CallIndirect，须预注册签名，
                    // 否则发射期回退到 type 0（fd_write）造成签名失配。
                    self.collect_call_indirect_types_lvalue(target, types);
                }
                CHIRStmt::Expr(e) => self.collect_call_indirect_types_expr(e, types),
                CHIRStmt::Return(Some(e)) => self.collect_call_indirect_types_expr(e, types),
                // w60b：循环体中的 CallIndirect 也需预注册签名（sort(by:) 的
                // 比较器在 while 体内调用；缺失会使 find_or_create 回退到 type 0）。
                CHIRStmt::While { cond, body } => {
                    self.collect_call_indirect_types_expr(cond, types);
                    self.collect_call_indirect_types(body, types);
                }
                CHIRStmt::Loop { body } => self.collect_call_indirect_types(body, types),
                _ => {}
            }
        }
        if let Some(result) = &block.result {
            self.collect_call_indirect_types_expr(result, types);
        }
    }

    fn collect_call_indirect_types_expr(&self, expr: &CHIRExpr, types: &mut wasm_encoder::TypeSection) {
        match &expr.kind {
            CHIRExprKind::CallIndirect { args, callee, .. } => {
                let params: Vec<ValType> = args.iter().map(|a| a.wasm_ty).collect();
                let results = if matches!(expr.ty, Type::Unit | Type::Nothing) {
                    vec![]
                } else {
                    vec![expr.wasm_ty]
                };
                let key = (params.clone(), results.clone());
                let mut map = self.func_type_by_sig.borrow_mut();
                if !map.contains_key(&key) {
                    let idx = types.len();
                    types.ty().function(params, results);
                    map.insert(key, idx);
                }
                drop(map);
                // w76a（D1）：实参/被调者中可能嵌套 CallIndirect（如
                // `add(zero, f(val))` 的 f(val)）。此前只登记外层调用签名，
                // 内层未预登记 → 发射期 find_or_create 无法再扩 type 段，
                // 回退到 type 0（fd_write）造成签名失配（expected i32, found i64）。
                for a in args {
                    self.collect_call_indirect_types_expr(a, types);
                }
                self.collect_call_indirect_types_expr(callee, types);
            }
            CHIRExprKind::If { cond, then_block, else_block } => {
                self.collect_call_indirect_types_expr(cond, types);
                self.collect_call_indirect_types(then_block, types);
                if let Some(b) = else_block { self.collect_call_indirect_types(b, types); }
            }
            CHIRExprKind::Block(b) => self.collect_call_indirect_types(b, types),
            CHIRExprKind::Match { subject, arms } => {
                self.collect_call_indirect_types_expr(subject, types);
                for arm in arms {
                    self.collect_call_indirect_types(&arm.body, types);
                }
            }
            CHIRExprKind::Binary { left, right, .. } => {
                self.collect_call_indirect_types_expr(left, types);
                self.collect_call_indirect_types_expr(right, types);
            }
            CHIRExprKind::Call { args, .. } => {
                for a in args { self.collect_call_indirect_types_expr(a, types); }
            }
            CHIRExprKind::MethodCall { args, .. } => {
                for a in args { self.collect_call_indirect_types_expr(a, types); }
            }
            CHIRExprKind::Cast { expr: inner, .. } => self.collect_call_indirect_types_expr(inner, types),
            CHIRExprKind::FieldGet { object, .. } => {
                self.collect_call_indirect_types_expr(object, types);
            }
            CHIRExprKind::FieldSet { object, value, .. } => {
                self.collect_call_indirect_types_expr(object, types);
                self.collect_call_indirect_types_expr(value, types);
            }
            CHIRExprKind::Store { ptr, value, .. } => {
                self.collect_call_indirect_types_expr(ptr, types);
                self.collect_call_indirect_types_expr(value, types);
            }
            CHIRExprKind::Load { ptr, .. } => {
                self.collect_call_indirect_types_expr(ptr, types);
            }
            // w54c: println(x) 的参数可能包含 CallIndirect（如 Option.map(λ)）
            CHIRExprKind::Print { arg, .. } => {
                if let Some(a) = arg {
                    self.collect_call_indirect_types_expr(a, types);
                }
            }
            _ => {}
        }
    }

    /// 生成完整 WASM 模块
    pub fn generate(&mut self, program: &CHIRProgram) -> Vec<u8> {
        // ── 0. 预处理：收集字符串字面量，分配内存地址 ────────────────
        self.collect_strings_from_program(program);
        // w59a：预置 checked 助手抛异常时使用的消息字符串，保证 emit_raise_exc
        // 能在只读发射阶段取到地址（add/sub/mul 与数组越界）。
        // w60a：追加类型名与数组越界消息片段（动态拼接）。
        for m in [
            "add", "sub", "mul", "div", "mod", "shift", "pow", "IndexOutOfBounds",
            "OverflowException", "IndexOutOfBoundsException", "ArithmeticException",
            "NegativeArraySizeException", "ConcurrentModificationException", "Exception",
            "The length of the array is ", ", but the index is ", ".",
            // w86a（项 2）：ArrayList 越界异常动态消息片段（对齐 cjc 1.0.5）。
            "index: ", ", size: ",
            " cannot be less than 0 or greater than the arraylist size: ",
            // w62c：std.convert parse 的 IllegalArgumentException 类型名与各消息
            "IllegalArgumentException",
            "The string is empty.", "The value part is empty.",
            "The part of value convert failed.",
            "Starting with \"+\" is illegal in Int64.",
            "The string does not comply with the floating point number syntax.",
            // w67d：切片越界异常动态消息片段（对齐 cjc 1.0.5）。
            ", and the range is out of bounds.",
            "The size of Array is ", ", start is ", ", length is ",
            // w69d：String 切片 UTF-8 边界非法的异常消息（对齐 cjc 1.0.5）。
            "Invalid utf8 byte sequence.",
            // w70b（项 4）：String 切片区间越界的动态消息片段（对齐 cjc 1.0.5）。
            "Invalid range start: ", " or end: ",
            // w130c：String 单字节下标越界动态消息片段（对齐 cjc 1.0.5）。
            "The length of the string is ",
            // w135b：Range 变量切片 step≠1 的 IllegalArgumentException 动态消息片段
            //（对齐 cjc 1.0.5："Illegal step N, step should be 1."）。
            "Illegal step ", ", step should be 1.",
            // w143a：Array.copyTo(dst, srcStart, dstStart, count) 的异常消息
            //（对齐 cjc 1.0.5；运行期助手 __arr_copy_to_range 使用）。
            "Negative copy length.", "Array negative index access.",
            "Copy length out of bounds.",
            // w175a：std.random 的 IllegalArgumentException 动态消息片段
            //（对齐 cjc 1.0.5：upper 非正 / nextBits 位宽越界）。
            "Upper must be positive, got: ",
            "Bits cannot be 0.", "Bits must be less than or equal to 64.",
        ] {
            self.intern_string(m);
        }
        // w128c：修订版整数 parse 的类型化符号错误消息与除零消息（运行期助手
        // 按目标类型抛出，消息含类型名，须与 cjc 1.0.5 逐字一致）。
        for t in ["Int8", "Int16", "Int32", "Int64", "UInt8", "UInt16", "UInt32", "UInt64"] {
            self.intern_string(&format!("Starting with \"+\" is illegal in {}.", t));
        }
        for t in ["UInt8", "UInt16", "UInt32", "UInt64"] {
            self.intern_string(&format!("Starting with \"-\" is illegal in {}.", t));
        }
        self.intern_string("Divided by zero!");
        // w61a：保留多帧调用栈缓冲（数据区零初始化区，不进入字符串表），并预登记
        // 每个函数的栈帧显示名（"default.f(Int64)"），供运行期压帧使用。
        self.frame_buf_addr = self.reserve_data(FRAME_CAP * 8);
        self.exc_frames_addr = self.reserve_data(FRAME_CAP * 8);
        self.out_buf_addr = self.reserve_data(OUT_BUF_CAP);
        for func in &program.functions {
            let mut name = format!("default.{}(", func.name);
            for (i, p) in func.params.iter().enumerate() {
                if i > 0 {
                    name.push(',');
                }
                name.push_str(&Self::frame_type_display(&p.ty));
            }
            name.push(')');
            let addr = self.intern_string(&name);
            self.frame_name_addrs.insert(func.name.clone(), addr);
        }
        // ConcurrentModificationException 在 cjc 中由 std 迭代器抛出，未捕获栈
        // 含固定 std 内部帧；此处预置同款文本以字节级对齐 cjc 1.0.5。
        for m in [
            "\t at std.collection.ConcurrentModificationException::init()(/opt/cangjieBuildWorkSpace/cangjie_runtime/std/libs/std/collection/concurrent_modification_exception.cj:13)",
            "\t at _CNac15ForwardIteratorIG_G0_E4nextHv.exception_outlined_func(/opt/cangjieBuildWorkSpace/cangjie_runtime/std/libs/std/collection/tree_map.cj:1020)",
            "\t at std.collection.HashMapIterator<...>::next()(/opt/cangjieBuildWorkSpace/cangjie_runtime/std/libs/std/collection/hash_map.cj:1174)",
        ] {
            self.intern_string(m);
        }

        // ── 0b. 构建结构体/类字段偏移表 ────────────────────────────────
        self.build_type_layout_info(program);
        // w56a：static 字段全局槽（跨实例/跨方法共享）。
        self.build_static_globals(program);

        // ── 用户函数索引 = 导入数量 + 用户序号 ─────────────────────────
        // 支持重载：用 "name$arity" 修饰名精确匹配；原名作为 fallback
        for (i, func) in program.functions.iter().enumerate() {
            let idx = IMPORT_COUNT + i as u32;
            let mangled = format!("{}${}", func.name, func.params.len());
            self.func_indices.insert(mangled, idx);
            self.func_indices.entry(func.name.clone()).or_insert(idx);
            // 记录函数是否为 void（Unit 返回）
            let is_void = matches!(func.return_ty, Type::Unit | Type::Nothing);
            self.func_void_map.insert(idx, is_void);
            // 记录函数参数类型（用于 call 指令前的参数类型修正）
            let param_tys: Vec<ValType> = func.params.iter().map(|p| p.wasm_ty).collect();
            self.func_param_types.insert(idx, param_tys);
        }

        // ── 预注册运行时助手函数索引（在用户函数之后）─────────────────
        let user_count = program.functions.len() as u32;
        // RT 函数参数类型（与 RT_NAMES 顺序一一对应）
        const RT_PARAM_TYPES: &[&[ValType]] = &[
            &[ValType::I64],                          // __rt_println_i64
            &[ValType::I64],                          // __rt_print_i64
            &[ValType::I32],                          // __rt_println_str
            &[ValType::I32],                          // __rt_print_str
            &[ValType::I32],                          // __rt_println_bool
            &[ValType::I32],                          // __rt_print_bool
            &[],                                      // __rt_println_empty
            &[ValType::I32],                          // __alloc
            &[ValType::F64],                          // sin
            &[ValType::F64],                          // cos
            &[ValType::F64],                          // tan
            &[ValType::F64],                          // exp
            &[ValType::F64],                          // log
            &[ValType::F64, ValType::F64],            // pow
            &[ValType::I64],                          // __i64_to_str
            &[ValType::I32],                          // __bool_to_str
            &[ValType::I32],                          // __str_to_i64
            &[ValType::I32, ValType::I32],            // __str_concat
            &[ValType::F64],                          // __f64_to_str
            &[],                                      // now
            &[],                                      // randomInt64
            &[],                                      // randomFloat64
            &[ValType::I32, ValType::I32],            // __str_contains
            &[ValType::I32, ValType::I32],            // __str_starts_with
            &[ValType::I32, ValType::I32],            // __str_ends_with
            &[ValType::I32, ValType::I32, ValType::I32], // __str_trim (str, mode, chars)
            &[ValType::I32],                          // __str_to_array
            &[ValType::I32, ValType::I32, ValType::I64], // __str_index_of (haystack, needle, from → Option ptr)
            &[ValType::I32, ValType::I32, ValType::I32], // __str_replace
            &[],                                      // __arraylist_new
            &[ValType::I32, ValType::I64],            // __arraylist_append
            &[ValType::I32, ValType::I64],            // __arraylist_get
            &[ValType::I32, ValType::I64, ValType::I64], // __arraylist_set
            &[ValType::I32, ValType::I64],            // __arraylist_remove
            &[ValType::I32],                          // __arraylist_size
            &[],                                      // __hashmap_new
            &[ValType::I32, ValType::I64, ValType::I64], // __hashmap_put
            &[ValType::I32, ValType::I64],            // __hashmap_get
            &[ValType::I32, ValType::I64],            // __hashmap_contains
            &[ValType::I32, ValType::I64],            // __hashmap_remove
            &[ValType::I32],                          // __hashmap_size
            &[],                                      // __hashset_new
            &[ValType::I32, ValType::I64],            // __hashset_add
            &[ValType::I32, ValType::I64],            // __hashset_contains
            &[ValType::I32],                          // __hashset_size
            &[ValType::I64, ValType::I64],            // __pow_i64
            &[ValType::F64, ValType::F64],            // __pow_f64
            &[ValType::I32, ValType::I32],            // __str_repeat (str_ptr, count)
            // w31a: checked 模式助手（顺序须与 RT_NAMES 一致）
            &[ValType::I32, ValType::I32],            // __checked_add_i32
            &[ValType::I32, ValType::I32],            // __checked_sub_i32
            &[ValType::I32, ValType::I32],            // __checked_mul_i32
            &[ValType::I64, ValType::I64],            // __checked_add_i64
            &[ValType::I64, ValType::I64],            // __checked_sub_i64
            &[ValType::I64, ValType::I64],            // __checked_mul_i64
            &[ValType::I32, ValType::I32],            // __checked_addu_i32
            &[ValType::I32, ValType::I32],            // __checked_subu_i32
            &[ValType::I32, ValType::I32],            // __checked_mulu_i32
            &[ValType::I64, ValType::I64],            // __checked_addu_i64
            &[ValType::I64, ValType::I64],            // __checked_subu_i64
            &[ValType::I64, ValType::I64],            // __checked_mulu_i64
            &[ValType::I32, ValType::I32],            // __checked_str_eq
            &[ValType::I32, ValType::I32],            // __arr_get_i32
            &[ValType::I32, ValType::I32],            // __arr_get_i64
            &[ValType::I32, ValType::I32],            // __arr_get_f64
            &[ValType::I32, ValType::I32, ValType::I32], // __arr_set_i32
            &[ValType::I32, ValType::I32, ValType::I64], // __arr_set_i64
            &[ValType::I32, ValType::I32, ValType::F64], // __arr_set_f64
            // w52b: String API 余项
            &[ValType::I32, ValType::I32, ValType::I64], // __str_index_of_byte (hay, byte, from)
            &[ValType::I32, ValType::I32, ValType::I64], // __str_last_index_of (hay, needle, from)
            &[ValType::I32, ValType::I32, ValType::I64], // __str_last_index_of_byte (hay, byte, from)
            // w54a: Array API 余项
            &[ValType::I32, ValType::I64, ValType::I32, ValType::I32], // __arr_index_of (arr, needle, esize, kind)
            &[ValType::I32, ValType::F64, ValType::I32, ValType::I32], // __arr_index_of_f (arr, needle, esize, is_f32)
            &[ValType::I32, ValType::I64, ValType::I64, ValType::I32], // __arr_slice (arr, start, len, esize)
            &[ValType::I32, ValType::I32, ValType::I32],               // __arr_concat (a, b, esize)
            // w54c
            &[ValType::I64],                          // __u64_to_str
            // w54b: String API / 迭代 / 插值余项
            &[ValType::I32, ValType::I32],            // __str_split (str, sep)
            &[ValType::I32, ValType::I64, ValType::I64], // __str_substring (str, start, end)
            &[ValType::I32, ValType::I64, ValType::I32], // __str_pad_start (str, n, pad)
            &[ValType::I32, ValType::I64, ValType::I32], // __str_pad_end (str, n, pad)
            &[ValType::I32],                          // __str_ascii_lower
            &[ValType::I32],                          // __str_ascii_upper
            &[ValType::I32, ValType::I32],            // __str_count (str, sub) → i64
            &[ValType::I32, ValType::I32],            // __str_compare (a, b) → i32
            &[ValType::I32],                          // __str_lines
            &[ValType::I32, ValType::I64],            // __str_byte_at (str, idx)
            &[ValType::I32],                          // __rune_to_str (rune)
            // w55c: HashMap<String,_> 内容哈希助手（此前遗漏，w56d 补齐以保持索引对齐）
            &[ValType::I32],                          // __str_hash (str) → i64
            &[ValType::I32, ValType::I32, ValType::I64], // __hashmap_put_str (map, key, val)
            &[ValType::I32, ValType::I32],            // __hashmap_get_str (map, key) → i64
            &[ValType::I32, ValType::I32],            // __hashmap_contains_str (map, key) → i32
            // w56d: 容器方法余项
            &[ValType::I32, ValType::I64, ValType::I64], // __arraylist_insert (list, idx, val)
            &[ValType::I32, ValType::I32],            // __hashmap_remove_str (map, key)
            &[ValType::I32, ValType::I64],            // __hashset_remove (set, val)
            &[ValType::F64],                          // __f64_int_str (val) → i32
            &[ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32], // __hashmap_keys (map, mode, esize, eq_fn, hash_fn) → i32
            // w59b（补齐此前缺失的条目，保持 RT_PARAM_TYPES 与 RT_NAMES 位置一一对应）
            &[ValType::I32],                          // __rt_eprint_str (str) → ()
            &[ValType::I32],                          // __rt_eprintln_str (str) → ()
            &[ValType::I32],                          // __hashmap_grow (map) → ()
            &[ValType::I32],                          // __hashset_grow (set) → ()
            &[ValType::I32],                          // __hashmap_grow_str (map) → ()
            // w61a
            &[],                                      // __exc_snapshot () → ()
            &[ValType::I32, ValType::I32],            // __out_write (pptr, plen) → ()
            &[],                                      // __out_flush () → ()
            // w62b: __str_rune_at(str, idx) → i32
            &[ValType::I32, ValType::I64],            // __str_rune_at (str, idx) → i32
            // w62c: parse 助手
            &[ValType::I32],                          // __parse_i64 (str) → i64
            &[ValType::I32],                          // __parse_f64 (str) → f64
            // w67d（按合并后 RT_NAMES 顺序：slice_guard 与 HashSet<struct> 三助手在 flatten/zip 之前）
            &[ValType::I32, ValType::I64, ValType::I64, ValType::I32], // __arr_slice_guard
            &[ValType::I32, ValType::I64, ValType::I64, ValType::I32], // __hashset_add_struct
            &[ValType::I32, ValType::I64, ValType::I32], // __hashset_contains_struct
            &[ValType::I32, ValType::I64, ValType::I32], // __hashset_remove_struct
            // w67c: flatten 助手
            &[ValType::I32, ValType::I32],            // __arr_flat (outer, elem_size) → i32
            // w67c: zip 助手
            &[ValType::I32, ValType::I32, ValType::I32, ValType::I32], // __arr_zip (a, b, esize_a, esize_b) → i32
            // w69d: toRuneArray 助手
            &[ValType::I32],                          // __str_to_rune_array (str) → i32
            // w69d: Rune/字节数组 → String 助手
            &[ValType::I32],                          // __runes_to_str (arr) → i32
            &[ValType::I32, ValType::I32],            // __arr_bytes_to_str (arr, stride) → i32
            // w70b（项 1）: zip(b) 部分应用闭包调用目标
            &[ValType::I32, ValType::I32],            // __zip_curried (env, a) → i32
            // w70b（项 3）: HashMap.toArray() → Array<(K,V)>
            &[ValType::I32, ValType::I32, ValType::I32, ValType::I32], // __hashmap_to_array (map, key_is_str, eq_fn, hash_fn) → i32
            // w72a（D5）：Hashable struct 键（须与 RT_NAMES 尾部同序）
            &[ValType::I32, ValType::I64, ValType::I64, ValType::I64, ValType::I32, ValType::I32], // __hashmap_put_struct (map, key, val, hash, eq_fn, hash_fn) → ()
            &[ValType::I32, ValType::I64, ValType::I32], // __hashmap_get_struct (map, key, eq_fn) → i64
            &[ValType::I32, ValType::I64, ValType::I32], // __hashmap_contains_struct (map, key, eq_fn) → i32
            &[ValType::I32, ValType::I64, ValType::I32], // __hashmap_remove_struct (map, key, eq_fn) → i64
        ];
        for (i, name) in RT_NAMES.iter().enumerate() {
            let idx = IMPORT_COUNT + user_count + i as u32;
            self.func_indices.insert(name.to_string(), idx);
            if let Some(params) = RT_PARAM_TYPES.get(i) {
                self.func_param_types.insert(idx, params.to_vec());
            }
        }
        // w67d：新增助手（追加在 RT_PARAM_TYPES 历史长度之外）按名字显式登记
        // 形参类型，避免依赖位置数组的对齐（该数组历史上短于 RT_NAMES）。
        for (name, params) in [
            (RT_ARR_SLICE_GUARD, vec![ValType::I32, ValType::I64, ValType::I64, ValType::I32]),
            (RT_HASHSET_ADD_STRUCT, vec![ValType::I32, ValType::I64, ValType::I64, ValType::I32, ValType::I32]),
            (RT_HASHSET_CONTAINS_STRUCT, vec![ValType::I32, ValType::I64, ValType::I32]),
            (RT_HASHSET_REMOVE_STRUCT, vec![ValType::I32, ValType::I64, ValType::I32]),
            // w74b（D5）：Option 键助手
            (RT_OPTION_HASH_I64, vec![ValType::I32]),
            (RT_OPTION_EQ_I64, vec![ValType::I32, ValType::I32]),
            // w75b（项 3）：Option<String>/Option<class> 键助手
            (RT_OPTION_HASH_STR, vec![ValType::I32]),
            (RT_OPTION_EQ_STR, vec![ValType::I32, ValType::I32]),
            (RT_OPTION_HASH_PTR, vec![ValType::I32]),
            (RT_OPTION_EQ_PTR, vec![ValType::I32, ValType::I32]),
            // w78b（项 2）：String.hashCode() 的 wyhash 内容哈希
            (RT_STR_WYHASH, vec![ValType::I32]),
            // w85b（D10）：std.math.atan2(y, x)
            (RT_MATH_ATAN2, vec![ValType::F64, ValType::F64]),
            // w86a（项 2）：checked 模式 ArrayList 越界检查读/写
            (RT_ARRAYLIST_GET_CHK, vec![ValType::I32, ValType::I64]),
            (RT_ARRAYLIST_SET_CHK, vec![ValType::I32, ValType::I64, ValType::I64]),
            // w94a：Option<值类型载荷> 键哈希/相等
            (RT_OPTION_HASH_I32, vec![ValType::I32]),
            (RT_OPTION_EQ_I32, vec![ValType::I32, ValType::I32]),
            (RT_OPTION_HASH_F32, vec![ValType::I32]),
            (RT_OPTION_EQ_F32, vec![ValType::I32, ValType::I32]),
            (RT_OPTION_HASH_F64, vec![ValType::I32]),
            (RT_OPTION_EQ_F64, vec![ValType::I32, ValType::I32]),
            // w94a：HashSet 用户元素插入序快照
            (RT_HASHSET_ITER_ARRAY, vec![ValType::I32, ValType::I32, ValType::I32]),
            // w95a：HashSet<String> 内容哈希辅助（set, key 均为指针）
            (RT_HASHSET_GROW_STR, vec![ValType::I32]),
            (RT_HASHSET_ADD_STR, vec![ValType::I32, ValType::I32]),
            (RT_HASHSET_CONTAINS_STR, vec![ValType::I32, ValType::I32]),
            (RT_HASHSET_REMOVE_STR, vec![ValType::I32, ValType::I32]),
            // w104b：Float16 算术结果 half 精度舍回（f32 → f32）
            (RT_F16_ROUND, vec![ValType::F32]),
            // w124a：@OverflowSaturating 饱和助手（有符号 6 项 + 无符号 6 项）
            (RT_SAT_ADD_I32_S, vec![ValType::I32, ValType::I32]),
            (RT_SAT_SUB_I32_S, vec![ValType::I32, ValType::I32]),
            (RT_SAT_MUL_I32_S, vec![ValType::I32, ValType::I32]),
            (RT_SAT_ADD_I64_S, vec![ValType::I64, ValType::I64]),
            (RT_SAT_SUB_I64_S, vec![ValType::I64, ValType::I64]),
            (RT_SAT_MUL_I64_S, vec![ValType::I64, ValType::I64]),
            (RT_SAT_ADD_I32_U, vec![ValType::I32, ValType::I32]),
            (RT_SAT_SUB_I32_U, vec![ValType::I32, ValType::I32]),
            (RT_SAT_MUL_I32_U, vec![ValType::I32, ValType::I32]),
            (RT_SAT_ADD_I64_U, vec![ValType::I64, ValType::I64]),
            (RT_SAT_SUB_I64_U, vec![ValType::I64, ValType::I64]),
            (RT_SAT_MUL_I64_U, vec![ValType::I64, ValType::I64]),
            // w127c：toString(radix:) —— (val: i64, radix: i64) → string(i32)
            (RT_I64_TO_STR_RADIX, vec![ValType::I64, ValType::I64]),
            (RT_U64_TO_STR_RADIX, vec![ValType::I64, ValType::I64]),
            // w128c：修订版整数 parse —— (str: i32, radix: i64, flags: i32) → i64
            (RT_PARSE_INT_I8, vec![ValType::I32, ValType::I64, ValType::I32]),
            (RT_PARSE_INT_I16, vec![ValType::I32, ValType::I64, ValType::I32]),
            (RT_PARSE_INT_I32, vec![ValType::I32, ValType::I64, ValType::I32]),
            (RT_PARSE_INT_I64, vec![ValType::I32, ValType::I64, ValType::I32]),
            (RT_PARSE_INT_U8, vec![ValType::I32, ValType::I64, ValType::I32]),
            (RT_PARSE_INT_U16, vec![ValType::I32, ValType::I64, ValType::I32]),
            (RT_PARSE_INT_U32, vec![ValType::I32, ValType::I64, ValType::I32]),
            (RT_PARSE_INT_U64, vec![ValType::I32, ValType::I64, ValType::I32]),
            // w135b：Range 变量切片 step 校验 —— (step: i64) → ()
            (RT_RANGE_STEP_CHECK, vec![ValType::I64]),
            // w143a：Array.copyTo 4 参区间拷贝 / clone(Range) 计数 ——
            // (src, dst, srcStart, dstStart, count, esize) → ();
            // (arr, start, end, step, inclusive) → i64
            (RT_ARR_COPY_TO_RANGE, vec![
                ValType::I32, ValType::I32, ValType::I64, ValType::I64, ValType::I64, ValType::I32,
            ]),
            (RT_ARR_RANGE_COUNT, vec![
                ValType::I32, ValType::I64, ValType::I64, ValType::I64, ValType::I64,
            ]),
            // w146b：用户键 contains/get/remove 的 hashCode 预筛桶查找
            (RT_HASHMAP_STRUCT_HASHOP, vec![
                ValType::I32, ValType::I64, ValType::I64, ValType::I32, ValType::I32, ValType::I32,
            ]),
            (RT_HASHSET_STRUCT_HASHOP, vec![
                ValType::I32, ValType::I64, ValType::I64, ValType::I32, ValType::I32, ValType::I32,
            ]),
            // w156：Iterable/Collection 接口 for-in 的 RT 快照 (obj, esize, eq_fn) → i32
            (RT_IFACE_ITER_ARRAY, vec![ValType::I32, ValType::I32, ValType::I32]),
            // w158c：std 容器接口运行期判型 (obj) → i32
            (RT_IFACE_KIND, vec![ValType::I32]),
            // w168a：Random 构造 (seed: i64) → i32 / MT 抽取 (ptr: i32) → i64
            (RT_RANDOM_NEW, vec![ValType::I64]),
            (RT_RANDOM_NEXT, vec![ValType::I32]),
            // w168a：@OverflowWrapping 整数幂 (base: i64, exp: i64) → i64
            (RT_POW_I64_WRAP, vec![ValType::I64, ValType::I64]),
            // w169a：Random 带 upper 抽取 (ptr: i32, upper/mask/signbit: i64) → i64
            (RT_RANDOM_NEXT_UPPER, vec![ValType::I32, ValType::I64, ValType::I64, ValType::I64]),
        ] {
            if let Some(&idx) = self.func_indices.get(name) {
                self.func_param_types.insert(idx, params);
            }
        }

        let mut types = TypeSection::new();
        let mut imports = ImportSection::new();
        let mut functions = FunctionSection::new();
        let mut memories = MemorySection::new();
        let mut globals = GlobalSection::new();
        let mut exports = ExportSection::new();
        let mut codes = CodeSection::new();

        // ── 1. 类型段：先 WASI，再用户函数 ──────────────────────────
        // ty 0: fd_write
        types.ty().function(WASI_FD_WRITE_PARAMS.to_vec(), WASI_FD_WRITE_RESULTS.to_vec());
        // ty 1: proc_exit
        types.ty().function(WASI_PROC_EXIT_PARAMS.to_vec(), WASI_PROC_EXIT_RESULTS.to_vec());
        // ty 2: clock_time_get (i32, i64, i32) -> i32
        let ty_clock = types.len();
        types.ty().function(vec![ValType::I32, ValType::I64, ValType::I32], vec![ValType::I32]);
        // ty 3: random_get (i32, i32) -> i32
        let ty_random = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32], vec![ValType::I32]);
        // ty 4+: 用户函数
        let mut user_type_indices: Vec<u32> = Vec::new();
        // w154c：按签名结构去重。此前每函数无条件新建 type 条目，同签名的多个
        // 函数（如两个泛型实例的 λ 均 (i32,i64)->i64）产生结构相同、索引不同的
        // 重复条目；call_indirect 发射按 (params,results) 查 func_type_by_sig 命中
        // 首条目，而被调函数在函数段注册的是自己的条目——wasm 运行期按类型
        // **身份**（非结构）校验 → indirect call type mismatch trap。去重后同签名
        // 共享同一条目，查表与注册一致。
        let mut sig_dedup: HashMap<(Vec<ValType>, Vec<ValType>), u32> = HashMap::new();
        for func in &program.functions {
            let param_tys: Vec<ValType> = func.params.iter().map(|p| p.wasm_ty).collect();
            let result_tys = wasm_result_tys(&func.return_ty, func.return_wasm_ty);
            let type_idx = match sig_dedup.get(&(param_tys.clone(), result_tys.clone())) {
                Some(&idx) => idx,
                None => {
                    let idx = types.len();
                    types.ty().function(param_tys.clone(), result_tys.clone());
                    sig_dedup.insert((param_tys.clone(), result_tys.clone()), idx);
                    idx
                }
            };
            user_type_indices.push(type_idx);
            self.func_type_by_sig.borrow_mut().entry((param_tys, result_tys)).or_insert(type_idx);
        }

        // Pre-register CallIndirect type signatures so find_or_create_func_type_idx works
        for func in &program.functions {
            self.collect_call_indirect_types(&func.body, &mut types);
        }

        // ── 2. 导入段 ─────────────────────────────────────────────────
        imports.import(
            "wasi_snapshot_preview1",
            "fd_write",
            EntityType::Function(0), // ty idx 0
        );
        imports.import(
            "wasi_snapshot_preview1",
            "proc_exit",
            EntityType::Function(1), // ty idx 1
        );
        imports.import(
            "wasi_snapshot_preview1",
            "clock_time_get",
            EntityType::Function(ty_clock),
        );
        imports.import(
            "wasi_snapshot_preview1",
            "random_get",
            EntityType::Function(ty_random),
        );

        // ── 3. 函数段 ─────────────────────────────────────────────────
        for &type_idx in &user_type_indices {
            functions.function(type_idx);
        }
        // 运行时助手函数的类型索引（在用户函数之后添加）
        let rt_type_indices = self.register_rt_func_types(&mut types, &mut functions);

        // w31a：检查模式下生成 WASI `_start` 包装函数——调用 main，然后把
        // main 的返回值作为进程退出码（仓颉运行期语义：main(): Int64 的返回
        // 值为退出码；Unit 为 0）。默认模式下沿用 `_start = main` 别名。
        let checked_start: Option<(u32, u32, ValType, bool, Vec<ValType>)> = {
            let has_user_start = program.functions.iter().any(|f| f.name == "_start");
            if self.checked && !has_user_start {
                program.functions.iter().find(|f| f.name == "main").map(|main_func| {
                    let ty_start = types.len();
                    types.ty().function(vec![], vec![]);
                    functions.function(ty_start);
                    let start_idx = IMPORT_COUNT + user_count + RT_NAMES.len() as u32;
                    let main_idx = self.func_indices["main"];
                    let is_void = matches!(main_func.return_ty, Type::Unit | Type::Nothing);
                    let param_tys: Vec<ValType> =
                        main_func.params.iter().map(|p| p.wasm_ty).collect();
                    (main_idx, start_idx, main_func.return_wasm_ty, is_void, param_tys)
                })
            } else {
                None
            }
        };

        // ── 4. 内存段 ─────────────────────────────────────────────────
        // w154：初始页数按数据段末端（heap_start）缩放——特化类很多时数据段
        //（RTTI 名串等）可超 256KB，固定 4 页会使实例化期数据写入越界
        //（wasm trap: out of bounds memory access）。
        let heap_start = (self.data_offset + 7) & !7; // 对齐
        let min_pages = (((heap_start as u64) + 65535) / 65536 + 1).max(MEMORY_PAGES_MIN);
        memories.memory(MemoryType {
            minimum: min_pages,
            maximum: Some(MEMORY_PAGES_MAX),
            memory64: false,
            shared: false,
            page_size_log2: None,
        });

        // ── 5. 全局段：堆指针 + free list ──────────────────────────────
        // global 0: heap_ptr (可变 i32，初始指向字符串数据之后)
        globals.global(
            GlobalType { val_type: ValType::I32, mutable: true, shared: false },
            &ConstExpr::i32_const(heap_start as i32),
        );
        // global 1: free_list_head (可变 i32，空闲链表头，初始为 0)
        globals.global(
            GlobalType { val_type: ValType::I32, mutable: true, shared: false },
            &ConstExpr::i32_const(0),
        );
        // global 2..: w58a 异常状态槽（2=__exc_flag，3=__exc_val）+ w56a static 字段槽
        //（从 4 起；初值 0，默认值由 __static_fields_init 写入）。按 idx 升序发射。
        {
            let mut st: Vec<(&String, &(u32, ValType))> = self.static_global_indices.iter().collect();
            st.sort_by_key(|(_, (i, _))| *i);
            for (_, (gi, wt)) in st {
                let init = match wt {
                    ValType::I64 => ConstExpr::i64_const(0),
                    ValType::F32 => ConstExpr::f32_const(0.0),
                    ValType::F64 => ConstExpr::f64_const(0.0),
                    _ => ConstExpr::i32_const(*self.global_init_values.get(gi).unwrap_or(&0) as i32),
                };
                globals.global(
                    GlobalType { val_type: *wt, mutable: true, shared: false },
                    &init,
                );
            }
        }

        // ── 6. 导出段 ─────────────────────────────────────────────────
        exports.export("memory", ExportKind::Memory, 0);
        // 导出所有用户函数（用 HashSet 去重，防止同名函数多次导出导致 duplicate export 错误）
        let mut exported_names: std::collections::HashSet<String> = std::collections::HashSet::new();
        for func in &program.functions {
            let idx = self.func_indices[&func.name];
            if exported_names.insert(func.name.clone()) {
                exports.export(&func.name, ExportKind::Func, idx);
            }
        }
        // 兼容 WASI: _start = main（仅在用户未定义 _start 时添加）
        if let Some((_, start_idx, _, _, _)) = checked_start {
            // w31a：检查模式下的 _start 包装函数（带退出码传播）
            if exported_names.insert("_start".to_string()) {
                exports.export("_start", ExportKind::Func, start_idx);
            }
        } else if !exported_names.contains("_start") {
            if let Some(&main_idx) = self.func_indices.get("main") {
                if let Some(main_func) = program.functions.iter().find(|f| f.name == "main") {
                    if main_func.return_ty == Type::Unit {
                        exports.export("_start", ExportKind::Func, main_idx);
                    }
                }
            }
        }

        // ── 7. 代码段 ─────────────────────────────────────────────────
        for (fidx, func) in program.functions.iter().enumerate() {
            self.emit_function(func, &mut codes);
            if std::env::var("CJWASM_DEBUG_OFFSETS").is_ok() {
                let idx = IMPORT_COUNT + fidx as u32;
                let is_void = matches!(func.return_ty, Type::Unit | Type::Nothing);
                eprintln!("[codegen] func[{idx}] {name} void={is_void} params={params}",
                    name=func.name, params=func.params.len());
            }
        }
        // 运行时助手函数代码
        self.emit_rt_functions(&rt_type_indices, &mut codes);

        // w31a：检查模式下的 _start 包装函数代码（main 返回值 → proc_exit）
        if let Some((main_idx, _, ret_wasm, is_void, ref param_tys)) = checked_start {
            // w216a：`main(args: Array<String>)` —— 包装函数以空 argv 数组调用
            // main，否则零参调用带参函数生成非法 wasm（entry.md）。数组表示与
            // ArrayLiteral 一致：[len@0][元素...]（元素槽 i32）；空数组长度 0。
            let needs_argv = param_tys.len() == 1 && param_tys[0] == ValType::I32;
            let mut f = if needs_argv {
                wasm_encoder::Function::new(vec![(1, ValType::I32)])
            } else {
                wasm_encoder::Function::new(vec![])
            };
            if needs_argv {
                let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
                f.instruction(&Instruction::I32Const(8));
                f.instruction(&Instruction::Call(alloc_idx));
                f.instruction(&Instruction::LocalSet(0));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::I32Store(MemArg {
                    offset: 0,
                    align: 2,
                    memory_index: 0,
                }));
                f.instruction(&Instruction::LocalGet(0));
            }
            f.instruction(&Instruction::Call(main_idx));
            if is_void {
                f.instruction(&Instruction::I32Const(0));
            } else {
                match ret_wasm {
                    ValType::I64 => { f.instruction(&Instruction::I32WrapI64); }
                    ValType::F64 => { f.instruction(&Instruction::I32TruncF64S); }
                    _ => { /* I32 值直接作为退出码 */ }
                }
            }
            f.instruction(&Instruction::Call(IDX_PROC_EXIT));
            f.instruction(&Instruction::End);
            codes.function(&f);
        }

        // ── 8. 数据段：字符串常量 ─────────────────────────────────────
        let data_section = if !self.string_data.is_empty() {
            let mut data = wasm_encoder::DataSection::new();
            for (s, addr) in &self.string_data {
                let mut bytes = Vec::new();
                bytes.extend_from_slice(&(s.len() as i32).to_le_bytes());
                bytes.extend_from_slice(s.as_bytes());
                data.active(0, &ConstExpr::i32_const(*addr as i32), bytes);
            }
            Some(data)
        } else {
            None
        };

        // ── 函数表 (Table + Element) ──────────────────────────────────
        // total WASM functions = imports + user funcs + RT funcs
        let total_funcs = (IMPORT_COUNT + user_count + RT_NAMES.len() as u32
            + if checked_start.is_some() { 1 } else { 0 }) as u64;
        let table_size = if total_funcs > 0 { total_funcs } else { 1 };
        let mut tables = wasm_encoder::TableSection::new();
        tables.table(wasm_encoder::TableType {
            element_type: wasm_encoder::RefType::FUNCREF,
            minimum: table_size,
            maximum: Some(table_size),
            table64: false,
            shared: false,
        });

        let all_func_indices: Vec<u32> = (0..total_funcs as u32).collect();
        let mut elements = wasm_encoder::ElementSection::new();
        elements.active(
            Some(0),
            &ConstExpr::i32_const(0),
            wasm_encoder::Elements::Functions(std::borrow::Cow::Owned(all_func_indices)),
        );

        // ── 组装（WASM 段顺序必须按规范） ─────────────────────────────
        let mut module = Module::new();
        module.section(&types);
        module.section(&imports);
        module.section(&functions);
        module.section(&tables);
        module.section(&memories);
        module.section(&globals);
        module.section(&exports);
        module.section(&elements);
        module.section(&codes);
        if let Some(ds) = &data_section {
            module.section(ds);
        }
        module.finish()
    }

    // ─── 运行时助手函数注册 ────────────────────────────────────────────────

    /// 为运行时助手注册类型/函数段，返回每个助手的 (type_idx, wasm_func_idx) 对
    fn register_rt_func_types(
        &self,
        types: &mut TypeSection,
        functions: &mut FunctionSection,
    ) -> Vec<u32> {
        let mut rt_type_indices = Vec::new();
        // i64 → void: __rt_println_i64, __rt_print_i64
        let ty_i64_void = types.len();
        types.ty().function(vec![ValType::I64], vec![]);
        functions.function(ty_i64_void);
        rt_type_indices.push(ty_i64_void); // println_i64
        functions.function(ty_i64_void);
        rt_type_indices.push(ty_i64_void); // print_i64
        // i32 → void: __rt_println_str, __rt_print_str, __rt_println_bool, __rt_print_bool
        let ty_i32_void = types.len();
        types.ty().function(vec![ValType::I32], vec![]);
        functions.function(ty_i32_void);
        rt_type_indices.push(ty_i32_void); // println_str
        functions.function(ty_i32_void);
        rt_type_indices.push(ty_i32_void); // print_str
        functions.function(ty_i32_void);
        rt_type_indices.push(ty_i32_void); // println_bool
        functions.function(ty_i32_void);
        rt_type_indices.push(ty_i32_void); // print_bool
        // () → void: __rt_println_empty
        let ty_void_void = types.len();
        types.ty().function(vec![], vec![]);
        functions.function(ty_void_void);
        rt_type_indices.push(ty_void_void); // println_empty
        // i32 → i32: __alloc
        let ty_i32_i32 = types.len();
        types.ty().function(vec![ValType::I32], vec![ValType::I32]);
        functions.function(ty_i32_i32);
        rt_type_indices.push(ty_i32_i32); // __alloc
        // f64 → f64: sin, cos, tan, exp, log
        let ty_f64_f64 = types.len();
        types.ty().function(vec![ValType::F64], vec![ValType::F64]);
        for _ in 0..5 {
            functions.function(ty_f64_f64);
            rt_type_indices.push(ty_f64_f64);
        }
        // (f64, f64) → f64: pow
        let ty_f64f64_f64 = types.len();
        types.ty().function(vec![ValType::F64, ValType::F64], vec![ValType::F64]);
        functions.function(ty_f64f64_f64);
        rt_type_indices.push(ty_f64f64_f64);
        // i64 → i32: __i64_to_str (returns string pointer)
        let ty_i64_i32 = types.len();
        types.ty().function(vec![ValType::I64], vec![ValType::I32]);
        functions.function(ty_i64_i32);
        rt_type_indices.push(ty_i64_i32);
        // i32 → i32: __bool_to_str (bool as i32 → string pointer)
        functions.function(ty_i32_i32);
        rt_type_indices.push(ty_i32_i32);
        // i32 → i64: __str_to_i64 (string pointer → i64)
        let ty_i32_i64 = types.len();
        types.ty().function(vec![ValType::I32], vec![ValType::I64]);
        // w146b：登记到 CallIndirect 签名表——用户键桶查找助手的 hashCode
        // call_indirect 依赖该签名索引；此前未登记会回退 type 0（fd_write）非法。
        self.func_type_by_sig
            .borrow_mut()
            .entry((vec![ValType::I32], vec![ValType::I64]))
            .or_insert(ty_i32_i64);
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        // (i32, i32) → i32: __str_concat (str_ptr, str_ptr → str_ptr)
        let ty_i32i32_i32 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32], vec![ValType::I32]);
        // w67d：登记到 CallIndirect 签名表，供 HashSet<struct> 的 operator ==
        // call_indirect 在无同名用户函数签名时也能取到该类型索引。
        self.func_type_by_sig
            .borrow_mut()
            .entry((vec![ValType::I32, ValType::I32], vec![ValType::I32]))
            .or_insert(ty_i32i32_i32);
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // f64 → i32: __f64_to_str (float → string pointer)
        let ty_f64_i32 = types.len();
        types.ty().function(vec![ValType::F64], vec![ValType::I32]);
        functions.function(ty_f64_i32);
        rt_type_indices.push(ty_f64_i32);
        // () → i64: now (returns nanosecond timestamp)
        let ty_void_i64 = types.len();
        types.ty().function(vec![], vec![ValType::I64]);
        functions.function(ty_void_i64);
        rt_type_indices.push(ty_void_i64);
        // () → i64: randomInt64
        functions.function(ty_void_i64);
        rt_type_indices.push(ty_void_i64);
        // () → f64: randomFloat64
        let ty_void_f64 = types.len();
        types.ty().function(vec![], vec![ValType::F64]);
        functions.function(ty_void_f64);
        rt_type_indices.push(ty_void_f64);
        // (i32, i32) → i32: __str_contains, __str_starts_with, __str_ends_with
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // (i32, i32, i32) → i32: __str_trim (str, mode, chars)
        let ty_trim3_i32 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_trim3_i32);
        rt_type_indices.push(ty_trim3_i32);
        // i32 → i32: __str_to_array (string → array pointer)
        functions.function(ty_i32_i32);
        rt_type_indices.push(ty_i32_i32);
        // (i32, i32, i64) → i32: __str_index_of (haystack, needle, fromIndex → Option 盒指针)
        let ty_i32i32i64_i32 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32, ValType::I64], vec![ValType::I32]);
        functions.function(ty_i32i32i64_i32);
        rt_type_indices.push(ty_i32i32i64_i32);
        // (i32, i32, i32) → i32: __str_replace (str, old, new → new_str)
        let ty_i32i32i32_i32 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
        functions.function(ty_i32i32i32_i32 as u32);
        rt_type_indices.push(ty_i32i32i32_i32 as u32);
        // Collections (order must match RT_NAMES)
        // () → i32: __arraylist_new
        let ty_void_i32 = types.len();
        types.ty().function(vec![], vec![ValType::I32]);
        functions.function(ty_void_i32);
        rt_type_indices.push(ty_void_i32);
        // (i32, i64) → void: __arraylist_append
        let ty_i32i64_void = types.len();
        types.ty().function(vec![ValType::I32, ValType::I64], vec![]);
        functions.function(ty_i32i64_void);
        rt_type_indices.push(ty_i32i64_void);
        // (i32, i64) → i64: __arraylist_get
        let ty_i32i64_i64 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I64], vec![ValType::I64]);
        functions.function(ty_i32i64_i64);
        rt_type_indices.push(ty_i32i64_i64);
        // (i32, i64, i64) → void: __arraylist_set
        let ty_i32i64i64_void = types.len();
        types.ty().function(vec![ValType::I32, ValType::I64, ValType::I64], vec![]);
        functions.function(ty_i32i64i64_void);
        rt_type_indices.push(ty_i32i64i64_void);
        // (i32, i64) → i64: __arraylist_remove
        functions.function(ty_i32i64_i64);
        rt_type_indices.push(ty_i32i64_i64);
        // (i32) → i64: __arraylist_size
        let ty_i32_i64 = types.len();
        types.ty().function(vec![ValType::I32], vec![ValType::I64]);
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        // () → i32: __hashmap_new
        functions.function(ty_void_i32);
        rt_type_indices.push(ty_void_i32);
        // (i32, i64, i64) → void: __hashmap_put
        functions.function(ty_i32i64i64_void);
        rt_type_indices.push(ty_i32i64i64_void);
        // (i32, i64) → i64: __hashmap_get
        functions.function(ty_i32i64_i64);
        rt_type_indices.push(ty_i32i64_i64);
        // (i32, i64) → i32: __hashmap_contains
        let ty_i32i64_i32 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I64], vec![ValType::I32]);
        functions.function(ty_i32i64_i32);
        rt_type_indices.push(ty_i32i64_i32);
        // (i32, i64) → i64: __hashmap_remove
        functions.function(ty_i32i64_i64);
        rt_type_indices.push(ty_i32i64_i64);
        // (i32) → i64: __hashmap_size
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        // () → i32: __hashset_new
        functions.function(ty_void_i32);
        rt_type_indices.push(ty_void_i32);
        // (i32, i64) → void: __hashset_add
        functions.function(ty_i32i64_void);
        rt_type_indices.push(ty_i32i64_void);
        // (i32, i64) → i32: __hashset_contains
        functions.function(ty_i32i64_i32);
        rt_type_indices.push(ty_i32i64_i32);
        // (i32) → i64: __hashset_size
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        // (i64, i64) → i64: __pow_i64
        let ty_i64i64_i64 = types.len();
        types.ty().function(vec![ValType::I64, ValType::I64], vec![ValType::I64]);
        functions.function(ty_i64i64_i64);
        rt_type_indices.push(ty_i64i64_i64);
        // (f64, f64) → f64: __pow_f64
        let ty_f64f64_f64 = types.len();
        types.ty().function(vec![ValType::F64, ValType::F64], vec![ValType::F64]);
        functions.function(ty_f64f64_f64);
        rt_type_indices.push(ty_f64f64_f64);
        // (i32, i32) → i32: __str_repeat
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // ── w31a: checked 模式助手（顺序须与 RT_NAMES 一致）──
        // 有符号 add/sub/mul i32
        for _ in 0..3 {
            functions.function(ty_i32i32_i32);
            rt_type_indices.push(ty_i32i32_i32);
        }
        // 有符号 add/sub/mul i64
        for _ in 0..3 {
            functions.function(ty_i64i64_i64);
            rt_type_indices.push(ty_i64i64_i64);
        }
        // 无符号 add/sub/mul i32
        for _ in 0..3 {
            functions.function(ty_i32i32_i32);
            rt_type_indices.push(ty_i32i32_i32);
        }
        // 无符号 add/sub/mul i64
        for _ in 0..3 {
            functions.function(ty_i64i64_i64);
            rt_type_indices.push(ty_i64i64_i64);
        }
        // __checked_str_eq: (i32, i32) → i32
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // __arr_get_i32: (i32, i32) → i32
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // __arr_get_i64: (i32, i32) → i64
        let ty_i32i32_i64 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32], vec![ValType::I64]);
        functions.function(ty_i32i32_i64);
        rt_type_indices.push(ty_i32i32_i64);
        // __arr_get_f64: (i32, i32) → f64
        let ty_i32i32_f64 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32], vec![ValType::F64]);
        functions.function(ty_i32i32_f64);
        rt_type_indices.push(ty_i32i32_f64);
        // __arr_set_i32: (i32, i32, i32) → ()
        let ty_i32i32i32_void = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32, ValType::I32], vec![]);
        functions.function(ty_i32i32i32_void);
        rt_type_indices.push(ty_i32i32i32_void);
        // __arr_set_i64: (i32, i32, i64) → ()
        let ty_i32i32i64_void = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32, ValType::I64], vec![]);
        functions.function(ty_i32i32i64_void);
        rt_type_indices.push(ty_i32i32i64_void);
        // __arr_set_f64: (i32, i32, f64) → ()
        let ty_i32i32f64_void = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32, ValType::F64], vec![]);
        functions.function(ty_i32i32f64_void);
        rt_type_indices.push(ty_i32i32f64_void);
        // w52b: String API 余项（均为 (i32, i32, i64) → i32）
        for _ in 0..3 {
            functions.function(ty_i32i32i64_i32);
            rt_type_indices.push(ty_i32i32i64_i32);
        }
        // ── w54a: Array API 余项（顺序须与 RT_NAMES 一致）──
        // __arr_index_of: (i32, i64, i32, i32) → i32
        let ty_i32i64i32i32_i32 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I32, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_i32i64i32i32_i32);
        rt_type_indices.push(ty_i32i64i32i32_i32);
        // __arr_index_of_f: (i32, f64, i32, i32) → i32
        let ty_i32f64i32i32_i32 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::F64, ValType::I32, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_i32f64i32i32_i32);
        rt_type_indices.push(ty_i32f64i32i32_i32);
        // __arr_slice: (i32, i64, i64, i32) → i32
        let ty_i32i64i64i32_i32 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I64, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_i32i64i64i32_i32);
        rt_type_indices.push(ty_i32i64i64i32_i32);
        // __arr_concat: (i32, i32, i32) → i32
        functions.function(ty_i32i32i32_i32);
        rt_type_indices.push(ty_i32i32i32_i32);
        // w54c: __u64_to_str: (i64) → i32
        functions.function(ty_i64_i32);
        rt_type_indices.push(ty_i64_i32);
        // ── w54b: String API / 迭代 / 插值余项（顺序须与 RT_NAMES 一致）──
        // __str_split: (i32, i32) → i32
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // __str_substring: (i32, i64, i64) → i32
        let ty_i32i64i64_i32 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I64, ValType::I64], vec![ValType::I32]);
        functions.function(ty_i32i64i64_i32);
        rt_type_indices.push(ty_i32i64i64_i32);
        // __str_pad_start / __str_pad_end: (i32, i64, i32) → i32
        let ty_i32i64i32_i32 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I64, ValType::I32], vec![ValType::I32]);
        functions.function(ty_i32i64i32_i32);
        rt_type_indices.push(ty_i32i64i32_i32);
        functions.function(ty_i32i64i32_i32);
        rt_type_indices.push(ty_i32i64i32_i32);
        // __str_ascii_lower / __str_ascii_upper: (i32) → i32
        functions.function(ty_i32_i32);
        rt_type_indices.push(ty_i32_i32);
        functions.function(ty_i32_i32);
        rt_type_indices.push(ty_i32_i32);
        // __str_count: (i32, i32) → i64
        let ty_i32i32_i64 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32], vec![ValType::I64]);
        functions.function(ty_i32i32_i64);
        rt_type_indices.push(ty_i32i32_i64);
        // __str_compare: (i32, i32) → i32
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // __str_lines: (i32) → i32
        functions.function(ty_i32_i32);
        rt_type_indices.push(ty_i32_i32);
        // __str_byte_at: (i32, i64) → i32
        let ty_i32i64_i32 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I64], vec![ValType::I32]);
        functions.function(ty_i32i64_i32);
        rt_type_indices.push(ty_i32i64_i32);
        // __rune_to_str: (i32) → i32
        functions.function(ty_i32_i32);
        rt_type_indices.push(ty_i32_i32);
        // ── w55c: HashMap<String,_> 内容哈希助手（顺序须与 RT_NAMES 一致）──
        // __str_hash: (i32) → i64
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        // __hashmap_put_str: (i32, i32, i64) → ()
        let ty_i32i32i64_void = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32, ValType::I64], vec![]);
        functions.function(ty_i32i32i64_void);
        rt_type_indices.push(ty_i32i32i64_void);
        // __hashmap_get_str: (i32, i32) → i64
        functions.function(ty_i32i32_i64);
        rt_type_indices.push(ty_i32i32_i64);
        // __hashmap_contains_str: (i32, i32) → i32
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // ── w56d: 容器方法余项（顺序须与 RT_NAMES 一致）──
        // __arraylist_insert: (i32, i64, i64) → ()
        functions.function(ty_i32i64i64_void);
        rt_type_indices.push(ty_i32i64i64_void);
        // __hashmap_remove_str: (i32, i32) → i64
        functions.function(ty_i32i32_i64);
        rt_type_indices.push(ty_i32i32_i64);
        // __hashset_remove: (i32, i64) → ()
        functions.function(ty_i32i64_void);
        rt_type_indices.push(ty_i32i64_void);
        // __f64_int_str: (f64) → i32
        let ty_f64_i32 = types.len();
        types.ty().function(vec![ValType::F64], vec![ValType::I32]);
        functions.function(ty_f64_i32);
        rt_type_indices.push(ty_f64_i32);
        // __hashmap_keys: (i32, i32, i32, i32, i32) → i32
        // w147b：末位追加 hash_fn（用户键的 hashCode），供内部迭代按 hash+eq 取值。
        let ty_hm_keys_i32 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_hm_keys_i32);
        rt_type_indices.push(ty_hm_keys_i32);
        // ── w59b: stderr 字符串打印（顺序须与 RT_NAMES 一致）──
        // __rt_eprint_str / __rt_eprintln_str: (i32) → ()
        functions.function(ty_i32_void);
        rt_type_indices.push(ty_i32_void);
        functions.function(ty_i32_void);
        rt_type_indices.push(ty_i32_void);
        // ── w59b: 哈希容器扩容（顺序须与 RT_NAMES 一致）──
        // __hashmap_grow / __hashset_grow: (i32) → ()
        functions.function(ty_i32_void);
        rt_type_indices.push(ty_i32_void);
        functions.function(ty_i32_void);
        rt_type_indices.push(ty_i32_void);
        // __hashmap_grow_str: (i32) → ()
        functions.function(ty_i32_void);
        rt_type_indices.push(ty_i32_void);
        // w61a: __exc_snapshot: () → ()
        functions.function(ty_void_void);
        rt_type_indices.push(ty_void_void);
        // w61a: __out_write: (i32, i32) → ()
        let ty_i32i32_void2 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32], vec![]);
        functions.function(ty_i32i32_void2);
        rt_type_indices.push(ty_i32i32_void2);
        // w61a: __out_flush: () → ()
        functions.function(ty_void_void);
        rt_type_indices.push(ty_void_void);
        // w62b: __str_rune_at: (i32, i64) → i32（str_ptr, byte_idx → Rune 码点）
        let ty_i32i64_i32_rune = types.len();
        types.ty().function(vec![ValType::I32, ValType::I64], vec![ValType::I32]);
        functions.function(ty_i32i64_i32_rune);
        rt_type_indices.push(ty_i32i64_i32_rune);
        // w62c: __parse_i64: (i32) → i64
        let ty_i32_i64p = types.len();
        types.ty().function(vec![ValType::I32], vec![ValType::I64]);
        functions.function(ty_i32_i64p);
        rt_type_indices.push(ty_i32_i64p);
        // w62c: __parse_f64: (i32) → f64
        let ty_i32_f64p = types.len();
        types.ty().function(vec![ValType::I32], vec![ValType::F64]);
        functions.function(ty_i32_f64p);
        rt_type_indices.push(ty_i32_f64p);
        // w67d: __arr_slice_guard: (i32, i64, i64, i32) → ()
        let ty_guard = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I64, ValType::I32],
            vec![],
        );
        functions.function(ty_guard);
        rt_type_indices.push(ty_guard);
        // w67d: __hashset_add_struct: (i32, i64, i64, i32, i32) → i32
        // w147b：末位追加 hash_fn，插入前按 hashCode + == 判重（cjc：hash 不同的等值键新建入口）。
        let ty_hs_add_struct = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I64, ValType::I32, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_hs_add_struct);
        rt_type_indices.push(ty_hs_add_struct);
        // w67d: __hashset_contains_struct: (i32, i64, i32) → i32
        let ty_hs_find_struct = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_hs_find_struct);
        rt_type_indices.push(ty_hs_find_struct);
        // w67d: __hashset_remove_struct: (i32, i64, i32) → i32
        functions.function(ty_hs_find_struct);
        rt_type_indices.push(ty_hs_find_struct);
        // w67c: __arr_flat: (i32, i32) → i32
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // w67c: __arr_zip: (i32, i32, i32, i32) → i32
        let ty_i32x4_i32 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_i32x4_i32);
        rt_type_indices.push(ty_i32x4_i32);
        // w69d: __str_to_rune_array: (i32) → i32
        functions.function(ty_i32_i32);
        rt_type_indices.push(ty_i32_i32);
        // w69d: __runes_to_str: (i32) → i32
        functions.function(ty_i32_i32);
        rt_type_indices.push(ty_i32_i32);
        // w79c(D7): __arr_bytes_to_str: (i32 arr, i32 stride) → i32
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // w70b（项 1）: __zip_curried: (i32, i32) → i32
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // w70b（项 3）: __hashmap_to_array: (i32, i32, i32, i32) → i32
        // w147b：末位追加 hash_fn（用户键 hashCode），内部迭代按 hash+eq 取键/值。
        let ty_hm_to_array_i32 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_hm_to_array_i32);
        rt_type_indices.push(ty_hm_to_array_i32);
        // w72a（D5）: __hashmap_put_struct: (i32, i64, i64, i64, i32, i32) → ()
        // w147b：末位追加 hash_fn，扫描先按 hashCode 预筛再 `operator ==`。
        let ty_hm_put_struct = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I64, ValType::I64, ValType::I32, ValType::I32],
            vec![],
        );
        functions.function(ty_hm_put_struct);
        rt_type_indices.push(ty_hm_put_struct);
        // w72a（D5）: __hashmap_get_struct: (i32, i64, i32) → i64
        let ty_hm_find_struct_i64 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I32],
            vec![ValType::I64],
        );
        functions.function(ty_hm_find_struct_i64);
        rt_type_indices.push(ty_hm_find_struct_i64);
        // w72a（D5）: __hashmap_contains_struct: (i32, i64, i32) → i32
        let ty_hm_find_struct_i32 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_hm_find_struct_i32);
        rt_type_indices.push(ty_hm_find_struct_i32);
        // w72a（D5）: __hashmap_remove_struct: (i32, i64, i32) → i64
        functions.function(ty_hm_find_struct_i64);
        rt_type_indices.push(ty_hm_find_struct_i64);
        // w74b（D5）: __option_hash_i64: (i32) → i64；__option_eq_i64: (i32, i32) → i32
        //（复用既有的 i32→i64 与 (i32,i32)→i32 类型索引）
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // w75b（项 3）: __option_hash_str/__option_hash_ptr: (i32) → i64；
        // __option_eq_str/__option_eq_ptr: (i32, i32) → i32（复用同一类型索引）
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // w78b（项 2）: __str_wyhash: (i32) → i64（复用 ty_i32_i64）
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        // w85b（D10）: atan2: (f64, f64) → f64
        let ty_atan2 = types.len();
        types.ty().function(vec![ValType::F64, ValType::F64], vec![ValType::F64]);
        functions.function(ty_atan2);
        rt_type_indices.push(ty_atan2);
        // w86a（项 2）: __arraylist_get_chk: (i32,i64)→i64；
        // __arraylist_set_chk: (i32,i64,i64)→()（复用既有类型索引）
        functions.function(ty_i32i64_i64);
        rt_type_indices.push(ty_i32i64_i64);
        functions.function(ty_i32i64i64_void);
        rt_type_indices.push(ty_i32i64i64_void);
        // w94a: Option<值类型载荷> 键助手（hash: i32→i64；eq: (i32,i32)→i32）
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // w94a: __hashset_iter_array: (i32, i32, i32) → i32
        let ty_i32x3_i32 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
        functions.function(ty_i32x3_i32);
        rt_type_indices.push(ty_i32x3_i32);
        // w95a: __hashset_grow_str: (i32) → ()
        functions.function(ty_i32_void);
        rt_type_indices.push(ty_i32_void);
        // w95a: __hashset_add_str: (i32, i32) → ()
        functions.function(ty_i32i32_void2);
        rt_type_indices.push(ty_i32i32_void2);
        // w95a: __hashset_contains_str: (i32, i32) → i32
        functions.function(ty_i32i32_i32);
        rt_type_indices.push(ty_i32i32_i32);
        // w95a: __hashset_remove_str: (i32, i32) → ()
        functions.function(ty_i32i32_void2);
        rt_type_indices.push(ty_i32i32_void2);
        // w104b: __f16_round: (f32) → f32
        let ty_f32_f32 = types.len();
        types.ty().function(vec![ValType::F32], vec![ValType::F32]);
        functions.function(ty_f32_f32);
        rt_type_indices.push(ty_f32_f32);
        // w124a: 饱和助手：顺序须与 emit_rt_functions 尾部一致
        //   I32_S ×3 → I64_S ×3 → I32_U ×3 → I64_U ×3
        for _ in 0..3 {
            functions.function(ty_i32i32_i32);
            rt_type_indices.push(ty_i32i32_i32);
        }
        for _ in 0..3 {
            functions.function(ty_i64i64_i64);
            rt_type_indices.push(ty_i64i64_i64);
        }
        for _ in 0..3 {
            functions.function(ty_i32i32_i32);
            rt_type_indices.push(ty_i32i32_i32);
        }
        for _ in 0..3 {
            functions.function(ty_i64i64_i64);
            rt_type_indices.push(ty_i64i64_i64);
        }
        // w127c: toString(radix:) 进制文本化 (val: i64, radix: i64) → i32（×2）
        let ty_i64i64_i32 = types.len();
        types.ty().function(vec![ValType::I64, ValType::I64], vec![ValType::I32]);
        for _ in 0..2 {
            functions.function(ty_i64i64_i32);
            rt_type_indices.push(ty_i64i64_i32);
        }
        // w128c: 修订版整数 parse (str: i32, radix: i64, flags: i32) → i64（×8）
        let ty_i32i64i32_i64 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I32],
            vec![ValType::I64],
        );
        for _ in 0..8 {
            functions.function(ty_i32i64i32_i64);
            rt_type_indices.push(ty_i32i64i32_i64);
        }
        // w135b: __range_step_check (step: i64) → ()（顺序须与 RT_NAMES 尾部一致）
        functions.function(ty_i64_void);
        rt_type_indices.push(ty_i64_void);
        // w143a: __arr_copy_to_range (i32,i32,i64,i64,i64,i32) → ()
        let ty_copy_range = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I32, ValType::I64, ValType::I64, ValType::I64, ValType::I32],
            vec![],
        );
        functions.function(ty_copy_range);
        rt_type_indices.push(ty_copy_range);
        // w143a: __arr_range_count (i32,i64,i64,i64,i64) → i64
        let ty_range_count = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I64, ValType::I64, ValType::I64],
            vec![ValType::I64],
        );
        functions.function(ty_range_count);
        rt_type_indices.push(ty_range_count);
        // w146b：__hashmap_struct_hashop / __hashset_struct_hashop
        // (i32,i64,i64,i32,i32,i32) → i64（顺序须与 RT_NAMES 尾部一致）
        let ty_struct_hashop = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I64, ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I64],
        );
        functions.function(ty_struct_hashop);
        rt_type_indices.push(ty_struct_hashop);
        functions.function(ty_struct_hashop);
        rt_type_indices.push(ty_struct_hashop);
        // w156: __iface_iter_array (obj: i32, esize: i32, eq_fn: i32) → i32
        // （顺序须与 RT_NAMES 尾部一致）
        let ty_iface_iter = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I32],
        );
        functions.function(ty_iface_iter);
        rt_type_indices.push(ty_iface_iter);
        // w158c: __iface_kind (obj: i32) → i32（复用 i32→i32 类型条目）
        functions.function(ty_i32_i32);
        rt_type_indices.push(ty_i32_i32);
        // w168a: __random_new (seed: i64) → i32（状态块指针）
        let ty_i64_i32 = types.len();
        types.ty().function(vec![ValType::I64], vec![ValType::I32]);
        functions.function(ty_i64_i32);
        rt_type_indices.push(ty_i64_i32);
        // w168a: __random_next (ptr: i32) → i64（复用 i32→i64 类型条目）
        functions.function(ty_i32_i64);
        rt_type_indices.push(ty_i32_i64);
        // w168a: __pow_i64_wrap (base: i64, exp: i64) → i64（复用 i64×i64→i64）
        functions.function(ty_i64i64_i64);
        rt_type_indices.push(ty_i64i64_i64);
        // w169a: __random_next_upper (ptr: i32, upper/mask/signbit: i64) → i64
        let ty_rnd_upper = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::I64, ValType::I64, ValType::I64],
            vec![ValType::I64],
        );
        functions.function(ty_rnd_upper);
        rt_type_indices.push(ty_rnd_upper);
        // w175a: __random_next_bits (ptr: i32, bits: i64) → i64
        // （顺序须与 RT_NAMES 尾部一致）
        let ty_i32i64_i64 = types.len();
        types.ty().function(vec![ValType::I32, ValType::I64], vec![ValType::I64]);
        functions.function(ty_i32i64_i64);
        rt_type_indices.push(ty_i32i64_i64);
        // w175a: __random_gauss (ptr: i32, mean: f64, sigma: f64) → f64
        // （顺序须与 RT_NAMES 尾部一致）
        let ty_i32f64f64_f64 = types.len();
        types.ty().function(
            vec![ValType::I32, ValType::F64, ValType::F64],
            vec![ValType::F64],
        );
        functions.function(ty_i32f64f64_f64);
        rt_type_indices.push(ty_i32f64f64_f64);
        rt_type_indices
    }

    /// 生成所有运行时助手函数的 WASM 代码
    fn emit_rt_functions(&self, _rt_type_indices: &[u32], codes: &mut CodeSection) {
        // 0: __rt_println_i64
        codes.function(&self.build_rt_print_i64(true, 1));
        // 1: __rt_print_i64
        codes.function(&self.build_rt_print_i64(false, 1));
        // 2: __rt_println_str
        codes.function(&self.build_rt_print_str(true, 1));
        // 3: __rt_print_str
        codes.function(&self.build_rt_print_str(false, 1));
        // 4: __rt_println_bool
        codes.function(&self.build_rt_print_bool(true, 1));
        // 5: __rt_print_bool
        codes.function(&self.build_rt_print_bool(false, 1));
        // 6: __rt_println_empty
        codes.function(&self.build_rt_println_empty(1));
        // 7: __alloc
        codes.function(&crate::memory::emit_alloc_func(0));
        // 8: sin (Taylor series, 12 iterations)
        codes.function(&Self::build_rt_math_sin());
        // 9: cos = sin(x + PI/2)
        let sin_idx = self.func_indices[RT_MATH_SIN];
        codes.function(&Self::build_rt_math_cos(sin_idx));
        // 10: tan = sin(x) / cos(x)
        let cos_idx = self.func_indices[RT_MATH_COS];
        codes.function(&Self::build_rt_math_tan(sin_idx, cos_idx));
        // 11: exp (Taylor series, 20 iterations)
        codes.function(&Self::build_rt_math_exp());
        // 12: log (atanh series, 40 iterations)
        codes.function(&Self::build_rt_math_log());
        // 13: pow = exp(y * log(x))
        let exp_idx = self.func_indices[RT_MATH_EXP];
        let log_idx = self.func_indices[RT_MATH_LOG];
        codes.function(&Self::build_rt_math_pow(exp_idx, log_idx));
        // 14: __i64_to_str
        let alloc_idx = self.func_indices[RT_ALLOC];
        codes.function(&Self::build_rt_i64_to_str(alloc_idx));
        // 15: __bool_to_str
        codes.function(&Self::build_rt_bool_to_str(alloc_idx));
        // 16: __str_to_i64
        codes.function(&Self::build_rt_str_to_i64());
        // 17: __str_concat
        codes.function(&Self::build_rt_str_concat(alloc_idx));
        // 18: __f64_to_str
        let f64_int_str_idx = self.func_indices[RT_F64_INT_STR];
        let str_concat_idx = self.func_indices[RT_STR_CONCAT];
        codes.function(&Self::build_rt_f64_to_str(alloc_idx, f64_int_str_idx, str_concat_idx));
        // 19: now
        codes.function(&Self::build_rt_now());
        // 20: randomInt64
        codes.function(&Self::build_rt_random_int64());
        // 21: randomFloat64
        codes.function(&Self::build_rt_random_float64());
        // 22: __str_contains
        codes.function(&Self::build_rt_str_contains());
        // 23: __str_starts_with
        codes.function(&Self::build_rt_str_starts_with());
        // 24: __str_ends_with
        codes.function(&Self::build_rt_str_ends_with());
        // 25: __str_trim
        codes.function(&self.build_rt_str_trim(alloc_idx));
        // 26: __str_to_array
        codes.function(&Self::build_rt_str_to_array(alloc_idx));
        // 27: __str_index_of
        codes.function(&Self::build_rt_str_index_of(alloc_idx));
        // 28: __str_replace
        codes.function(&Self::build_rt_str_replace(alloc_idx));
        // 29+: Collections
        codes.function(&self.emit_arraylist_new());
        codes.function(&self.emit_arraylist_append());
        codes.function(&self.emit_arraylist_get());
        codes.function(&self.emit_arraylist_set());
        codes.function(&self.emit_arraylist_remove());
        codes.function(&self.emit_arraylist_size());
        codes.function(&self.emit_hashmap_new());
        codes.function(&self.emit_hashmap_put());
        codes.function(&self.emit_hashmap_get());
        codes.function(&self.emit_hashmap_contains());
        codes.function(&self.emit_hashmap_remove());
        codes.function(&self.emit_hashmap_size());
        codes.function(&self.emit_hashset_new());
        codes.function(&self.emit_hashset_add());
        codes.function(&self.emit_hashset_contains());
        codes.function(&self.emit_hashset_size());
        // __pow_i64
        codes.function(&self.build_rt_pow_i64());
        // __pow_f64
        let exp_idx2 = self.func_indices[RT_MATH_EXP];
        let log_idx2 = self.func_indices[RT_MATH_LOG];
        codes.function(&Self::build_rt_math_pow(exp_idx2, log_idx2));
        // __str_repeat (must match RT_NAMES order)
        codes.function(&Self::build_rt_str_repeat(alloc_idx));
        // ── w31a: checked 模式助手（顺序须与 RT_NAMES 一致）──
        // 有符号：加/减/乘 i32
        codes.function(&self.build_checked_op(BinOp::Add, ValType::I32));
        codes.function(&self.build_checked_op(BinOp::Sub, ValType::I32));
        codes.function(&self.build_checked_op(BinOp::Mul, ValType::I32));
        // 有符号：加/减/乘 i64
        codes.function(&self.build_checked_op(BinOp::Add, ValType::I64));
        codes.function(&self.build_checked_op(BinOp::Sub, ValType::I64));
        codes.function(&self.build_checked_op(BinOp::Mul, ValType::I64));
        // 无符号：加/减/乘 i32
        codes.function(&self.build_checked_op_u(BinOp::Add, ValType::I32));
        codes.function(&self.build_checked_op_u(BinOp::Sub, ValType::I32));
        codes.function(&self.build_checked_op_u(BinOp::Mul, ValType::I32));
        // 无符号：加/减/乘 i64
        codes.function(&self.build_checked_op_u(BinOp::Add, ValType::I64));
        codes.function(&self.build_checked_op_u(BinOp::Sub, ValType::I64));
        codes.function(&self.build_checked_op_u(BinOp::Mul, ValType::I64));
        // 字符串相等
        codes.function(&Self::build_rt_str_eq());
        // 数组越界检查 + 读写
        codes.function(&self.build_checked_arr_get(ValType::I32));
        codes.function(&self.build_checked_arr_get(ValType::I64));
        codes.function(&self.build_checked_arr_get(ValType::F64));
        codes.function(&self.build_checked_arr_set(ValType::I32));
        codes.function(&self.build_checked_arr_set(ValType::I64));
        codes.function(&self.build_checked_arr_set(ValType::F64));
        // ── w52b: String API 余项（顺序须与 RT_NAMES 一致）──
        codes.function(&Self::build_rt_str_index_of_byte(alloc_idx));
        codes.function(&Self::build_rt_str_last_index_of(alloc_idx));
        codes.function(&Self::build_rt_str_last_index_of_byte(alloc_idx));
        // ── w54a: Array API 余项（顺序须与 RT_NAMES 一致）──
        codes.function(&self.build_rt_arr_index_of());
        codes.function(&self.build_rt_arr_index_of_f());
        codes.function(&self.build_rt_arr_slice());
        codes.function(&self.build_rt_arr_concat());
        // ── w54c: 无符号整数打印（顺序须与 RT_NAMES 一致）──
        codes.function(&Self::build_rt_u64_to_str(alloc_idx));
        // ── w54b: String API / 迭代 / 插值余项（顺序须与 RT_NAMES 一致）──
        let substring_idx = self.func_indices[RT_STR_SUBSTRING];
        codes.function(&Self::build_rt_str_split(alloc_idx, substring_idx));
        codes.function(&self.build_rt_str_substring(alloc_idx));
        codes.function(&Self::build_rt_str_pad(alloc_idx, true));
        codes.function(&Self::build_rt_str_pad(alloc_idx, false));
        codes.function(&Self::build_rt_str_ascii_case(alloc_idx, true));
        codes.function(&Self::build_rt_str_ascii_case(alloc_idx, false));
        codes.function(&Self::build_rt_str_count());
        codes.function(&Self::build_rt_str_compare());
        codes.function(&Self::build_rt_str_lines(alloc_idx, substring_idx));
        codes.function(&self.build_rt_str_byte_at());
        codes.function(&Self::build_rt_rune_to_str(alloc_idx));
        // ── w55c: HashMap<String,_> 内容哈希助手（顺序须与 RT_NAMES 一致）──
        let str_hash_idx = self.func_indices[RT_STR_HASH];
        let str_eq_idx = self.func_indices[RT_CHK_STR_EQ];
        codes.function(&Self::build_rt_str_hash());
        codes.function(&self.build_rt_hashmap_put_str(
            str_hash_idx, str_eq_idx, self.func_indices[RT_HASHMAP_GROW_STR],
        ));
        codes.function(&Self::build_rt_hashmap_get_str(str_hash_idx, str_eq_idx, false));
        codes.function(&Self::build_rt_hashmap_get_str(str_hash_idx, str_eq_idx, true));
        // ── w56d: 容器方法余项（顺序须与 RT_NAMES 一致）──
        let append_idx = self.func_indices[RT_ARRAYLIST_APPEND];
        codes.function(&self.emit_arraylist_insert(append_idx));
        codes.function(&Self::build_rt_hashmap_remove_str(str_hash_idx, str_eq_idx));
        codes.function(&self.emit_hashset_remove());
        // ── w56d: 大整数部分浮点格式化（顺序须与 RT_NAMES 一致）──
        let i64_to_str_idx2 = self.func_indices[RT_I64_TO_STR];
        codes.function(&Self::build_rt_f64_int_str(alloc_idx, i64_to_str_idx2));
        // ── w56d: HashMap keys()/values() 快照（顺序须与 RT_NAMES 一致）──
        codes.function(&self.build_rt_hashmap_keys(alloc_idx));
        // ── w59b: stderr 字符串打印（顺序须与 RT_NAMES 一致）──
        codes.function(&self.build_rt_print_str(false, 2)); // __rt_eprint_str
        codes.function(&self.build_rt_print_str(true, 2));  // __rt_eprintln_str
        // ── w59b: 哈希容器扩容（顺序须与 RT_NAMES 一致）──
        codes.function(&Self::emit_hashcol_grow(self.func_indices[RT_ALLOC], 20, true, None));  // __hashmap_grow
        codes.function(&Self::emit_hashset_grow(self.func_indices[RT_ALLOC], None)); // __hashset_grow
        codes.function(&Self::emit_hashcol_grow(
            self.func_indices[RT_ALLOC], 20, true, Some(self.func_indices[RT_STR_HASH]),
        )); // __hashmap_grow_str
        // ── w61a: 异常调用栈快照（顺序须与 RT_NAMES 一致）──
        codes.function(&self.emit_exc_snapshot());
        codes.function(&self.emit_out_write());
        codes.function(&self.emit_out_flush());
        // ── w62b: String.runes() 逐 Rune 解码（顺序须与 RT_NAMES 一致）──
        codes.function(&Self::build_rt_str_rune_at());
        // w62c: parse 助手（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_parse_i64());
        codes.function(&self.build_rt_parse_f64());
        // w67d: 切片边界守卫 / HashSet<struct> 自定义哈希（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_arr_slice_guard());
        codes.function(&self.build_rt_hashset_add_struct());
        codes.function(&self.build_rt_hashset_find_struct(false));
        codes.function(&self.build_rt_hashset_find_struct(true));
        // w67c: flatten 助手（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_arr_flat());
        // w67c: zip 助手（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_arr_zip());
        // w69d: toRuneArray 助手（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_str_to_rune_array());
        // w69d: Rune/字节数组 → String 助手（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_runes_to_str());
        codes.function(&self.build_rt_arr_bytes_to_str());
        // w70b（项 1）: zip(b) 部分应用闭包调用目标（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_zip_curried());
        // w70b（项 3）: HashMap.toArray() 插入序元组数组（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_hashmap_to_array());
        // w72a（D5）: HashMap 以 Hashable struct 为键（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_hashmap_put_struct());
        codes.function(&self.build_rt_hashmap_find_struct_i64(false));
        codes.function(&self.build_rt_hashmap_contains_struct());
        codes.function(&self.build_rt_hashmap_find_struct_i64(true));
        // w74b（D5）: Option 键哈希/相等助手（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_option_hash_i64());
        codes.function(&self.build_rt_option_eq_i64());
        // w75b（项 3）: Option<String> 内容 / Option<class> 指针键助手
        codes.function(&self.build_rt_option_hash_str(self.func_indices[RT_STR_HASH]));
        codes.function(&self.build_rt_option_eq_str(self.func_indices[RT_CHK_STR_EQ]));
        codes.function(&Self::build_rt_option_hash_ptr());
        codes.function(&Self::build_rt_option_eq_ptr());
        // w78b（项 2）：String.hashCode() 的 wyhash 内容哈希
        codes.function(&Self::build_rt_str_wyhash());
        // w85b（D10）：std.math.atan2 四象限反正切（顺序须与 RT_NAMES 一致）
        codes.function(&Self::build_rt_math_atan2());
        // w86a（项 2）：checked 模式 ArrayList 越界检查读/写（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_arraylist_get_chk());
        codes.function(&self.build_rt_arraylist_set_chk());
        // w94a：Option<值类型载荷> 键哈希/相等（顺序须与 RT_NAMES 一致）
        codes.function(&Self::build_rt_option_hash_i32());
        codes.function(&Self::build_rt_option_eq_i32());
        codes.function(&Self::build_rt_option_hash_f32());
        codes.function(&Self::build_rt_option_eq_f32());
        codes.function(&Self::build_rt_option_hash_f64());
        codes.function(&Self::build_rt_option_eq_f64());
        // w94a：HashSet 用户元素插入序快照（顺序须与 RT_NAMES 一致）
        codes.function(&self.build_rt_hashset_iter_array());
        // w95a：HashSet<String> 内容哈希辅助（顺序须与 RT_NAMES 一致）
        codes.function(&Self::emit_hashset_grow(
            self.func_indices[RT_ALLOC], Some(self.func_indices[RT_STR_HASH]),
        )); // __hashset_grow_str
        codes.function(&self.emit_hashset_add_str());
        codes.function(&self.emit_hashset_contains_str());
        codes.function(&self.emit_hashset_remove_str());
        // w104b：Float16 算术结果 half 精度舍回（顺序须与 RT_NAMES 一致）
        codes.function(&Self::build_rt_f16_round());
        // w124a：@OverflowSaturating 饱和助手（顺序须与 RT_NAMES 尾部一致）
        codes.function(&self.build_saturating_op(BinOp::Add, true, ValType::I32));
        codes.function(&self.build_saturating_op(BinOp::Sub, true, ValType::I32));
        codes.function(&self.build_saturating_op(BinOp::Mul, true, ValType::I32));
        codes.function(&self.build_saturating_op(BinOp::Add, true, ValType::I64));
        codes.function(&self.build_saturating_op(BinOp::Sub, true, ValType::I64));
        codes.function(&self.build_saturating_op(BinOp::Mul, true, ValType::I64));
        codes.function(&self.build_saturating_op(BinOp::Add, false, ValType::I32));
        codes.function(&self.build_saturating_op(BinOp::Sub, false, ValType::I32));
        codes.function(&self.build_saturating_op(BinOp::Mul, false, ValType::I32));
        codes.function(&self.build_saturating_op(BinOp::Add, false, ValType::I64));
        codes.function(&self.build_saturating_op(BinOp::Sub, false, ValType::I64));
        codes.function(&self.build_saturating_op(BinOp::Mul, false, ValType::I64));
        // w127c：toString(radix:) 整数进制文本化（顺序须与 RT_NAMES 尾部一致）
        codes.function(&self.build_rt_int_to_str_radix(self.func_indices[RT_ALLOC], false));
        codes.function(&self.build_rt_int_to_str_radix(self.func_indices[RT_ALLOC], true));
        // w128c：修订版整数 parse（顺序须与 RT_NAMES 尾部一致）
        codes.function(&self.build_rt_parse_int("Int8", true, 8));
        codes.function(&self.build_rt_parse_int("Int16", true, 16));
        codes.function(&self.build_rt_parse_int("Int32", true, 32));
        codes.function(&self.build_rt_parse_int("Int64", true, 64));
        codes.function(&self.build_rt_parse_int("UInt8", false, 8));
        codes.function(&self.build_rt_parse_int("UInt16", false, 16));
        codes.function(&self.build_rt_parse_int("UInt32", false, 32));
        codes.function(&self.build_rt_parse_int("UInt64", false, 64));
        // w135b：Range 变量切片 step 校验（顺序须与 RT_NAMES 尾部一致）
        codes.function(&self.build_rt_range_step_check());
        // w143a：Array.copyTo 4 参区间拷贝 / Array.clone(Range) 计数（顺序须与 RT_NAMES 尾部一致）
        codes.function(&self.build_rt_arr_copy_to_range());
        codes.function(&self.build_rt_arr_range_count());
        // w146b：用户键 contains/get/remove 的 hashCode 预筛桶查找（顺序须与 RT_NAMES 尾部一致）
        codes.function(&self.build_rt_hashmap_struct_hashop());
        codes.function(&self.build_rt_hashset_struct_hashop());
        // w156：Iterable/Collection 接口 for-in 的 RT 容器快照（顺序须与 RT_NAMES 尾部一致）
        codes.function(&self.build_rt_iface_iter_array());
        // w158c：std 容器接口运行期判型（顺序须与 RT_NAMES 尾部一致）
        codes.function(&self.build_rt_iface_kind());
        // w168a：std.random.Random(seed) MT19937-64 构造/抽取（顺序须与 RT_NAMES 尾部一致）
        codes.function(&Self::build_rt_random_new(alloc_idx));
        codes.function(&Self::build_rt_random_next());
        // w168a：@OverflowWrapping 整数幂（顺序须与 RT_NAMES 尾部一致）
        codes.function(&Self::build_rt_pow_i64_wrap());
        // w169a：Random 带 upper 实参抽取（顺序须与 RT_NAMES 尾部一致）
        codes.function(&self.build_rt_random_next_upper(
            self.func_indices[RT_RANDOM_NEXT],
        ));
        // w175a：Random.nextBits / nextGaussian*（顺序须与 RT_NAMES 尾部一致）
        codes.function(&self.build_rt_random_next_bits(
            self.func_indices[RT_RANDOM_NEXT],
        ));
        codes.function(&self.build_rt_random_gauss(
            self.func_indices[RT_RANDOM_NEXT],
            self.func_indices[RT_MATH_SIN],
            self.func_indices[RT_MATH_COS],
            self.func_indices[RT_MATH_LOG],
        ));
    }

    // ── w31a: checked 模式运行时助手 ─────────────────────────────────────

    /// w59a/w60a：在某处「已判定出错」的位置发射异常处理序列——
    /// 构造异常对象（RTTI 类型 id @0、message 指针 @4），并写模块级
    /// `__exc_val`/`__exc_name`/`__exc_msg`/`__exc_flag`，最后返回默认值。
    /// w60a 起不再因 `__in_try == 0` 而 trap：未捕获异常统一由 main 收尾守卫
    /// 打印 cjc 风格栈并以退出码 1 终止。
    /// `type_name` 为异常类型名（如 OverflowException）；`oob` 为 true 时按数组
    /// 越界动态拼接 cjc 同款消息「The length of the array is L, but the index is I.」
    ///（msg 参数被忽略）。`exc_local` 为调用方预留的 i32 临时局部。
    /// w61a：`__exc_snapshot()` —— 把活动帧缓冲 [0..__frame_depth) 复制到快照
    /// 缓冲，并写 `__exc_depth`。每帧 8 字节：[name_ptr:i32][line:i32]。
    fn emit_exc_snapshot(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let g = |n: &str| self.static_global_indices.get(n).map(|&(i, _)| i).unwrap_or(0);
        let fd = g("__frame_depth");
        let ed = g("__exc_depth");
        let fb = g("__frame_buf");
        let eb = g("__exc_frames");
        // locals: 0 = i, 1 = d
        let mut f = wasm_encoder::Function::new(vec![(2, ValType::I32)]);
        // d = __frame_depth; __exc_depth = d
        f.instruction(&GlobalGet(fd));
        f.instruction(&LocalSet(1));
        f.instruction(&LocalGet(1));
        f.instruction(&GlobalSet(ed));
        // i = 0
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(0));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            // if i >= d → break
            f.instruction(&LocalGet(0));
            f.instruction(&LocalGet(1));
            f.instruction(&I32GeU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&Br(2));
            f.instruction(&End);
            // __exc_frames[i*8+0] = __frame_buf[i*8+0]  (name_ptr)
            // addr = __exc_frames + i*8
            f.instruction(&GlobalGet(eb));
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(8));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            // value = load(__frame_buf + i*8 + 0)
            f.instruction(&GlobalGet(fb));
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(8));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&I32Store(mem(0, 2)));
            // addr = __exc_frames + i*8 (line 字段)
            f.instruction(&GlobalGet(eb));
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(8));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            // value = load(__frame_buf + i*8 + 4)
            f.instruction(&GlobalGet(fb));
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(8));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&I32Load(mem(4, 2)));
            f.instruction(&I32Store(mem(4, 2)));
            // i++
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(0));
            f.instruction(&Br(0));
        }
        f.instruction(&End); // loop
        f.instruction(&End); // block
        f.instruction(&End); // function
        f
    }

    /// w61a：`__out_flush()` —— 把 stdout 缓冲写出到 fd 1 并清空长度。
    fn emit_out_flush(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let olen = self.static_global_indices.get("__out_len").map(|&(i, _)| i).unwrap_or(0);
        let base = self.out_buf_addr as i32;
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&GlobalGet(olen));
        f.instruction(&I32Const(0));
        f.instruction(&I32GtU);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&I32Const(IOVEC_OFFSET));
        f.instruction(&I32Const(base));
        f.instruction(&I32Store(mem(0, 2)));
        f.instruction(&I32Const(IOVEC_OFFSET));
        f.instruction(&GlobalGet(olen));
        f.instruction(&I32Store(mem(4, 2)));
        f.instruction(&I32Const(1));
        f.instruction(&I32Const(IOVEC_OFFSET));
        f.instruction(&I32Const(1));
        f.instruction(&I32Const(NWRITTEN_OFFSET));
        f.instruction(&Call(IDX_FD_WRITE));
        f.instruction(&Drop);
        f.instruction(&I32Const(0));
        f.instruction(&GlobalSet(olen));
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w61a：`__out_write(pptr, plen)` —— pptr/plen 指向 IOVEC [buf,len]。
    /// 直出模式（__out_direct!=0，用于未捕获异常文本）立即写 fd 1；否则追加到
    /// stdout 缓冲，满则先 flush。
    fn emit_out_write(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let g = |n: &str| self.static_global_indices.get(n).map(|&(i, _)| i).unwrap_or(0);
        let direct = g("__out_direct");
        let olen = g("__out_len");
        let flush_idx = self.func_indices.get(RT_OUT_FLUSH).copied().unwrap_or(0);
        let base = self.out_buf_addr as i32;
        // params 0=pptr,1=plen; locals 2=src,3=len,4=cur
        let mut f = wasm_encoder::Function::new(vec![(3, ValType::I32)]);
        // src/len
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(2));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(3));
        // if __out_direct != 0 → 直写并返回
        f.instruction(&GlobalGet(direct));
        f.instruction(&If(BlockType::Empty));
        {
            f.instruction(&I32Const(IOVEC_OFFSET));
            f.instruction(&LocalGet(2));
            f.instruction(&I32Store(mem(0, 2)));
            f.instruction(&I32Const(IOVEC_OFFSET));
            f.instruction(&LocalGet(3));
            f.instruction(&I32Store(mem(4, 2)));
            f.instruction(&I32Const(1));
            f.instruction(&I32Const(IOVEC_OFFSET));
            f.instruction(&I32Const(1));
            f.instruction(&I32Const(NWRITTEN_OFFSET));
            f.instruction(&Call(IDX_FD_WRITE));
            f.instruction(&Drop);
            f.instruction(&Return);
        }
        f.instruction(&End);
        // len == 0 → 返回
        f.instruction(&LocalGet(3));
        f.instruction(&I32Eqz);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&Return);
        f.instruction(&End);
        // cur = __out_len
        f.instruction(&GlobalGet(olen));
        f.instruction(&LocalSet(4));
        // 若 cur + len > CAP → flush, cur = 0
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Add);
        f.instruction(&I32Const(OUT_BUF_CAP as i32));
        f.instruction(&I32GtU);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&Call(flush_idx));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(4));
        f.instruction(&End);
        // 若 len > CAP（flush 后仍装不下）→ 直写
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(OUT_BUF_CAP as i32));
        f.instruction(&I32GtU);
        f.instruction(&If(BlockType::Empty));
        {
            f.instruction(&I32Const(IOVEC_OFFSET));
            f.instruction(&LocalGet(2));
            f.instruction(&I32Store(mem(0, 2)));
            f.instruction(&I32Const(IOVEC_OFFSET));
            f.instruction(&LocalGet(3));
            f.instruction(&I32Store(mem(4, 2)));
            f.instruction(&I32Const(1));
            f.instruction(&I32Const(IOVEC_OFFSET));
            f.instruction(&I32Const(1));
            f.instruction(&I32Const(NWRITTEN_OFFSET));
            f.instruction(&Call(IDX_FD_WRITE));
            f.instruction(&Drop);
            f.instruction(&Return);
        }
        f.instruction(&End);
        // memory.copy(dst = base + cur, src, len)
        f.instruction(&I32Const(base));
        f.instruction(&LocalGet(4));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(2));
        f.instruction(&LocalGet(3));
        f.instruction(&MemoryCopy { src_mem: 0, dst_mem: 0 });
        // __out_len = cur + len
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Add);
        f.instruction(&GlobalSet(olen));
        f.instruction(&End);
        f
    }

    fn emit_raise_exc(
        &self,
        f: &mut wasm_encoder::Function,
        exc_local: u32,
        msg: &str,
        type_name: &str,
        ret: Option<ValType>,
        oob: bool,
    ) {
        self.emit_raise_exc_full(f, exc_local, msg, type_name, ret, oob, 0);
    }

    /// w62c：`emit_raise_exc` 的扩展版，额外指定 `__exc_std_frames` 值
    /// （未捕获打印时用于选择要补的 cjc std 内部固定帧组；0=不补）。
    fn emit_raise_exc_full(
        &self,
        f: &mut wasm_encoder::Function,
        exc_local: u32,
        msg: &str,
        type_name: &str,
        ret: Option<ValType>,
        oob: bool,
        std_frames: i32,
    ) {
        use wasm_encoder::Instruction::*;
        let exc_flag = self.static_global_indices.get("__exc_flag").map(|&(i, _)| i).unwrap_or(2);
        let exc_val = self.static_global_indices.get("__exc_val").map(|&(i, _)| i).unwrap_or(3);
        let exc_name = self.static_global_indices.get("__exc_name").map(|&(i, _)| i).unwrap_or(5);
        let exc_msg = self.static_global_indices.get("__exc_msg").map(|&(i, _)| i).unwrap_or(7);
        let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
        // w61a：按异常种类取合成子类的独立 type-id（catch 类型匹配依赖它）；
        // 未注册时退回基类 Exception。
        let tid = self
            .class_type_ids
            .get(type_name)
            .or_else(|| self.class_type_ids.get("Exception"))
            .copied()
            .unwrap_or(0) as i32;
        let msg_addr = self.string_addresses.get(msg).copied().unwrap_or(0) as i32;
        let name_addr = self.string_addresses.get(type_name).copied().unwrap_or(0) as i32;
        // p = __alloc(8)
        // w61a：若已有待处理异常（首个异常尚未被捕获/处理），不再覆盖其状态——
        // cjc 在首个异常处立即展开调用栈，后续语句不会执行；此处以「保持首个
        // 异常」模拟该语义（避免后续 raise 覆盖栈行号/名称/消息）。
        f.instruction(&GlobalGet(exc_flag));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(8));
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(exc_local));
        // mem[p+0] = type_id（RTTI 头，供 catch 类型匹配读取）
        f.instruction(&LocalGet(exc_local));
        f.instruction(&I32Const(tid));
        f.instruction(&I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
        // mem[p+4] = message 指针
        f.instruction(&LocalGet(exc_local));
        if oob {
            // 动态拼接：concat(concat(concat(prefix, str(len)), mid), str(index)) + "."
            // 助手局部约定：local0 = 数组指针，local1 = 下标。
            let i64s = self.func_indices.get(RT_I64_TO_STR).copied().unwrap_or(0);
            let concat = self.func_indices.get(RT_STR_CONCAT).copied().unwrap_or(0);
            let prefix = self.string_addresses.get("The length of the array is ").copied().unwrap_or(0) as i32;
            let mid = self.string_addresses.get(", but the index is ").copied().unwrap_or(0) as i32;
            let dot = self.string_addresses.get(".").copied().unwrap_or(0) as i32;
            // prefix
            f.instruction(&I32Const(prefix));
            // str(len)
            f.instruction(&LocalGet(0));
            f.instruction(&I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
            // w67d：视图头最高位是视图标记，消息中的长度须屏蔽（普通数组不变）。
            f.instruction(&I32Const(i32::MAX));
            f.instruction(&I32And);
            f.instruction(&I64ExtendI32U);
            f.instruction(&Call(i64s));
            f.instruction(&Call(concat));
            // mid
            f.instruction(&I32Const(mid));
            f.instruction(&Call(concat));
            // str(index)
            f.instruction(&LocalGet(1));
            f.instruction(&I64ExtendI32U);
            f.instruction(&Call(i64s));
            f.instruction(&Call(concat));
            // "."
            f.instruction(&I32Const(dot));
            f.instruction(&Call(concat));
        } else {
            f.instruction(&I32Const(msg_addr));
        }
        f.instruction(&I32Store(MemArg { offset: 4, align: 2, memory_index: 0 }));
        // __exc_val = p
        f.instruction(&LocalGet(exc_local));
        f.instruction(&GlobalSet(exc_val));
        // __exc_name = 类型名字面量地址
        f.instruction(&I32Const(name_addr));
        f.instruction(&GlobalSet(exc_name));
        // __exc_msg = mem[p+4]（静态或动态消息指针）
        f.instruction(&LocalGet(exc_local));
        f.instruction(&I32Load(MemArg { offset: 4, align: 2, memory_index: 0 }));
        f.instruction(&GlobalSet(exc_msg));
        // __exc_flag = 1
        f.instruction(&I32Const(1));
        f.instruction(&GlobalSet(exc_flag));
        // w60a：快照抛出时刻的源码行（__exc_line 当前值 → __exc_frame_line）。
        let exc_line = self.static_global_indices.get("__exc_line").map(|&(i, _)| i).unwrap_or(5);
        let frame_line = self.static_global_indices.get("__exc_frame_line").map(|&(i, _)| i).unwrap_or(8);
        f.instruction(&GlobalGet(exc_line));
        f.instruction(&GlobalSet(frame_line));
        // w61a：快照活动调用栈（含当前辅助函数所属的用户帧）。
        let snap_idx = self.func_indices.get(RT_EXC_SNAPSHOT).copied().unwrap_or(0);
        f.instruction(&Call(snap_idx));
        // 非 ConcurrentModification 异常：写 std 帧标志（0=不补，w62c：
        // 2/3 分别补 Int64/Float64.parse 的 cjc std 内部固定帧）。
        let stdg = self.static_global_indices.get("__exc_std_frames").map(|&(i, _)| i).unwrap_or(0);
        f.instruction(&I32Const(std_frames));
        f.instruction(&GlobalSet(stdg));
        f.instruction(&End); // w61a: __exc_flag==0 守卫结束
        // 返回默认值（零值 / 无返回值）
        match ret {
            Some(ValType::I64) => { f.instruction(&I64Const(0)); f.instruction(&Return); }
            Some(ValType::F64) => { f.instruction(&F64Const(0.0)); f.instruction(&Return); }
            Some(_) => { f.instruction(&I32Const(0)); f.instruction(&Return); }
            None => { f.instruction(&Return); }
        }
    }

    /// w62c：`__parse_i64(str_ptr: i32) -> i64` —— std.convert.Int64.parse 的
    /// 严格解析。支持可选 `-`、`0x/0o/0b` 进制前缀与数字间 `_`；非法字符、
    /// 空串、仅符号、溢出均抛 IllegalArgumentException（名/消息对齐 cjc 1.0.5），
    /// 未捕获时打印 std 内部固定帧（__exc_std_frames=2）。
    fn build_rt_parse_i64(&self) -> wasm_encoder::Function {
        use wasm_encoder::{BlockType, Instruction::*};
        // param 0 = str_ptr；locals 1=len 2=i 3=byte 4=negative 5=acc 6=radix
        // 7=digit 8=limit 9=seen 10=exc
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I64), (1, ValType::I64), (1, ValType::I64), (1, ValType::I64),
            (1, ValType::I32), (1, ValType::I32),
        ]);
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let msg_bad = "The part of value convert failed.";
        let msg_empty = "The string is empty.";
        let msg_val_empty = "The value part is empty.";
        // len = mem[str_ptr]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(1));
        // if len == 0 → 空串
        f.instruction(&LocalGet(1));
        f.instruction(&I32Eqz);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 10, msg_empty, "IllegalArgumentException", Some(ValType::I64), false, 2);
        f.instruction(&End);
        // i=0; negative=0; seen=0; radix=10; acc=0
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(2));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(9));
        f.instruction(&I64Const(10)); f.instruction(&LocalSet(6));
        f.instruction(&I64Const(0)); f.instruction(&LocalSet(5));
        // byte0 = mem[str_ptr+4]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load8U(mem(4, 0)));
        f.instruction(&LocalSet(3));
        // 符号：'-' → negative=1,i=1；'+' → 抛 "Starting with ..."
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(45));
        f.instruction(&I32Eq);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&I32Const(1)); f.instruction(&LocalSet(4));
        f.instruction(&I32Const(1)); f.instruction(&LocalSet(2));
        f.instruction(&Else);
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(43));
        f.instruction(&I32Eq);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 10, "Starting with \"+\" is illegal in Int64.", "IllegalArgumentException", Some(ValType::I64), false, 2);
        f.instruction(&End);
        f.instruction(&End);
        // 仅符号（i >= len）→ "The value part is empty."
        f.instruction(&LocalGet(2));
        f.instruction(&LocalGet(1));
        f.instruction(&I32GeS);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 10, msg_val_empty, "IllegalArgumentException", Some(ValType::I64), false, 2);
        f.instruction(&End);
        // 进制前缀：byte@i=='0' 且 i+1<len
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(2));
        f.instruction(&I32Add);
        f.instruction(&I32Load8U(mem(0, 0)));
        f.instruction(&I32Const(48));
        f.instruction(&I32Eq);
        f.instruction(&LocalGet(2));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(1));
        f.instruction(&I32LtS);
        f.instruction(&I32And);
        f.instruction(&If(BlockType::Empty));
        {
            // nb = mem[str_ptr + 4 + i + 1] → local3
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(5));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32Add);
            f.instruction(&I32Load8U(mem(0, 0)));
            f.instruction(&LocalSet(3));
            // x/X → radix 16, i+=2
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(120)); f.instruction(&I32Eq);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(88)); f.instruction(&I32Eq);
            f.instruction(&I32Or);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&I64Const(16)); f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(2)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
            f.instruction(&End);
            // o/O → radix 8, i+=2
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(111)); f.instruction(&I32Eq);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(79)); f.instruction(&I32Eq);
            f.instruction(&I32Or);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&I64Const(8)); f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(2)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
            f.instruction(&End);
            // b/B → radix 2, i+=2
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(98)); f.instruction(&I32Eq);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(66)); f.instruction(&I32Eq);
            f.instruction(&I32Or);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&I64Const(2)); f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(2)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
            f.instruction(&End);
        }
        f.instruction(&End);
        // limit = negative ? i64::MIN(2^63) : i64::MAX(2^63-1)
        f.instruction(&LocalGet(4));
        f.instruction(&If(BlockType::Empty));
        f.instruction(&I64Const(i64::MIN)); f.instruction(&LocalSet(8));
        f.instruction(&Else);
        f.instruction(&I64Const(i64::MAX)); f.instruction(&LocalSet(8));
        f.instruction(&End);
        // ── 数字循环 ──
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            // if i >= len → break
            f.instruction(&LocalGet(2));
            f.instruction(&LocalGet(1));
            f.instruction(&I32GeS);
            f.instruction(&BrIf(1));
            // byte = mem[str_ptr + 4 + i]
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(4));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32Add);
            f.instruction(&I32Load8U(mem(0, 0)));
            f.instruction(&LocalSet(3));
            // '_' → 跳过（i++，continue）
            f.instruction(&LocalGet(3));
            f.instruction(&I32Const(95));
            f.instruction(&I32Eq);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
            f.instruction(&Br(1));
            f.instruction(&End);
            // digit = -1；十进制/十六进制字母解码
            f.instruction(&I64Const(-1));
            f.instruction(&LocalSet(7));
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32GeU);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(57)); f.instruction(&I32LeU);
            f.instruction(&I32And);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32Sub);
            f.instruction(&I64ExtendI32U); f.instruction(&LocalSet(7));
            f.instruction(&Else);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(97)); f.instruction(&I32GeU);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(102)); f.instruction(&I32LeU);
            f.instruction(&I32And);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(87)); f.instruction(&I32Sub);
            f.instruction(&I64ExtendI32U); f.instruction(&LocalSet(7));
            f.instruction(&Else);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(65)); f.instruction(&I32GeU);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(70)); f.instruction(&I32LeU);
            f.instruction(&I32And);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(55)); f.instruction(&I32Sub);
            f.instruction(&I64ExtendI32U); f.instruction(&LocalSet(7));
            f.instruction(&End);
            f.instruction(&End);
            f.instruction(&End);
            // digit < 0 → 非法字符
            f.instruction(&LocalGet(7));
            f.instruction(&I64Const(0));
            f.instruction(&I64LtS);
            f.instruction(&If(BlockType::Empty));
            self.emit_raise_exc_full(&mut f, 10, msg_bad, "IllegalArgumentException", Some(ValType::I64), false, 2);
            f.instruction(&End);
            // digit >= radix → 非法
            f.instruction(&LocalGet(7));
            f.instruction(&LocalGet(6));
            f.instruction(&I64GeU);
            f.instruction(&If(BlockType::Empty));
            self.emit_raise_exc_full(&mut f, 10, msg_bad, "IllegalArgumentException", Some(ValType::I64), false, 2);
            f.instruction(&End);
            // seen = 1
            f.instruction(&I32Const(1)); f.instruction(&LocalSet(9));
            // 溢出检查：acc > (limit - digit) / radix → 非法
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(8));
            f.instruction(&LocalGet(7));
            f.instruction(&I64Sub);
            f.instruction(&LocalGet(6));
            f.instruction(&I64DivU);
            f.instruction(&I64GtU);
            f.instruction(&If(BlockType::Empty));
            self.emit_raise_exc_full(&mut f, 10, msg_bad, "IllegalArgumentException", Some(ValType::I64), false, 2);
            f.instruction(&End);
            // acc = acc*radix + digit
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(6));
            f.instruction(&I64Mul);
            f.instruction(&LocalGet(7));
            f.instruction(&I64Add);
            f.instruction(&LocalSet(5));
            // i++
            f.instruction(&LocalGet(2));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(2));
            f.instruction(&Br(0));
        }
        f.instruction(&End); // loop
        f.instruction(&End); // block
        // seen == 0 → 无数字（如 "0x"）→ value part empty
        f.instruction(&LocalGet(9));
        f.instruction(&I32Eqz);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 10, msg_val_empty, "IllegalArgumentException", Some(ValType::I64), false, 2);
        f.instruction(&End);
        // 结果：negative ? 0 - acc : acc
        f.instruction(&LocalGet(4));
        f.instruction(&If(BlockType::Result(ValType::I64)));
        f.instruction(&I64Const(0));
        f.instruction(&LocalGet(5));
        f.instruction(&I64Sub);
        f.instruction(&Else);
        f.instruction(&LocalGet(5));
        f.instruction(&End);
        f.instruction(&End); // function
        f
    }

    /// w128c：修订版整数 `parse`/`tryParse` 运行时（std.convert，支持显式 radix）。
    ///
    /// 签名 `(str_ptr: i32, radix: i64, flags: i32) -> i64`：
    /// - `flags` bit0 = 允许 `+` 符号（显式 radix 路径）；bit1 = 识别 0x/0o/0b
    ///   前缀（缺省 radix 路径）。cjc 1.0.5 实测：显式 radix 时不识别前缀且允许
    ///   `+`；缺省路径反之；`-` 对无符号类型一律非法。
    /// - 目标类型（名称/符号性/位宽）在发射期固化，每种类型一个助手，使范围校验
    ///   与符号错误消息（含类型名）静态可定。
    /// - 无有效数字（仅下划线、或 `0x` 等空前缀）返回 0（cjc 实测）；
    ///   radix==0 抛 ArithmeticException（cjc 除零）；radix 为 1 或 >36 返回 0
    ///   （cjc 实测非报错）；负 radix 亦按越界返回 0（已知偏差，见 batch-128）。
    fn build_rt_parse_int(&self, ty_name: &str, signed: bool, bits: u32) -> wasm_encoder::Function {
        use wasm_encoder::{BlockType, Instruction::*};
        // params: 0=str i32, 1=radix i64, 2=flags i32
        // locals: 3=len 4=i 5=byte 6=neg 7=acc 8=digit 9=limit 10=seen 11=exc
        let mut f = wasm_encoder::Function::new(vec![
            (4, ValType::I32), (3, ValType::I64), (2, ValType::I32),
        ]);
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let msg_bad = "The part of value convert failed.";
        let msg_empty = "The string is empty.";
        let msg_val_empty = "The value part is empty.";
        let msg_plus = format!("Starting with \"+\" is illegal in {}.", ty_name);
        let msg_minus = format!("Starting with \"-\" is illegal in {}.", ty_name);
        // len = mem[str_ptr]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(3));
        // len == 0 → "The string is empty."
        f.instruction(&LocalGet(3));
        f.instruction(&I32Eqz);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 11, msg_empty, "IllegalArgumentException", Some(ValType::I64), false, 2);
        f.instruction(&End);
        // i=0; neg=0; seen=0; acc=0
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(6));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(10));
        f.instruction(&I64Const(0)); f.instruction(&LocalSet(7));
        // byte0 = mem[str_ptr+4]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load8U(mem(4, 0)));
        f.instruction(&LocalSet(5));
        // 符号：'-' / '+'
        f.instruction(&LocalGet(5));
        f.instruction(&I32Const(45));
        f.instruction(&I32Eq);
        f.instruction(&If(BlockType::Empty));
        if signed {
            f.instruction(&I32Const(1)); f.instruction(&LocalSet(6));
            f.instruction(&I32Const(1)); f.instruction(&LocalSet(4));
        } else {
            self.emit_raise_exc_full(&mut f, 11, &msg_minus, "IllegalArgumentException", Some(ValType::I64), false, 2);
        }
        f.instruction(&Else);
        f.instruction(&LocalGet(5));
        f.instruction(&I32Const(43));
        f.instruction(&I32Eq);
        f.instruction(&If(BlockType::Empty));
        // flags bit0：显式 radix 路径允许 '+'
        f.instruction(&LocalGet(2));
        f.instruction(&I32Const(1));
        f.instruction(&I32And);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&I32Const(1)); f.instruction(&LocalSet(4));
        f.instruction(&Else);
        self.emit_raise_exc_full(&mut f, 11, &msg_plus, "IllegalArgumentException", Some(ValType::I64), false, 2);
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        // 符号后无内容（"-" / "+"）→ "The value part is empty."
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(3));
        f.instruction(&I32GeS);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 11, msg_val_empty, "IllegalArgumentException", Some(ValType::I64), false, 2);
        f.instruction(&End);
        // 前缀：flags bit1 && byte@i=='0' && i+1<len → 0x/0o/0b（i+=2, radix）
        f.instruction(&LocalGet(2));
        f.instruction(&I32Const(2));
        f.instruction(&I32And);
        // 掩码结果归一为布尔（& 2 的数值 2 不能直接与 0/1 布尔再与）
        f.instruction(&I32Eqz);
        f.instruction(&I32Eqz);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(4));
        f.instruction(&I32Add);
        f.instruction(&I32Load8U(mem(0, 0)));
        f.instruction(&I32Const(48));
        f.instruction(&I32Eq);
        f.instruction(&I32And);
        f.instruction(&LocalGet(4));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(3));
        f.instruction(&I32LtS);
        f.instruction(&I32And);
        f.instruction(&If(BlockType::Empty));
        {
            // nb = mem[str_ptr+4+i+1]
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(5));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(4));
            f.instruction(&I32Add);
            f.instruction(&I32Load8U(mem(0, 0)));
            f.instruction(&LocalSet(5));
            // x/X → 16
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(120)); f.instruction(&I32Eq);
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(88)); f.instruction(&I32Eq);
            f.instruction(&I32Or);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&I64Const(16)); f.instruction(&LocalSet(1));
            f.instruction(&LocalGet(4)); f.instruction(&I32Const(2)); f.instruction(&I32Add); f.instruction(&LocalSet(4));
            f.instruction(&End);
            // o/O → 8
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(111)); f.instruction(&I32Eq);
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(79)); f.instruction(&I32Eq);
            f.instruction(&I32Or);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&I64Const(8)); f.instruction(&LocalSet(1));
            f.instruction(&LocalGet(4)); f.instruction(&I32Const(2)); f.instruction(&I32Add); f.instruction(&LocalSet(4));
            f.instruction(&End);
            // b/B → 2
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(98)); f.instruction(&I32Eq);
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(66)); f.instruction(&I32Eq);
            f.instruction(&I32Or);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&I64Const(2)); f.instruction(&LocalSet(1));
            f.instruction(&LocalGet(4)); f.instruction(&I32Const(2)); f.instruction(&I32Add); f.instruction(&LocalSet(4));
            f.instruction(&End);
        }
        f.instruction(&End);
        // radix 合法性：0 → 除零异常；1 或 >36 → 0（与 cjc 实测一致）
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(0));
        f.instruction(&I64Eq);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 11, "Divided by zero!", "ArithmeticException", Some(ValType::I64), false, 2);
        f.instruction(&End);
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(2));
        f.instruction(&I64LtS);
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(36));
        f.instruction(&I64GtS);
        f.instruction(&I32Or);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&I64Const(0));
        f.instruction(&Return);
        f.instruction(&End);
        // ── 数字循环 ──
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            f.instruction(&LocalGet(4)); f.instruction(&LocalGet(3)); f.instruction(&I32GeS); f.instruction(&BrIf(1));
            // byte = mem[str_ptr+4+i]
            f.instruction(&LocalGet(0)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
            f.instruction(&LocalGet(4)); f.instruction(&I32Add);
            f.instruction(&I32Load8U(mem(0, 0))); f.instruction(&LocalSet(5));
            // '_' → 跳过
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(95)); f.instruction(&I32Eq);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&LocalGet(4)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(4));
            f.instruction(&Br(1));
            f.instruction(&End);
            // digit = -1
            f.instruction(&I64Const(-1)); f.instruction(&LocalSet(8));
            // '0'..='9'
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(48)); f.instruction(&I32GeU);
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(57)); f.instruction(&I32LeU);
            f.instruction(&I32And);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(48)); f.instruction(&I32Sub);
            f.instruction(&I64ExtendI32U); f.instruction(&LocalSet(8));
            f.instruction(&Else);
            // 'a'..='z' → 10..35
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(97)); f.instruction(&I32GeU);
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(122)); f.instruction(&I32LeU);
            f.instruction(&I32And);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(87)); f.instruction(&I32Sub);
            f.instruction(&I64ExtendI32U); f.instruction(&LocalSet(8));
            f.instruction(&Else);
            // 'A'..='Z' → 10..35
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(65)); f.instruction(&I32GeU);
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(90)); f.instruction(&I32LeU);
            f.instruction(&I32And);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(55)); f.instruction(&I32Sub);
            f.instruction(&I64ExtendI32U); f.instruction(&LocalSet(8));
            f.instruction(&End);
            f.instruction(&End);
            f.instruction(&End);
            // digit < 0 → 非法字符
            f.instruction(&LocalGet(8)); f.instruction(&I64Const(0)); f.instruction(&I64LtS);
            f.instruction(&If(BlockType::Empty));
            self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::I64), false, 2);
            f.instruction(&End);
            // digit >= radix → 非法
            f.instruction(&LocalGet(8)); f.instruction(&LocalGet(1)); f.instruction(&I64GeU);
            f.instruction(&If(BlockType::Empty));
            self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::I64), false, 2);
            f.instruction(&End);
            // seen = 1
            f.instruction(&I32Const(1)); f.instruction(&LocalSet(10));
            // limit = (无符号: u64::MAX - digit) / radix
            //       / (有符号负: 2^63 - digit) / radix
            //       / (有符号正: i64::MAX - digit) / radix
            if signed {
                f.instruction(&LocalGet(6));
                f.instruction(&If(BlockType::Empty));
                f.instruction(&I64Const(i64::MIN)); f.instruction(&LocalGet(8)); f.instruction(&I64Sub);
                f.instruction(&LocalGet(1)); f.instruction(&I64DivU);
                f.instruction(&LocalSet(9));
                f.instruction(&Else);
                f.instruction(&I64Const(i64::MAX)); f.instruction(&LocalGet(8)); f.instruction(&I64Sub);
                f.instruction(&LocalGet(1)); f.instruction(&I64DivU);
                f.instruction(&LocalSet(9));
                f.instruction(&End);
            } else {
                f.instruction(&I64Const(-1)); f.instruction(&LocalGet(8)); f.instruction(&I64Sub);
                f.instruction(&LocalGet(1)); f.instruction(&I64DivU);
                f.instruction(&LocalSet(9));
            }
            // acc >u limit → 溢出
            f.instruction(&LocalGet(7)); f.instruction(&LocalGet(9)); f.instruction(&I64GtU);
            f.instruction(&If(BlockType::Empty));
            self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::I64), false, 2);
            f.instruction(&End);
            // acc = acc*radix + digit
            f.instruction(&LocalGet(7)); f.instruction(&LocalGet(1)); f.instruction(&I64Mul);
            f.instruction(&LocalGet(8)); f.instruction(&I64Add); f.instruction(&LocalSet(7));
            // i++
            f.instruction(&LocalGet(4)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(4));
            f.instruction(&Br(0));
        }
        f.instruction(&End); // loop
        f.instruction(&End); // block
        // 无有效数字 → 0（cjc：纯下划线 / 空前缀均得 0）
        f.instruction(&LocalGet(10));
        f.instruction(&I32Eqz);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&I64Const(0));
        f.instruction(&Return);
        f.instruction(&End);
        // ── 结果与范围校验 ──
        if signed {
            if bits < 64 {
                // val = neg ? -acc : acc
                f.instruction(&LocalGet(6));
                f.instruction(&If(BlockType::Empty));
                f.instruction(&I64Const(0)); f.instruction(&LocalGet(7)); f.instruction(&I64Sub);
                f.instruction(&LocalSet(7));
                f.instruction(&End);
                let (min, max) = match bits {
                    8 => (-128i64, 127i64),
                    16 => (-32768, 32767),
                    _ => (i32::MIN as i64, i32::MAX as i64),
                };
                f.instruction(&LocalGet(7)); f.instruction(&I64Const(min)); f.instruction(&I64LtS);
                f.instruction(&LocalGet(7)); f.instruction(&I64Const(max)); f.instruction(&I64GtS);
                f.instruction(&I32Or);
                f.instruction(&If(BlockType::Empty));
                self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::I64), false, 2);
                f.instruction(&End);
                f.instruction(&LocalGet(7));
                f.instruction(&Return);
            } else {
                f.instruction(&LocalGet(6));
                f.instruction(&If(BlockType::Empty));
                f.instruction(&I64Const(0)); f.instruction(&LocalGet(7)); f.instruction(&I64Sub);
                f.instruction(&Return);
                f.instruction(&End);
                f.instruction(&LocalGet(7));
                f.instruction(&Return);
            }
        } else {
            if bits < 64 {
                let max = match bits {
                    8 => 255i64,
                    16 => 65535,
                    _ => u32::MAX as i64,
                };
                f.instruction(&LocalGet(7)); f.instruction(&I64Const(max)); f.instruction(&I64GtU);
                f.instruction(&If(BlockType::Empty));
                self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::I64), false, 2);
                f.instruction(&End);
            }
            f.instruction(&LocalGet(7));
            f.instruction(&Return);
        }
        f.instruction(&End); // function
        f
    }

    /// w62c：`__parse_f64(str_ptr: i32) -> f64` —— std.convert.Float64.parse 的
    /// 宽松十进制解析（整数/小数/可选指数）。非法串抛 IllegalArgumentException
    /// （消息对齐 cjc：The string does not comply with...），未捕获打印 std 固定帧
    /// （__exc_std_frames=3）。
    fn build_rt_parse_f64(&self) -> wasm_encoder::Function {
        use wasm_encoder::{BlockType, Instruction::*};
        // param 0 = str_ptr；locals 1=len 2=i 3=byte 4=negative 5=mantissa(f64)
        // 6=frac_scale(f64) 7=exp(i32) 8=exp_neg 9=exp_seen 10=seen 11=exc
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::F64), (1, ValType::F64),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32),
        ]);
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let msg_bad = "The string does not comply with the floating point number syntax.";
        let msg_empty = "The string is empty.";
        // w142c：字节读取/字母比较助手。字符串数据从 ptr+4 开始；ld8(off) 读取
        // str[i+off] 的无符号字节。llet 做大小写不敏感字母比较（ASCII |0x20）。
        let ld8 = |f: &mut wasm_encoder::Function, off: i32| {
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(4));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32Add);
            if off != 0 { f.instruction(&I32Const(off)); f.instruction(&I32Add); }
            f.instruction(&I32Load8U(MemArg { offset: 0, align: 0, memory_index: 0 }));
        };
        let eqc = |f: &mut wasm_encoder::Function, ch: u8| {
            f.instruction(&I32Const(ch as i32));
            f.instruction(&I32Eq);
        };
        let llet = |f: &mut wasm_encoder::Function, off: i32, ch: u8| {
            ld8(f, off);
            f.instruction(&I32Const(32)); f.instruction(&I32Or);
            f.instruction(&I32Const(ch as i32)); f.instruction(&I32Eq);
        };
        // 按符号位返回 ±Inf（negative 标志在 local4）。
        let ret_pm_inf = |f: &mut wasm_encoder::Function| {
            f.instruction(&F64Const(f64::INFINITY)); f.instruction(&LocalSet(5));
            f.instruction(&LocalGet(4));
            f.instruction(&If(BlockType::Empty));
            f.instruction(&LocalGet(5)); f.instruction(&F64Neg); f.instruction(&LocalSet(5));
            f.instruction(&End);
            f.instruction(&LocalGet(5));
            f.instruction(&Return);
        };
        // len
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(1));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Eqz);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 11, msg_empty, "IllegalArgumentException", Some(ValType::F64), false, 3);
        f.instruction(&End);
        // 初值
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(2));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(10));
        f.instruction(&F64Const(0.0)); f.instruction(&LocalSet(5));
        // 跳过前导空白（cjc 实测 Float64.parse 容忍首尾空白，Int64 不容忍）
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32GeS); f.instruction(&BrIf(1));
            f.instruction(&LocalGet(0)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
            f.instruction(&LocalGet(2)); f.instruction(&I32Add); f.instruction(&I32Load8U(mem(0, 0))); f.instruction(&LocalSet(3));
            // 非空白（空格 \t \n \r \f \v）→ break
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(32)); f.instruction(&I32Eq);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(9)); f.instruction(&I32Eq); f.instruction(&I32Or);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(10)); f.instruction(&I32Eq); f.instruction(&I32Or);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(13)); f.instruction(&I32Eq); f.instruction(&I32Or);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(12)); f.instruction(&I32Eq); f.instruction(&I32Or);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(11)); f.instruction(&I32Eq); f.instruction(&I32Or);
            f.instruction(&I32Eqz); f.instruction(&BrIf(1));
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        // 全空白 → 0.0（cjc："  " → 0.000000）
        f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32GeS);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&F64Const(0.0)); f.instruction(&Return);
        f.instruction(&End);
        // w142c：符号：'-' → negative=1；'+' → 合法（cjc Float64.parse 接受前导 '+'）。
        ld8(&mut f, 0);
        f.instruction(&LocalSet(3));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(45));
        f.instruction(&I32Eq);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&I32Const(1)); f.instruction(&LocalSet(4));
        f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
        f.instruction(&Else);
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(43));
        f.instruction(&I32Eq);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
        f.instruction(&End);
        f.instruction(&End);
        // w142c：符号后即串尾（"+" / "-"）→ ±0.0（cjc 实测）。
        f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32GeS);
        f.instruction(&If(BlockType::Empty));
        {
            f.instruction(&F64Const(0.0)); f.instruction(&LocalSet(5));
            f.instruction(&LocalGet(4));
            f.instruction(&If(BlockType::Empty));
            f.instruction(&LocalGet(5)); f.instruction(&F64Neg); f.instruction(&LocalSet(5));
            f.instruction(&End);
            f.instruction(&LocalGet(5));
            f.instruction(&Return);
        }
        f.instruction(&End);
        // w142c：特殊浮点串 inf / infinity / nan（大小写不敏感）。cjc 实测：前导空白
        // 允许，但特殊串后必须精确到串尾（"inf " 非法）。
        {
            // inf：i+3<=len 且 [i..i+3] ≈ "inf"
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(3)); f.instruction(&I32Add);
            f.instruction(&LocalGet(1)); f.instruction(&I32LeS);
            llet(&mut f, 0, b'i'); f.instruction(&I32And);
            llet(&mut f, 1, b'n'); f.instruction(&I32And);
            llet(&mut f, 2, b'f'); f.instruction(&I32And);
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&LocalGet(2)); f.instruction(&I32Const(3)); f.instruction(&I32Add);
                f.instruction(&LocalGet(1)); f.instruction(&I32Eq);
                f.instruction(&If(BlockType::Empty));
                ret_pm_inf(&mut f);
                f.instruction(&End);
                // infinity：i+8==len 且 [i+3..i+8] ≈ "inity"
                f.instruction(&LocalGet(2)); f.instruction(&I32Const(8)); f.instruction(&I32Add);
                f.instruction(&LocalGet(1)); f.instruction(&I32Eq);
                llet(&mut f, 3, b'i'); f.instruction(&I32And);
                llet(&mut f, 4, b'n'); f.instruction(&I32And);
                llet(&mut f, 5, b'i'); f.instruction(&I32And);
                llet(&mut f, 6, b't'); f.instruction(&I32And);
                llet(&mut f, 7, b'y'); f.instruction(&I32And);
                f.instruction(&If(BlockType::Empty));
                ret_pm_inf(&mut f);
                f.instruction(&End);
            }
            f.instruction(&End);
            // nan：i+3<=len 且 [i..i+3] ≈ "nan" 且恰为串尾（符号忽略，cjc "-nan" → nan）
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(3)); f.instruction(&I32Add);
            f.instruction(&LocalGet(1)); f.instruction(&I32LeS);
            llet(&mut f, 0, b'n'); f.instruction(&I32And);
            llet(&mut f, 1, b'a'); f.instruction(&I32And);
            llet(&mut f, 2, b'n'); f.instruction(&I32And);
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(3)); f.instruction(&I32Add);
            f.instruction(&LocalGet(1)); f.instruction(&I32Eq); f.instruction(&I32And);
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&F64Const(f64::NAN));
                f.instruction(&Return);
            }
            f.instruction(&End);
        }
        // w142c：十六进制浮点 0x…（可选小数、可选 p/P 十进制指数），至少一位十六进制
        // 数字；必须精确到串尾（"0x1p3 " 非法）。cjc 实测：0x1p3=8，0x1.8p1=3，
        // 0x.8=0.5，0x1.8=1.5。
        {
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(2)); f.instruction(&I32Add);
            f.instruction(&LocalGet(1)); f.instruction(&I32LeS);
            ld8(&mut f, 0); eqc(&mut f, b'0'); f.instruction(&I32And);
            ld8(&mut f, 1); eqc(&mut f, b'x');
            ld8(&mut f, 1); eqc(&mut f, b'X');
            f.instruction(&I32Or); f.instruction(&I32And);
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&LocalGet(2)); f.instruction(&I32Const(2)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                f.instruction(&F64Const(0.0)); f.instruction(&LocalSet(5));
                f.instruction(&F64Const(1.0)); f.instruction(&LocalSet(6));
                f.instruction(&I32Const(0)); f.instruction(&LocalSet(9));  // 0=int 1=frac
                f.instruction(&I32Const(0)); f.instruction(&LocalSet(10));
                f.instruction(&I32Const(0)); f.instruction(&LocalSet(7));
                f.instruction(&I32Const(0)); f.instruction(&LocalSet(8));
                f.instruction(&Block(BlockType::Empty));
                f.instruction(&Loop(BlockType::Empty));
                {
                    f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32GeS); f.instruction(&BrIf(1));
                    ld8(&mut f, 0);
                    f.instruction(&LocalSet(3));
                    // '.' 且尚未进入小数部分 → mode=1, i++, continue
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(46)); f.instruction(&I32Eq);
                    f.instruction(&LocalGet(9)); f.instruction(&I32Eqz);
                    f.instruction(&I32And);
                    f.instruction(&If(BlockType::Empty));
                    f.instruction(&I32Const(1)); f.instruction(&LocalSet(9));
                    f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                    f.instruction(&Br(1));
                    f.instruction(&End);
                    // digit = -1；lower = b | 0x20
                    f.instruction(&I32Const(-1)); f.instruction(&LocalSet(8));
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(32)); f.instruction(&I32Or); f.instruction(&LocalSet(7));
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32GeU);
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(57)); f.instruction(&I32LeU);
                    f.instruction(&I32And);
                    f.instruction(&If(BlockType::Empty));
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32Sub); f.instruction(&LocalSet(8));
                    f.instruction(&End);
                    f.instruction(&LocalGet(7)); f.instruction(&I32Const(97)); f.instruction(&I32GeU);
                    f.instruction(&LocalGet(7)); f.instruction(&I32Const(102)); f.instruction(&I32LeU);
                    f.instruction(&I32And);
                    f.instruction(&If(BlockType::Empty));
                    f.instruction(&LocalGet(7)); f.instruction(&I32Const(87)); f.instruction(&I32Sub); f.instruction(&LocalSet(8));
                    f.instruction(&End);
                    // digit<0 → break
                    f.instruction(&LocalGet(8)); f.instruction(&I32Const(0)); f.instruction(&I32LtS); f.instruction(&BrIf(1));
                    // mode==0: mantissa = mantissa*16 + digit
                    // mode==1: scale /= 16; mantissa += digit*scale
                    f.instruction(&LocalGet(9)); f.instruction(&I32Eqz);
                    f.instruction(&If(BlockType::Empty));
                    f.instruction(&LocalGet(5)); f.instruction(&F64Const(16.0)); f.instruction(&F64Mul);
                    f.instruction(&LocalGet(8)); f.instruction(&F64ConvertI32U); f.instruction(&F64Add);
                    f.instruction(&LocalSet(5));
                    f.instruction(&Else);
                    f.instruction(&LocalGet(6)); f.instruction(&F64Const(0.0625)); f.instruction(&F64Mul); f.instruction(&LocalSet(6));
                    f.instruction(&LocalGet(8)); f.instruction(&F64ConvertI32U);
                    f.instruction(&LocalGet(6)); f.instruction(&F64Mul);
                    f.instruction(&LocalGet(5)); f.instruction(&F64Add); f.instruction(&LocalSet(5));
                    f.instruction(&End);
                    f.instruction(&I32Const(1)); f.instruction(&LocalSet(10));
                    f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                    f.instruction(&Br(0));
                }
                f.instruction(&End);
                f.instruction(&End);
                // 无十六进制数字 → 非法
                f.instruction(&LocalGet(10)); f.instruction(&I32Eqz);
                f.instruction(&If(BlockType::Empty));
                self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::F64), false, 3);
                f.instruction(&End);
                // 可选 p/P 指数
                f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32LtS);
                f.instruction(&If(BlockType::Empty));
                {
                    ld8(&mut f, 0); f.instruction(&LocalSet(3));
                    f.instruction(&LocalGet(3)); eqc(&mut f, b'p');
                    f.instruction(&LocalGet(3)); eqc(&mut f, b'P');
                    f.instruction(&I32Or);
                    f.instruction(&If(BlockType::Empty));
                    {
                        f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                        f.instruction(&I32Const(0)); f.instruction(&LocalSet(7)); // exp
                        f.instruction(&I32Const(0)); f.instruction(&LocalSet(8)); // exp_neg
                        f.instruction(&I32Const(0)); f.instruction(&LocalSet(9)); // exp_seen
                        // 指数符号
                        f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32LtS);
                        f.instruction(&If(BlockType::Empty));
                        {
                            ld8(&mut f, 0); f.instruction(&LocalSet(3));
                            f.instruction(&LocalGet(3)); eqc(&mut f, b'-');
                            f.instruction(&If(BlockType::Empty));
                            f.instruction(&I32Const(1)); f.instruction(&LocalSet(8));
                            f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                            f.instruction(&End);
                            f.instruction(&LocalGet(3)); eqc(&mut f, b'+');
                            f.instruction(&If(BlockType::Empty));
                            f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                            f.instruction(&End);
                        }
                        f.instruction(&End);
                        // 指数数字
                        f.instruction(&Block(BlockType::Empty));
                        f.instruction(&Loop(BlockType::Empty));
                        {
                            f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32GeS); f.instruction(&BrIf(1));
                            ld8(&mut f, 0); f.instruction(&LocalSet(3));
                            f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32GeU);
                            f.instruction(&LocalGet(3)); f.instruction(&I32Const(57)); f.instruction(&I32LeU);
                            f.instruction(&I32And); f.instruction(&I32Eqz); f.instruction(&BrIf(1));
                            f.instruction(&LocalGet(7)); f.instruction(&I32Const(10)); f.instruction(&I32Mul);
                            f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32Sub);
                            f.instruction(&I32Add); f.instruction(&LocalSet(7));
                            f.instruction(&LocalGet(7)); f.instruction(&I32Const(100000)); f.instruction(&I32GtS);
                            f.instruction(&If(BlockType::Empty));
                            f.instruction(&I32Const(100000)); f.instruction(&LocalSet(7));
                            f.instruction(&End);
                            f.instruction(&I32Const(1)); f.instruction(&LocalSet(9));
                            f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                            f.instruction(&Br(0));
                        }
                        f.instruction(&End);
                        f.instruction(&End);
                        // 无指数数字 → 非法
                        f.instruction(&LocalGet(9)); f.instruction(&I32Eqz);
                        f.instruction(&If(BlockType::Empty));
                        self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::F64), false, 3);
                        f.instruction(&End);
                        // 饱和到 2^±1100（再大必溢出到 inf/0）
                        f.instruction(&LocalGet(7)); f.instruction(&I32Const(1100)); f.instruction(&I32GtS);
                        f.instruction(&If(BlockType::Empty));
                        f.instruction(&I32Const(1100)); f.instruction(&LocalSet(7));
                        f.instruction(&End);
                        f.instruction(&Block(BlockType::Empty));
                        f.instruction(&Loop(BlockType::Empty));
                        {
                            f.instruction(&LocalGet(7)); f.instruction(&I32Const(0)); f.instruction(&I32LeS); f.instruction(&BrIf(1));
                            f.instruction(&LocalGet(8));
                            f.instruction(&If(BlockType::Empty));
                            f.instruction(&LocalGet(5)); f.instruction(&F64Const(2.0)); f.instruction(&F64Div); f.instruction(&LocalSet(5));
                            f.instruction(&Else);
                            f.instruction(&LocalGet(5)); f.instruction(&F64Const(2.0)); f.instruction(&F64Mul); f.instruction(&LocalSet(5));
                            f.instruction(&End);
                            f.instruction(&LocalGet(7)); f.instruction(&I32Const(1)); f.instruction(&I32Sub); f.instruction(&LocalSet(7));
                            f.instruction(&Br(0));
                        }
                        f.instruction(&End);
                        f.instruction(&End);
                    }
                    f.instruction(&End);
                }
                f.instruction(&End);
                // 必须精确到串尾
                f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32Ne);
                f.instruction(&If(BlockType::Empty));
                self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::F64), false, 3);
                f.instruction(&End);
                // 符号应用：F64Neg 保留 -0.0 的符号位
                f.instruction(&LocalGet(4));
                f.instruction(&If(BlockType::Empty));
                f.instruction(&LocalGet(5)); f.instruction(&F64Neg); f.instruction(&LocalSet(5));
                f.instruction(&End);
                f.instruction(&LocalGet(5));
                f.instruction(&Return);
            }
            f.instruction(&End);
        }
        // ── 整数部分 ──
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32GeS); f.instruction(&BrIf(1));
            f.instruction(&LocalGet(0)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
            f.instruction(&LocalGet(2)); f.instruction(&I32Add); f.instruction(&I32Load8U(mem(0, 0))); f.instruction(&LocalSet(3));
            // 非数字 → break
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32LtU);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(57)); f.instruction(&I32GtU);
            f.instruction(&I32Or); f.instruction(&BrIf(1));
            // mantissa = mantissa*10 + (b-48)
            f.instruction(&LocalGet(5)); f.instruction(&F64Const(10.0)); f.instruction(&F64Mul);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32Sub);
            f.instruction(&F64ConvertI32U); f.instruction(&F64Add); f.instruction(&LocalSet(5));
            f.instruction(&I32Const(1)); f.instruction(&LocalSet(10));
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        // ── 小数部分 ──
        f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32LtS);
        f.instruction(&If(BlockType::Empty));
        {
            f.instruction(&LocalGet(0)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
            f.instruction(&LocalGet(2)); f.instruction(&I32Add); f.instruction(&I32Load8U(mem(0, 0)));
            f.instruction(&I32Const(46)); // '.'
            f.instruction(&I32Eq);
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                f.instruction(&F64Const(0.1)); f.instruction(&LocalSet(6));
                f.instruction(&Block(BlockType::Empty));
                f.instruction(&Loop(BlockType::Empty));
                {
                    f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32GeS); f.instruction(&BrIf(1));
                    f.instruction(&LocalGet(0)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
                    f.instruction(&LocalGet(2)); f.instruction(&I32Add); f.instruction(&I32Load8U(mem(0, 0))); f.instruction(&LocalSet(3));
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32LtU);
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(57)); f.instruction(&I32GtU);
                    f.instruction(&I32Or); f.instruction(&BrIf(1));
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32Sub);
                    f.instruction(&F64ConvertI32U);
                    f.instruction(&LocalGet(6)); f.instruction(&F64Mul);
                    f.instruction(&LocalGet(5)); f.instruction(&F64Add); f.instruction(&LocalSet(5));
                    f.instruction(&LocalGet(6)); f.instruction(&F64Const(0.1)); f.instruction(&F64Mul); f.instruction(&LocalSet(6));
                    f.instruction(&I32Const(1)); f.instruction(&LocalSet(10));
                    f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                    f.instruction(&Br(0));
                }
                f.instruction(&End);
                f.instruction(&End);
            }
            f.instruction(&End);
        }
        f.instruction(&End);
        // ── 指数部分 ──
        f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32LtS);
        f.instruction(&If(BlockType::Empty));
        {
            f.instruction(&LocalGet(0)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
            f.instruction(&LocalGet(2)); f.instruction(&I32Add); f.instruction(&I32Load8U(mem(0, 0)));
            f.instruction(&LocalSet(3));
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(101)); f.instruction(&I32Eq); // 'e'
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(69)); f.instruction(&I32Eq);  // 'E'
            f.instruction(&I32Or);
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                f.instruction(&I32Const(0)); f.instruction(&LocalSet(7)); // exp
                f.instruction(&I32Const(0)); f.instruction(&LocalSet(8)); // exp_neg
                f.instruction(&I32Const(0)); f.instruction(&LocalSet(9)); // exp_seen
                // 指数符号
                f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32LtS);
                f.instruction(&If(BlockType::Empty));
                {
                    f.instruction(&LocalGet(0)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
                    f.instruction(&LocalGet(2)); f.instruction(&I32Add); f.instruction(&I32Load8U(mem(0, 0)));
                    f.instruction(&LocalSet(3));
                    // '-'
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(45)); f.instruction(&I32Eq);
                    f.instruction(&If(BlockType::Empty));
                    f.instruction(&I32Const(1)); f.instruction(&LocalSet(8));
                    f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                    f.instruction(&Else);
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(43)); f.instruction(&I32Eq);
                    f.instruction(&If(BlockType::Empty));
                    f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                    f.instruction(&End);
                    f.instruction(&End);
                }
                f.instruction(&End);
                // 指数数字
                f.instruction(&Block(BlockType::Empty));
                f.instruction(&Loop(BlockType::Empty));
                {
                    f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32GeS); f.instruction(&BrIf(1));
                    f.instruction(&LocalGet(0)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
                    f.instruction(&LocalGet(2)); f.instruction(&I32Add); f.instruction(&I32Load8U(mem(0, 0))); f.instruction(&LocalSet(3));
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32LtU);
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(57)); f.instruction(&I32GtU);
                    f.instruction(&I32Or); f.instruction(&BrIf(1));
                    f.instruction(&LocalGet(7)); f.instruction(&I32Const(10)); f.instruction(&I32Mul);
                    f.instruction(&LocalGet(3)); f.instruction(&I32Const(48)); f.instruction(&I32Sub);
                    f.instruction(&I32Add); f.instruction(&LocalSet(7));
                    f.instruction(&I32Const(1)); f.instruction(&LocalSet(9));
                    f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
                    f.instruction(&Br(0));
                }
                f.instruction(&End);
                f.instruction(&End);
                // 无指数数字 → 非法
                f.instruction(&LocalGet(9)); f.instruction(&I32Eqz);
                f.instruction(&If(BlockType::Empty));
                self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::F64), false, 3);
                f.instruction(&End);
                // 应用指数
                f.instruction(&Block(BlockType::Empty));
                f.instruction(&Loop(BlockType::Empty));
                {
                    f.instruction(&LocalGet(7)); f.instruction(&I32Const(0)); f.instruction(&I32LeS); f.instruction(&BrIf(1));
                    f.instruction(&LocalGet(8));
                    f.instruction(&If(BlockType::Empty));
                    f.instruction(&LocalGet(5)); f.instruction(&F64Const(10.0)); f.instruction(&F64Div); f.instruction(&LocalSet(5));
                    f.instruction(&Else);
                    f.instruction(&LocalGet(5)); f.instruction(&F64Const(10.0)); f.instruction(&F64Mul); f.instruction(&LocalSet(5));
                    f.instruction(&End);
                    f.instruction(&LocalGet(7)); f.instruction(&I32Const(1)); f.instruction(&I32Sub); f.instruction(&LocalSet(7));
                    f.instruction(&Br(0));
                }
                f.instruction(&End);
                f.instruction(&End);
            }
            f.instruction(&End);
        }
        f.instruction(&End);
        // 未见到任何数字：仅当无指数且已到串尾时合法（"+" / "-" / "." → ±0.0）；
        // 其余（"abc"、"e3"、"..5"）非法（cjc 实测）。
        f.instruction(&LocalGet(10)); f.instruction(&I32Eqz);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&LocalGet(9));
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::F64), false, 3);
        f.instruction(&End);
        f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32Ne);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::F64), false, 3);
        f.instruction(&End);
        f.instruction(&End);
        // 跳过尾随空白（cjc 容忍 "2.5 " / "\n2.5\n"）
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32GeS); f.instruction(&BrIf(1));
            f.instruction(&LocalGet(0)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
            f.instruction(&LocalGet(2)); f.instruction(&I32Add); f.instruction(&I32Load8U(mem(0, 0))); f.instruction(&LocalSet(3));
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(32)); f.instruction(&I32Eq);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(9)); f.instruction(&I32Eq); f.instruction(&I32Or);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(10)); f.instruction(&I32Eq); f.instruction(&I32Or);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(13)); f.instruction(&I32Eq); f.instruction(&I32Or);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(12)); f.instruction(&I32Eq); f.instruction(&I32Or);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(11)); f.instruction(&I32Eq); f.instruction(&I32Or);
            f.instruction(&I32Eqz); f.instruction(&BrIf(1));
            f.instruction(&LocalGet(2)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(2));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        // 有尾随垃圾（i != len）→ 非法
        f.instruction(&LocalGet(2)); f.instruction(&LocalGet(1)); f.instruction(&I32Ne);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(&mut f, 11, msg_bad, "IllegalArgumentException", Some(ValType::F64), false, 3);
        f.instruction(&End);
        // 符号应用：negative → F64Neg（保留 -0.0 符号位；旧实现 0.0-mantissa 丢失符号）
        f.instruction(&LocalGet(4));
        f.instruction(&If(BlockType::Empty));
        f.instruction(&LocalGet(5)); f.instruction(&F64Neg); f.instruction(&LocalSet(5));
        f.instruction(&Else);
        f.instruction(&End);
        f.instruction(&LocalGet(5));
        f.instruction(&End); // function
        f
    }

    /// 有符号整数加/减/乘的溢出检查助手：溢出且在 try 体内时抛可捕获异常，
    /// 否则（未在 try 内）执行 `unreachable`（trap），否则返回运算结果。
    fn build_checked_op(&self, op: BinOp, ty: ValType) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        // 参数 0、1；局部 2 = 结果；局部 3 = 异常对象临时指针
        let mut f = wasm_encoder::Function::new(vec![(1, ty), (1, ValType::I32)]);
        let msg = match op { BinOp::Add => "add", BinOp::Sub => "sub", _ => "mul" };
        let (add, sub, mul, xor, and, lt_s, div_s, ne) = match ty {
            ValType::I32 => (
                Instruction::I32Add, Instruction::I32Sub, Instruction::I32Mul,
                Instruction::I32Xor, Instruction::I32And, Instruction::I32LtS,
                Instruction::I32DivS, Instruction::I32Ne,
            ),
            _ => (
                Instruction::I64Add, Instruction::I64Sub, Instruction::I64Mul,
                Instruction::I64Xor, Instruction::I64And, Instruction::I64LtS,
                Instruction::I64DivS, Instruction::I64Ne,
            ),
        };
        let zero = || match ty {
            ValType::I32 => Instruction::I32Const(0),
            _ => Instruction::I64Const(0),
        };
        // local2 = a OP b
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(1));
        f.instruction(match op { BinOp::Add => &add, BinOp::Sub => &sub, _ => &mul });
        f.instruction(&LocalSet(2));
        match op {
            BinOp::Add => {
                // 溢出 iff ((a ^ r) & (b ^ r)) <s 0
                f.instruction(&LocalGet(0));
                f.instruction(&LocalGet(2));
                f.instruction(&xor);
                f.instruction(&LocalGet(1));
                f.instruction(&LocalGet(2));
                f.instruction(&xor);
                f.instruction(&and);
                f.instruction(&zero());
                f.instruction(&lt_s);
                f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                self.emit_raise_exc(&mut f, 3, msg, "OverflowException", Some(ty), false);
                f.instruction(&Instruction::End);
            }
            BinOp::Sub => {
                // 溢出 iff ((a ^ b) & (a ^ r)) <s 0
                f.instruction(&LocalGet(0));
                f.instruction(&LocalGet(1));
                f.instruction(&xor);
                f.instruction(&LocalGet(0));
                f.instruction(&LocalGet(2));
                f.instruction(&xor);
                f.instruction(&and);
                f.instruction(&zero());
                f.instruction(&lt_s);
                f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                self.emit_raise_exc(&mut f, 3, msg, "OverflowException", Some(ty), false);
                f.instruction(&Instruction::End);
            }
            _ => {
                // 溢出 iff a != 0 && r / a != b
                f.instruction(&LocalGet(0));
                f.instruction(&zero());
                f.instruction(&ne);
                f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                f.instruction(&LocalGet(2));
                f.instruction(&LocalGet(0));
                f.instruction(&div_s);
                f.instruction(&LocalGet(1));
                f.instruction(&ne);
                f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                self.emit_raise_exc(&mut f, 3, msg, "OverflowException", Some(ty), false);
                f.instruction(&Instruction::End);
                f.instruction(&Instruction::End);
            }
        }
        f.instruction(&LocalGet(2));
        f.instruction(&Instruction::End);
        f
    }

    /// 无符号整数加/减/乘的溢出检查助手（w59a：溢出且在 try 体内时抛可捕获异常）。
    fn build_checked_op_u(&self, op: BinOp, ty: ValType) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        // 参数 0、1；局部 2 = 结果；局部 3 = 异常对象临时指针
        let mut f = wasm_encoder::Function::new(vec![(1, ty), (1, ValType::I32)]);
        let msg = match op { BinOp::Add => "add", BinOp::Sub => "sub", _ => "mul" };
        let (add, sub, mul, lt_u, div_u, eq, ne, ge_u) = match ty {
            ValType::I32 => (
                Instruction::I32Add, Instruction::I32Sub, Instruction::I32Mul,
                Instruction::I32LtU, Instruction::I32DivU, Instruction::I32Eq,
                Instruction::I32Ne, Instruction::I32GeU,
            ),
            _ => (
                Instruction::I64Add, Instruction::I64Sub, Instruction::I64Mul,
                Instruction::I64LtU, Instruction::I64DivU, Instruction::I64Eq,
                Instruction::I64Ne, Instruction::I64GeU,
            ),
        };
        let zero = || match ty {
            ValType::I32 => Instruction::I32Const(0),
            _ => Instruction::I64Const(0),
        };
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(1));
        f.instruction(match op { BinOp::Add => &add, BinOp::Sub => &sub, _ => &mul });
        f.instruction(&LocalSet(2));
        match op {
            BinOp::Add => {
                // 溢出 iff r <u a
                f.instruction(&LocalGet(2));
                f.instruction(&LocalGet(0));
                f.instruction(&lt_u);
                f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                self.emit_raise_exc(&mut f, 3, msg, "OverflowException", Some(ty), false);
                f.instruction(&Instruction::End);
            }
            BinOp::Sub => {
                // 溢出 iff a <u b
                f.instruction(&LocalGet(0));
                f.instruction(&LocalGet(1));
                f.instruction(&lt_u);
                f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                self.emit_raise_exc(&mut f, 3, msg, "OverflowException", Some(ty), false);
                f.instruction(&Instruction::End);
            }
            _ => {
                // 溢出 iff a != 0 && r / a != b
                f.instruction(&LocalGet(0));
                f.instruction(&zero());
                f.instruction(&ne);
                f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                f.instruction(&LocalGet(2));
                f.instruction(&LocalGet(0));
                f.instruction(&div_u);
                f.instruction(&LocalGet(1));
                f.instruction(&ne);
                f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                self.emit_raise_exc(&mut f, 3, msg, "OverflowException", Some(ty), false);
                f.instruction(&Instruction::End);
                f.instruction(&Instruction::End);
            }
        }
        // silence unused warnings for eq/ge_u (kept for symmetry)
        let _ = (eq, ge_u);
        f.instruction(&LocalGet(2));
        f.instruction(&Instruction::End);
        f
    }

    /// w124a：`@OverflowSaturating` 下的整数加/减/乘助手。
    ///
    /// 语义（cjc 1.0.5 实测）：溢出时钳制到该类型的最小/最大值，不抛异常。
    /// `signed=true` 为有符号（Int8..Int64 / IntNative）——按符号决定钳向；
    /// `signed=false` 为无符号（UInt*/Rune）——只会向上溢出（钳到 MAX）或
    /// 向下溢出（Sub 钳到 0）。`ty` 为操作数/结果的 wasm 槽宽（I32/I64）。
    ///
    /// 参数 0、1；局部 2 = 环绕结果，局部 3/4 = 溢出/方向标志（乘法用）。
    fn build_saturating_op(&self, op: BinOp, signed: bool, ty: ValType) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let is32 = matches!(ty, ValType::I32);
        let (add, sub, mul, xor, and, lt_s, div_s, div_u, lt_u, ne, gt_s, ge_s, eq) = if is32 {
            (
                I32Add, I32Sub, I32Mul, I32Xor, I32And, I32LtS, I32DivS, I32DivU,
                I32LtU, I32Ne, I32GtS, I32GeS, I32Eq,
            )
        } else {
            (
                I64Add, I64Sub, I64Mul, I64Xor, I64And, I64LtS, I64DivS, I64DivU,
                I64LtU, I64Ne, I64GtS, I64GeS, I64Eq,
            )
        };
        let c = |v: i64| if is32 { I32Const(v as i32) } else { I64Const(v) };
        let maxv: i64 = if signed {
            if is32 { i32::MAX as i64 } else { i64::MAX }
        } else {
            -1 // 无符号最大值（全 1 位模式）
        };
        let minv: i64 = if signed {
            if is32 { i32::MIN as i64 } else { i64::MIN }
        } else {
            0
        };
        let rt = if is32 {
            wasm_encoder::BlockType::Result(ValType::I32)
        } else {
            wasm_encoder::BlockType::Result(ValType::I64)
        };
        let mut f = wasm_encoder::Function::new(vec![(1, ty), (2, ValType::I32)]);
        // 局部 2 = a OP b（按槽宽环绕）
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(1));
        f.instruction(match op { BinOp::Add => &add, BinOp::Sub => &sub, _ => &mul });
        f.instruction(&LocalSet(2));
        if signed {
            match op {
                BinOp::Add => {
                    // 溢出 iff ((a^r) & (b^r)) <s 0；方向：b>0 → MAX，否则 MIN
                    f.instruction(&LocalGet(0));
                    f.instruction(&LocalGet(2));
                    f.instruction(&xor);
                    f.instruction(&LocalGet(1));
                    f.instruction(&LocalGet(2));
                    f.instruction(&xor);
                    f.instruction(&and);
                    f.instruction(&c(0));
                    f.instruction(&lt_s);
                    f.instruction(&If(rt));
                    f.instruction(&LocalGet(1));
                    f.instruction(&c(0));
                    f.instruction(&gt_s);
                    f.instruction(&If(rt));
                    f.instruction(&c(maxv));
                    f.instruction(&Else);
                    f.instruction(&c(minv));
                    f.instruction(&End);
                    f.instruction(&Else);
                    f.instruction(&LocalGet(2));
                    f.instruction(&End);
                }
                BinOp::Sub => {
                    // 溢出 iff ((a^b) & (a^r)) <s 0；方向：b<0 → MAX，否则 MIN
                    f.instruction(&LocalGet(0));
                    f.instruction(&LocalGet(1));
                    f.instruction(&xor);
                    f.instruction(&LocalGet(0));
                    f.instruction(&LocalGet(2));
                    f.instruction(&xor);
                    f.instruction(&and);
                    f.instruction(&c(0));
                    f.instruction(&lt_s);
                    f.instruction(&If(rt));
                    f.instruction(&LocalGet(1));
                    f.instruction(&c(0));
                    f.instruction(&lt_s);
                    f.instruction(&If(rt));
                    f.instruction(&c(maxv));
                    f.instruction(&Else);
                    f.instruction(&c(minv));
                    f.instruction(&End);
                    f.instruction(&Else);
                    f.instruction(&LocalGet(2));
                    f.instruction(&End);
                }
                _ => {
                    // 乘法：特例 a==MIN&&b==-1 / a==-1&&b==MIN（div_s 会 trap），
                    // 其余 a!=0 && r/a != b。方向：a 与 b 同号 → MAX，否则 MIN。
                    f.instruction(&I32Const(0));
                    f.instruction(&LocalSet(3));
                    f.instruction(&I32Const(0));
                    f.instruction(&LocalSet(4));
                    f.instruction(&LocalGet(0));
                    f.instruction(&c(minv));
                    f.instruction(&eq);
                    f.instruction(&LocalGet(1));
                    f.instruction(&c(-1));
                    f.instruction(&eq);
                    f.instruction(&I32And);
                    f.instruction(&LocalGet(0));
                    f.instruction(&c(-1));
                    f.instruction(&eq);
                    f.instruction(&LocalGet(1));
                    f.instruction(&c(minv));
                    f.instruction(&eq);
                    f.instruction(&I32And);
                    f.instruction(&Instruction::I32Or);
                    f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                    f.instruction(&I32Const(1));
                    f.instruction(&LocalSet(3));
                    f.instruction(&I32Const(1));
                    f.instruction(&LocalSet(4));
                    f.instruction(&Else);
                    f.instruction(&LocalGet(0));
                    f.instruction(&c(0));
                    f.instruction(&ne);
                    f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                    f.instruction(&LocalGet(2));
                    f.instruction(&LocalGet(0));
                    f.instruction(&div_s);
                    f.instruction(&LocalGet(1));
                    f.instruction(&ne);
                    f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                    f.instruction(&I32Const(1));
                    f.instruction(&LocalSet(3));
                    f.instruction(&LocalGet(0));
                    f.instruction(&LocalGet(1));
                    f.instruction(&xor);
                    f.instruction(&c(0));
                    f.instruction(&ge_s);
                    f.instruction(&LocalSet(4));
                    f.instruction(&End);
                    f.instruction(&End);
                    f.instruction(&End);
                    f.instruction(&LocalGet(3));
                    f.instruction(&If(rt));
                    f.instruction(&LocalGet(4));
                    f.instruction(&If(rt));
                    f.instruction(&c(maxv));
                    f.instruction(&Else);
                    f.instruction(&c(minv));
                    f.instruction(&End);
                    f.instruction(&Else);
                    f.instruction(&LocalGet(2));
                    f.instruction(&End);
                }
            }
        } else {
            match op {
                BinOp::Add => {
                    // 溢出 iff r <u a
                    f.instruction(&LocalGet(2));
                    f.instruction(&LocalGet(0));
                    f.instruction(&lt_u);
                    f.instruction(&If(rt));
                    f.instruction(&c(maxv));
                    f.instruction(&Else);
                    f.instruction(&LocalGet(2));
                    f.instruction(&End);
                }
                BinOp::Sub => {
                    // 下溢 iff a <u b → 0
                    f.instruction(&LocalGet(0));
                    f.instruction(&LocalGet(1));
                    f.instruction(&lt_u);
                    f.instruction(&If(rt));
                    f.instruction(&c(0));
                    f.instruction(&Else);
                    f.instruction(&LocalGet(2));
                    f.instruction(&End);
                }
                _ => {
                    // 溢出 iff a != 0 && r /u a != b → MAX
                    f.instruction(&LocalGet(0));
                    f.instruction(&c(0));
                    f.instruction(&ne);
                    f.instruction(&If(rt));
                    f.instruction(&LocalGet(2));
                    f.instruction(&LocalGet(0));
                    f.instruction(&div_u);
                    f.instruction(&LocalGet(1));
                    f.instruction(&ne);
                    f.instruction(&If(rt));
                    f.instruction(&c(maxv));
                    f.instruction(&Else);
                    f.instruction(&LocalGet(2));
                    f.instruction(&End);
                    f.instruction(&Else);
                    f.instruction(&LocalGet(2));
                    f.instruction(&End);
                }
            }
        }
        f.instruction(&Instruction::End);
        f
    }

    /// 字符串相等：内存布局 [len:i32][bytes...] → 1 相等 / 0 不等。
    fn build_rt_str_eq() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        // 参数 0、1；本地 2 = i
        let mut f = wasm_encoder::Function::new(vec![(1, ValType::I32)]);
        // if len(a) != len(b) → 0
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
        f.instruction(&I32Ne);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // i = 0
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(2));
        // while i < len(a)
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(2));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
        f.instruction(&I32GeU);
        f.instruction(&Instruction::BrIf(1));
        // if a[i] != b[i] → 0
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(2));
        f.instruction(&I32Add);
        f.instruction(&I32Load8U(MemArg { offset: 0, align: 0, memory_index: 0 }));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(2));
        f.instruction(&I32Add);
        f.instruction(&I32Load8U(MemArg { offset: 0, align: 0, memory_index: 0 }));
        f.instruction(&I32Ne);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // i++
        f.instruction(&LocalGet(2));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(2));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // loop
        f.instruction(&Instruction::End); // block
        f.instruction(&I32Const(1));
        f.instruction(&Instruction::End);
        f
    }

    /// 数组读的越界检查 + 取值助手（w59a：越界且在 try 体内时抛可捕获异常）。
    fn build_checked_arr_get(&self, ty: ValType) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let size: i32 = match ty { ValType::I64 | ValType::F64 => 8, _ => 4 };
        // 局部 2 = 异常对象临时指针
        let mut f = wasm_encoder::Function::new(vec![(1, ValType::I32)]);
        self.emit_arr_bounds_check_raise(&mut f, 2, Some(ty));
        // w66b：数据基址——视图头（len 最高位=1）的 +4 是指针，否则 +4 是内联数据。
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(MemArg { offset: 4, align: 2, memory_index: 0 }));
        f.instruction(&Else);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalGet(1));
        f.instruction(&I32Const(size));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        match ty {
            ValType::I64 => f.instruction(&I64Load(MemArg { offset: 0, align: 3, memory_index: 0 })),
            ValType::F64 => f.instruction(&F64Load(MemArg { offset: 0, align: 3, memory_index: 0 })),
            _ => f.instruction(&I32Load(MemArg { offset: 0, align: 2, memory_index: 0 })),
        };
        f.instruction(&Instruction::End);
        f
    }

    /// 数组写的越界检查 + 存值助手（w59a：越界且在 try 体内时抛可捕获异常）。
    fn build_checked_arr_set(&self, ty: ValType) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let size: i32 = match ty { ValType::I64 | ValType::F64 => 8, _ => 4 };
        // 参数 0,1,2；局部 3 = 异常对象临时指针
        let mut f = wasm_encoder::Function::new(vec![(1, ValType::I32)]);
        self.emit_arr_bounds_check_raise(&mut f, 3, None);
        // w66b：数据基址（普通数组 +4；视图 +4 存共享数据指针）。
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(MemArg { offset: 4, align: 2, memory_index: 0 }));
        f.instruction(&Else);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalGet(1));
        f.instruction(&I32Const(size));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalGet(2));
        match ty {
            ValType::I64 => f.instruction(&I64Store(MemArg { offset: 0, align: 3, memory_index: 0 })),
            ValType::F64 => f.instruction(&F64Store(MemArg { offset: 0, align: 3, memory_index: 0 })),
            _ => f.instruction(&I32Store(MemArg { offset: 0, align: 2, memory_index: 0 })),
        };
        f.instruction(&Instruction::End);
        f
    }

    /// 数组边界检查：index >=u len(ptr) → trap 或（try 体内）抛可捕获异常。
    /// `exc_local` 为预留的 i32 临时局部；`ret` 为助手返回类型（写助手为 None）。
    fn emit_arr_bounds_check_raise(&self, f: &mut wasm_encoder::Function, exc_local: u32, ret: Option<ValType>) {
        use wasm_encoder::Instruction::*;
        f.instruction(&LocalGet(1)); // index
        f.instruction(&LocalGet(0)); // ptr
        f.instruction(&I32Load(MemArg { offset: 0, align: 2, memory_index: 0 })); // len
        // w66b：屏蔽视图头最高位（视图 len 存储为 len|0x80000000）。
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&I32GeU); // index >=u len
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        self.emit_raise_exc(f, exc_local, "", "IndexOutOfBoundsException", ret, true);
        f.instruction(&Instruction::End);
    }

    /// 生成 I/O 辅助 MemArg
    fn mem(offset: u64, align: u32) -> MemArg {
        MemArg { offset, align, memory_index: 0 }
    }

    /// 生成 fd_write 调用（iovec 已设置好，直接调用）
    /// w61a：stdout（fd==1）经缓冲写入助手输出，stderr 保持直写（对齐 cjc 的
    /// 重定向输出缓冲语义）。调用方须已填好 IOVEC_OFFSET 处的 [buf,len]。
    fn emit_print_write(&self, fd: i32, f: &mut wasm_encoder::Function) {
        if fd == 1 {
            if let Some(&ow) = self.func_indices.get(RT_OUT_WRITE) {
                f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
                f.instruction(&Instruction::I32Const(IOVEC_OFFSET + 4));
                f.instruction(&Instruction::Call(ow));
                return;
            }
        }
        Self::emit_fd_write_call(fd, f);
    }

    /// w61a：换行输出（stdout 走缓冲）。
    fn emit_print_newline(&self, fd: i32, f: &mut wasm_encoder::Function) {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Const(10));
        f.instruction(&Instruction::I32Store8(Self::mem(0, 0)));
        f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(Self::mem(0, 2)));
        f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Store(Self::mem(4, 2)));
        self.emit_print_write(fd, f);
    }

    fn emit_fd_write_call(fd: i32, f: &mut wasm_encoder::Function) {
        f.instruction(&Instruction::I32Const(fd));
        f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Const(NWRITTEN_OFFSET));
        f.instruction(&Instruction::Call(IDX_FD_WRITE));
        f.instruction(&Instruction::Drop);
    }

    /// 设置 iovec 并调用 fd_write 输出指定内存区域
    fn emit_write_buf(buf_ptr_expr: impl Fn(&mut wasm_encoder::Function), buf_len_expr: impl Fn(&mut wasm_encoder::Function), fd: i32, f: &mut wasm_encoder::Function) {
        // iovec.buf_ptr = buf_ptr
        f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
        buf_ptr_expr(f);
        f.instruction(&Instruction::I32Store(Self::mem(0, 2)));
        // iovec.buf_len = buf_len
        f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
        buf_len_expr(f);
        f.instruction(&Instruction::I32Store(Self::mem(4, 2)));
        Self::emit_fd_write_call(fd, f);
    }

    /// 生成换行符输出指令（直接用 mem[0] 暂存 '\n'）
    fn emit_newline(fd: i32, f: &mut wasm_encoder::Function) {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Const(10)); // '\n'
        f.instruction(&Instruction::I32Store8(Self::mem(0, 0)));
        Self::emit_write_buf(
            |f| { f.instruction(&Instruction::I32Const(0)); },
            |f| { f.instruction(&Instruction::I32Const(1)); },
            fd, f
        );
    }

    /// 生成 __rt_println_i64 / __rt_print_i64 函数体
    /// 参数 local 0: i64 (val)，局部 local 1: i32 (pos), local 2: i32 (is_neg)
    fn build_rt_print_i64(&self, newline: bool, fd: i32) -> wasm_encoder::Function {
        let mut f = wasm_encoder::Function::new(vec![(2, ValType::I32)]);
        // end_pos / buf_len_base
        let end_pos: i32 = if newline { 23 } else { 22 };
        let buf_len_base: i32 = if newline { 24 } else { 22 };

        // pos = end_pos
        f.instruction(&Instruction::I32Const(end_pos));
        f.instruction(&Instruction::LocalSet(1));

        if newline {
            // mem[23] = '\n'
            f.instruction(&Instruction::I32Const(23));
            f.instruction(&Instruction::I32Const(10));
            f.instruction(&Instruction::I32Store8(Self::mem(0, 0)));
        }

        // if val == 0
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I64Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            let zero_pos = end_pos - 1;
            f.instruction(&Instruction::I32Const(zero_pos));
            f.instruction(&Instruction::LocalSet(1));
            f.instruction(&Instruction::I32Const(zero_pos));
            f.instruction(&Instruction::I32Const(48)); // '0'
            f.instruction(&Instruction::I32Store8(Self::mem(0, 0)));
        }
        f.instruction(&Instruction::Else);
        {
            // is_neg = val < 0
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I64Const(0));
            f.instruction(&Instruction::I64LtS);
            f.instruction(&Instruction::LocalSet(2));
            // if is_neg: val = -val
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I64Const(0));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I64Sub);
            f.instruction(&Instruction::LocalSet(0));
            f.instruction(&Instruction::End);
            // loop: digits
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I64Eqz);
                f.instruction(&Instruction::BrIf(1));
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Sub);
                f.instruction(&Instruction::LocalSet(1));
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I64Const(10));
                f.instruction(&Instruction::I64RemU);
                f.instruction(&Instruction::I32WrapI64);
                f.instruction(&Instruction::I32Const(48));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Store8(Self::mem(0, 0)));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I64Const(10));
                f.instruction(&Instruction::I64DivU);
                f.instruction(&Instruction::LocalSet(0));
                f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);
            // if is_neg: prepend '-'
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::LocalSet(1));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(45)); // '-'
            f.instruction(&Instruction::I32Store8(Self::mem(0, 0)));
            f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);

        // iovec.buf = pos, iovec.len = buf_len_base - pos
        f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Store(Self::mem(0, 2)));
        f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
        f.instruction(&Instruction::I32Const(buf_len_base));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32Store(Self::mem(4, 2)));
        self.emit_print_write(fd, &mut f);

        f.instruction(&Instruction::End);
        f
    }

    /// 生成 __rt_println_str / __rt_print_str 函数体
    /// 参数 local 0: i32 (string ptr, 格式: [len:i32][bytes...])
    /// 局部变量 local 1: i32 (len)
    fn build_rt_print_str(&self, newline: bool, fd: i32) -> wasm_encoder::Function {
        let mut f = wasm_encoder::Function::new(vec![(1, ValType::I32)]);

        // len = mem[ptr]
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(Self::mem(0, 2)));
        f.instruction(&Instruction::LocalSet(1));

        // iovec.buf = ptr + 4
        f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(Self::mem(0, 2)));

        // iovec.len = len
        f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Store(Self::mem(4, 2)));

        self.emit_print_write(fd, &mut f);

        if newline {
            self.emit_print_newline(fd, &mut f);
        }

        f.instruction(&Instruction::End);
        f
    }

    /// 生成 __rt_println_bool / __rt_print_bool 函数体
    /// 参数 local 0: i32 (bool value, 0=false, 非0=true)
    fn build_rt_print_bool(&self, newline: bool, fd: i32) -> wasm_encoder::Function {
        let mut f = wasm_encoder::Function::new(vec![]);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            // "true"
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32Const(0x65757274_u32 as i32)); // "true" LE
            f.instruction(&Instruction::I32Store(Self::mem(0, 2)));
            let len = if newline {
                f.instruction(&Instruction::I32Const(4));
                f.instruction(&Instruction::I32Const(10));
                f.instruction(&Instruction::I32Store8(Self::mem(0, 0)));
                5
            } else { 4 };
            f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32Store(Self::mem(0, 2)));
            f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
            f.instruction(&Instruction::I32Const(len));
            f.instruction(&Instruction::I32Store(Self::mem(4, 2)));
            self.emit_print_write(fd, &mut f);
        }
        f.instruction(&Instruction::Else);
        {
            // "false"
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32Const(0x736C6166_u32 as i32)); // "fals" LE
            f.instruction(&Instruction::I32Store(Self::mem(0, 2)));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Const(101)); // 'e'
            f.instruction(&Instruction::I32Store8(Self::mem(0, 0)));
            let len = if newline {
                f.instruction(&Instruction::I32Const(5));
                f.instruction(&Instruction::I32Const(10));
                f.instruction(&Instruction::I32Store8(Self::mem(0, 0)));
                6
            } else { 5 };
            f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32Store(Self::mem(0, 2)));
            f.instruction(&Instruction::I32Const(IOVEC_OFFSET));
            f.instruction(&Instruction::I32Const(len));
            f.instruction(&Instruction::I32Store(Self::mem(4, 2)));
            self.emit_print_write(fd, &mut f);
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f
    }

    /// 生成 __rt_println_empty() 函数体：仅输出换行符
    fn build_rt_println_empty(&self, fd: i32) -> wasm_encoder::Function {
        let mut f = wasm_encoder::Function::new(vec![]);
        self.emit_print_newline(fd, &mut f);
        f.instruction(&Instruction::End);
        f
    }

    // ─── 数学运行时函数 ─────────────────────────────────────────────────────

    /// w131a：sin/cos 共用的 13 个 F64 局部量（索引 1..13）。1..4 为 sin 的
    /// Taylor 临时量；5..13 为二重化区间缩减的临时量（见 `emit_math_reduce_2pi`）。
    fn math_reduce_scratch_locals() -> Vec<(u32, ValType)> {
        vec![(13, ValType::F64)]
    }

    /// w131a：向 f 发射「local0 = reduce_2π(local0)」指令。2π 二重化为 HI+LO
    /// （LO = 真实 2π − HI）；(ph,pl)=two_prod(n,HI) 精确表示 n·HI，缩减余量
    /// r=(x−ph)−pl−n·LO。守卫 |x| < 2^52·2π；守卫外保持旧单 f64 缩减（避免超大
    /// 角度下 n 溢出）。使用局部量 5..13（由 `math_reduce_scratch_locals` 声明）。
    fn emit_math_reduce_2pi(f: &mut wasm_encoder::Function) {
        let hi = std::f64::consts::TAU; // 6.283185307179586 (nearest f64 to 2π)
        let lo = 2.4492935982947064e-16f64; // 真实 2π − HI
        let split_c = 134217729.0f64; // 2^27 + 1（Dekker split 常数）
        let bh = 6.283185362815857f64; // Dekker split of HI: high
        let bl = -5.563627070159782e-08f64; // Dekker split of HI: low
        let limit = (2f64.powi(52)) * hi;
        // if |x| < 2^52·2π { 二重化缩减 } else { 旧缩减 }
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Abs);
        f.instruction(&Instruction::F64Const(limit));
        f.instruction(&Instruction::F64Lt);
        f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
        // n = nearest(x / HI)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Const(hi));
        f.instruction(&Instruction::F64Div);
        f.instruction(&Instruction::F64Nearest);
        f.instruction(&Instruction::LocalSet(5));
        // ph = n * HI
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::F64Const(hi));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::LocalSet(6));
        // t = n * C ; ah = t - (t - n) ; al = n - ah
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::F64Const(split_c));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::F64Sub);
        f.instruction(&Instruction::F64Sub);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::F64Sub);
        f.instruction(&Instruction::LocalSet(10));
        // pl = ((ah*BH − ph) + ah*BL + al*BH) + al*BL
        f.instruction(&Instruction::LocalGet(9)); // s1 = ah*BH − ph
        f.instruction(&Instruction::F64Const(bh));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::F64Sub);
        f.instruction(&Instruction::LocalSet(12));
        f.instruction(&Instruction::LocalGet(9)); // s2 = ah*BL + al*BH
        f.instruction(&Instruction::F64Const(bl));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::F64Const(bh));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::F64Add);
        f.instruction(&Instruction::LocalSet(13));
        f.instruction(&Instruction::LocalGet(12)); // pl = (s1 + s2) + al*BL
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::F64Add);
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::F64Const(bl));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::F64Add);
        f.instruction(&Instruction::LocalSet(7));
        // lo_term = n * LO
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::F64Const(lo));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::LocalSet(11));
        // r = (x − ph) − pl − lo_term
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::F64Sub);
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::F64Sub);
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::F64Sub);
        f.instruction(&Instruction::Else);
        // 旧行为：x = x − nearest(x / 2π) · 2π
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Const(hi));
        f.instruction(&Instruction::F64Div);
        f.instruction(&Instruction::F64Nearest);
        f.instruction(&Instruction::F64Const(hi));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::F64Sub);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalSet(0));
    }

    /// sin(x) via Taylor series (12 iterations), with double-double range reduction
    /// to [-π, π] (w131a).
    fn build_rt_math_sin() -> wasm_encoder::Function {
        let mut f = wasm_encoder::Function::new(Self::math_reduce_scratch_locals());
        Self::emit_math_reduce_2pi(&mut f);
        // sum = x, term = x
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalSet(1));
        // x_sq = x * x
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::F64Const(1.0));
        f.instruction(&Instruction::LocalSet(4));
        for _ in 0..12 {
            // term = -term * x_sq / ((2i)*(2i+1))
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::F64Neg);
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::F64Mul);
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::F64Const(2.0));
            f.instruction(&Instruction::F64Mul);
            f.instruction(&Instruction::LocalTee(1));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::F64Const(2.0));
            f.instruction(&Instruction::F64Mul);
            f.instruction(&Instruction::F64Const(1.0));
            f.instruction(&Instruction::F64Add);
            f.instruction(&Instruction::F64Mul);
            f.instruction(&Instruction::F64Div);
            f.instruction(&Instruction::LocalSet(1));
            // sum += term
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::F64Add);
            f.instruction(&Instruction::LocalSet(2));
            // i += 1
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::F64Const(1.0));
            f.instruction(&Instruction::F64Add);
            f.instruction(&Instruction::LocalSet(4));
        }
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::End);
        f
    }

    /// cos(x) = sin(x + π/2)
    ///
    /// w131a：先对 x 做二重化 2π 缩减到 [-π,π] 再加 π/2——对超大角度 x，直接
    /// `x + π/2` 会被 ulp 吞掉（如 x~1e16 时 ulp≈4），导致 cos 错误；先缩减后
    /// r∈[-π,π]，r+π/2∈[-π/2,3π/2]，sin 再缩减精确。
    fn build_rt_math_cos(sin_idx: u32) -> wasm_encoder::Function {
        let mut f = wasm_encoder::Function::new(Self::math_reduce_scratch_locals());
        Self::emit_math_reduce_2pi(&mut f);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Const(std::f64::consts::FRAC_PI_2));
        f.instruction(&Instruction::F64Add);
        f.instruction(&Instruction::Call(sin_idx));
        f.instruction(&Instruction::End);
        f
    }

    /// tan(x) = sin(x) / cos(x)
    fn build_rt_math_tan(sin_idx: u32, cos_idx: u32) -> wasm_encoder::Function {
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(sin_idx));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(cos_idx));
        f.instruction(&Instruction::F64Div);
        f.instruction(&Instruction::End);
        f
    }

    /// exp(x)：先做区间缩减 k = round(x/ln2)、r = x - k·ln2（|r| ≤ ln2/2），
    /// Taylor 展开 exp(r)（24 项）后乘 2^k（按 2^(k-1)×2 组装，k=1024 也可表示）。
    ///
    /// w129c：旧版直接对 x 展开 20 项 Taylor，`exp(10)`/`exp(100)`/`exp(-10)` 与
    /// cjc（libm）偏离；`exp(1000)` 甚至给出有限值。域外按 cjc 返回 inf/0。
    fn build_rt_math_exp() -> wasm_encoder::Function {
        use wasm_encoder::{BlockType, Instruction::*};
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::F64), // 1: k
            (1, ValType::F64), // 2: r
            (1, ValType::I64), // 3: kk = k-1
            (1, ValType::F64), // 4: term
            (1, ValType::F64), // 5: sum
            (1, ValType::F64), // 6: i
            (1, ValType::F64), // 7: scale
        ]);
        // NaN → NaN
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(0));
        f.instruction(&F64Ne);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&LocalGet(0));
        f.instruction(&Return);
        f.instruction(&End);
        // x > 709.782712893384 → +inf（cjc exp 溢出为 inf）
        f.instruction(&LocalGet(0));
        f.instruction(&F64Const(709.782_712_893_384));
        f.instruction(&F64Gt);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&F64Const(f64::INFINITY));
        f.instruction(&Return);
        f.instruction(&End);
        // x < -745.1332191019411 → 0.0（cjc exp 下溢为 0）
        f.instruction(&LocalGet(0));
        f.instruction(&F64Const(-745.133_219_101_941_1));
        f.instruction(&F64Lt);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&F64Const(0.0));
        f.instruction(&Return);
        f.instruction(&End);
        // k = nearest(x / ln2)
        f.instruction(&LocalGet(0));
        f.instruction(&F64Const(std::f64::consts::LOG2_E));
        f.instruction(&F64Mul);
        f.instruction(&F64Nearest);
        f.instruction(&LocalSet(1));
        // r = (x - k·ln2_hi) - k·ln2_lo（Cody-Waite 拆分，避免 k·ln2 的舍入在
        // 大 k 时放大成 exp 结果的 ulp 级偏差）
        const LN2_HI: f64 = 0.693_147_180_369_123_8;
        const LN2_LO: f64 = 1.908_214_929_270_587_7e-10;
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(1));
        f.instruction(&F64Const(LN2_HI));
        f.instruction(&F64Mul);
        f.instruction(&F64Sub);
        f.instruction(&LocalGet(1));
        f.instruction(&F64Const(LN2_LO));
        f.instruction(&F64Mul);
        f.instruction(&F64Sub);
        f.instruction(&LocalSet(2));
        // Horner 求 exp(r) = 1 + r/1·(1 + r/2·(… (1 + r/24)))
        f.instruction(&F64Const(1.0));
        f.instruction(&LocalSet(5));
        for i in (1..=24).rev() {
            f.instruction(&F64Const(1.0));
            f.instruction(&LocalGet(2));
            f.instruction(&F64Const(i as f64));
            f.instruction(&F64Div);
            f.instruction(&LocalGet(5));
            f.instruction(&F64Mul);
            f.instruction(&F64Add);
            f.instruction(&LocalSet(5));
        }
        // kk = k - 1（整数）
        f.instruction(&LocalGet(1));
        f.instruction(&F64Const(1.0));
        f.instruction(&F64Sub);
        f.instruction(&I64TruncF64S);
        f.instruction(&LocalSet(3));
        // scale = 2^kk：
        //   kk >= -1022：reinterpret((kk+1023)<<52)
        //   kk <  -1022：reinterpret((kk+2045)<<52) * 2^-1022
        f.instruction(&LocalGet(3));
        f.instruction(&I64Const(-1022));
        f.instruction(&I64GeS);
        f.instruction(&If(BlockType::Result(ValType::F64)));
        f.instruction(&LocalGet(3));
        f.instruction(&I64Const(1023));
        f.instruction(&I64Add);
        f.instruction(&I64Const(52));
        f.instruction(&I64Shl);
        f.instruction(&F64ReinterpretI64);
        f.instruction(&Else);
        f.instruction(&LocalGet(3));
        f.instruction(&I64Const(2045));
        f.instruction(&I64Add);
        f.instruction(&I64Const(52));
        f.instruction(&I64Shl);
        f.instruction(&F64ReinterpretI64);
        f.instruction(&F64Const(f64::from_bits(0x0010_0000_0000_0000))); // 2^-1022
        f.instruction(&F64Mul);
        f.instruction(&End);
        f.instruction(&LocalSet(7));
        // result = sum * scale * 2
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(7));
        f.instruction(&F64Mul);
        f.instruction(&F64Const(2.0));
        f.instruction(&F64Mul);
        f.instruction(&End);
        f
    }

    /// ln(x) via atanh series: 2 * atanh((x-1)/(x+1)), 40 iterations
    /// ln(x)：先做指数抽取（x = m·2^k，m ∈ [1,2)；次正规额外乘 2^52 并修正 k），
    /// 再用 atanh 级数 2·atanh((m-1)/(m+1))（40 项）求 ln(m)，最后加 k·ln2。
    ///
    /// w129c：旧版无区间缩减，`log(1000)`/`log(1e10)`/`log(1e-5)` 偏差显著，
    /// `log(0)` 给出垃圾值。cjc 语义：log(0) = -inf、log(负数) = nan、
    /// log(inf) = inf、NaN 透传。
    fn build_rt_math_log() -> wasm_encoder::Function {
        use wasm_encoder::{BlockType, Instruction::*};
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I64), // 1: bits
            (1, ValType::F64), // 2: k
            (1, ValType::F64), // 3: m
            (1, ValType::F64), // 4: y = (m-1)/(m+1)
            (1, ValType::F64), // 5: y_sq
            (1, ValType::F64), // 6: term
            (1, ValType::F64), // 7: sum
            (1, ValType::F64), // 8: i
            (1, ValType::F64), // 9: adjust (0 或 52)
        ]);
        // x == 0 → -inf
        f.instruction(&LocalGet(0));
        f.instruction(&F64Const(0.0));
        f.instruction(&F64Eq);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&F64Const(f64::NEG_INFINITY));
        f.instruction(&Return);
        f.instruction(&End);
        // NaN 透传
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(0));
        f.instruction(&F64Ne);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&LocalGet(0));
        f.instruction(&Return);
        f.instruction(&End);
        // x < 0 → nan
        f.instruction(&LocalGet(0));
        f.instruction(&F64Const(0.0));
        f.instruction(&F64Lt);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&F64Const(f64::NAN));
        f.instruction(&Return);
        f.instruction(&End);
        // x == +inf → +inf
        f.instruction(&LocalGet(0));
        f.instruction(&F64Const(f64::INFINITY));
        f.instruction(&F64Eq);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&F64Const(f64::INFINITY));
        f.instruction(&Return);
        f.instruction(&End);
        // adjust = 0；bits = reinterpret(x)
        f.instruction(&F64Const(0.0));
        f.instruction(&LocalSet(9));
        f.instruction(&LocalGet(0));
        f.instruction(&I64ReinterpretF64);
        f.instruction(&LocalSet(1));
        // 次正规（指数域 0）：x *= 2^52，adjust = 52，重取 bits
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(52));
        f.instruction(&I64ShrU);
        f.instruction(&I64Const(2047));
        f.instruction(&I64And);
        f.instruction(&I64Eqz);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&LocalGet(0));
        f.instruction(&F64Const(f64::from_bits(0x4330_0000_0000_0000))); // 2^52
        f.instruction(&F64Mul);
        f.instruction(&LocalSet(0));
        f.instruction(&F64Const(52.0));
        f.instruction(&LocalSet(9));
        f.instruction(&LocalGet(0));
        f.instruction(&I64ReinterpretF64);
        f.instruction(&LocalSet(1));
        f.instruction(&End);
        // k = ((bits >> 52) & 2047) - 1023
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(52));
        f.instruction(&I64ShrU);
        f.instruction(&I64Const(2047));
        f.instruction(&I64And);
        f.instruction(&I64Const(1023));
        f.instruction(&I64Sub);
        f.instruction(&F64ConvertI64S);
        f.instruction(&LocalSet(2));
        // m = reinterpret((bits & 0x000FFFFFFFFFFFFF) | 0x3FF0000000000000)
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(0x000F_FFFF_FFFF_FFFF));
        f.instruction(&I64And);
        f.instruction(&I64Const(0x3FF0_0000_0000_0000));
        f.instruction(&I64Or);
        f.instruction(&F64ReinterpretI64);
        f.instruction(&LocalSet(3));
        // y = (m - 1) / (m + 1)
        f.instruction(&LocalGet(3));
        f.instruction(&F64Const(1.0));
        f.instruction(&F64Sub);
        f.instruction(&LocalGet(3));
        f.instruction(&F64Const(1.0));
        f.instruction(&F64Add);
        f.instruction(&F64Div);
        f.instruction(&LocalSet(4));
        // y_sq = y * y；term = y, sum = y, i = 1
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(4));
        f.instruction(&F64Mul);
        f.instruction(&LocalSet(5));
        f.instruction(&LocalGet(4));
        f.instruction(&LocalSet(6));
        f.instruction(&LocalGet(4));
        f.instruction(&LocalSet(7));
        f.instruction(&F64Const(1.0));
        f.instruction(&LocalSet(8));
        for _ in 0..40 {
            // term *= y_sq
            f.instruction(&LocalGet(6));
            f.instruction(&LocalGet(5));
            f.instruction(&F64Mul);
            f.instruction(&LocalSet(6));
            // sum += term / (2*i + 1)
            f.instruction(&LocalGet(7));
            f.instruction(&LocalGet(6));
            f.instruction(&LocalGet(8));
            f.instruction(&F64Const(2.0));
            f.instruction(&F64Mul);
            f.instruction(&F64Const(1.0));
            f.instruction(&F64Add);
            f.instruction(&F64Div);
            f.instruction(&F64Add);
            f.instruction(&LocalSet(7));
            // i += 1
            f.instruction(&LocalGet(8));
            f.instruction(&F64Const(1.0));
            f.instruction(&F64Add);
            f.instruction(&LocalSet(8));
        }
        // result = 2*sum + (k - adjust) * ln2
        f.instruction(&F64Const(2.0));
        f.instruction(&LocalGet(7));
        f.instruction(&F64Mul);
        f.instruction(&LocalGet(2));
        f.instruction(&LocalGet(9));
        f.instruction(&F64Sub);
        f.instruction(&F64Const(std::f64::consts::LN_2));
        f.instruction(&F64Mul);
        f.instruction(&F64Add);
        f.instruction(&End);
        f
    }

    /// pow(base, exp)：整数指数用重复平方精确求值，非整数指数回退 exp(exp*log(base))。
    ///
    /// w54c：此前的 exp/log 泰勒级数近似对 `pow(2.0, 10.0)` 得到 1023.987127。
    /// cjc 对整数指数（含负数、负底数）可给出精确值，故整数指数改走平方求幂
    /// （结果逐位精确，如 2^62 / (-8)^3 / 10^3），小数指数仍用 exp/log。
    fn build_rt_math_pow(exp_idx: u32, log_idx: u32) -> wasm_encoder::Function {
        // locals: 2=k(i64) 3=result(f64) 4=base_pow(f64) 5=neg(i32)
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I64), // 2: k
            (1, ValType::F64), // 3: result
            (1, ValType::F64), // 4: base_pow
            (1, ValType::I32), // 5: neg
        ]);
        // 条件：exp == trunc(exp) 且 |exp| <= 1024 → 走整数路径
        f.instruction(&Instruction::LocalGet(1)); // exp
        f.instruction(&Instruction::F64Trunc);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::F64Eq);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::F64Abs);
        f.instruction(&Instruction::F64Const(1024.0));
        f.instruction(&Instruction::F64Le);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
        {
            // k = |trunc(exp)| as i64
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::F64Trunc);
            f.instruction(&Instruction::F64Abs);
            f.instruction(&Instruction::I64TruncF64S);
            f.instruction(&Instruction::LocalSet(2));
            // neg = exp < 0
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::F64Const(0.0));
            f.instruction(&Instruction::F64Lt);
            f.instruction(&Instruction::LocalSet(5));
            // result = 1.0, base_pow = base
            f.instruction(&Instruction::F64Const(1.0));
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalSet(4));
            // 平方求幂
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I64Eqz);
                f.instruction(&Instruction::BrIf(1));
                // if (k & 1) result *= base_pow
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I64Const(1));
                f.instruction(&Instruction::I64And);
                f.instruction(&Instruction::I64Eqz);
                f.instruction(&Instruction::If(BlockType::Empty));
                f.instruction(&Instruction::Else);
                {
                    f.instruction(&Instruction::LocalGet(3));
                    f.instruction(&Instruction::LocalGet(4));
                    f.instruction(&Instruction::F64Mul);
                    f.instruction(&Instruction::LocalSet(3));
                }
                f.instruction(&Instruction::End);
                // base_pow *= base_pow
                f.instruction(&Instruction::LocalGet(4));
                f.instruction(&Instruction::LocalGet(4));
                f.instruction(&Instruction::F64Mul);
                f.instruction(&Instruction::LocalSet(4));
                // k >>= 1
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I64Const(1));
                f.instruction(&Instruction::I64ShrU);
                f.instruction(&Instruction::LocalSet(2));
                f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End); // end loop
            f.instruction(&Instruction::End); // end block
            // if neg: result = 1 / result
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::If(BlockType::Empty));
            {
                f.instruction(&Instruction::F64Const(1.0));
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::F64Div);
                f.instruction(&Instruction::LocalSet(3));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(3));
        }
        f.instruction(&Instruction::Else);
        {
            // 回退：exp(exp * log(base))
            f.instruction(&Instruction::LocalGet(1)); // exp
            f.instruction(&Instruction::LocalGet(0)); // base
            f.instruction(&Instruction::Call(log_idx)); // log(base)
            f.instruction(&Instruction::F64Mul); // exp * log(base)
            f.instruction(&Instruction::Call(exp_idx)); // exp(exp * log(base))
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f
    }

    /// w85b（D10）：atan2(y, x) 四象限反正切。
    ///
    /// cjc 规则：标准四象限 atan2。实现策略（浮点精度须令探针 `Int64(x*1e6)`
    /// 截断与 cjc 逐位一致）：
    /// 1. x==0：y>0 → π/2；y<0 → -π/2；y==0 → 0。
    /// 2. 否则 z=y/x，对 |z| 做分段缩减到 |c|≤tan(π/8) 后用泰勒级数：
    ///    - |z|>1：b=1/|z|、base2=π/2、s2=-1（atan(a)=π/2-atan(1/a)）；
    ///    - 否则 b=|z|、base2=0、s2=+1。
    ///    - b>tan(π/8)：c=(b-1)/(b+1)、base1=π/4（atan(b)=π/4+atan((b-1)/(b+1))）；
    ///    - 否则 c=b、base1=0。
    ///    - atan(|z|)=base2+s2*(base1+taylor(c))，taylor(c)=c-c³/3+c⁵/5-…（16 项）。
    ///    atan(z)=sign(z)*atan(|z|)。
    /// 3. x<0：按 y 符号平移 ±π。
    fn build_rt_math_atan2() -> wasm_encoder::Function {
        const TAN_PI_8: f64 = 0.41421356237309503; // tan(π/8)
        const PI: f64 = std::f64::consts::PI;
        const PI_2: f64 = std::f64::consts::FRAC_PI_2;
        const PI_4: f64 = std::f64::consts::FRAC_PI_4;
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::F64), // 2: z = y/x
            (1, ValType::F64), // 3: a = |z|
            (1, ValType::F64), // 4: b（缩减到 (0,1]）
            (1, ValType::F64), // 5: base2（0 或 π/2）
            (1, ValType::F64), // 6: s2（+1 或 -1）
            (1, ValType::F64), // 7: c（泰勒实参，|c|≤tan(π/8)）
            (1, ValType::F64), // 8: base1（0 或 π/4）
            (1, ValType::F64), // 9: c_sq
            (1, ValType::F64), // 10: term
            (1, ValType::F64), // 11: sum
            (1, ValType::F64), // 12: denom
            (1, ValType::F64), // 13: sign(z)
            (1, ValType::F64), // 14: atan_z
            (1, ValType::F64), // 15: result
        ]);
        // result = 0
        f.instruction(&Instruction::F64Const(0.0));
        f.instruction(&Instruction::LocalSet(15));
        // if x == 0 { ... } else { ... }
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::F64Const(0.0));
        f.instruction(&Instruction::F64Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            // x==0：y>0 → π/2；y<0 → -π/2；否则 0（result 已初始化为 0）。
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::F64Const(0.0));
            f.instruction(&Instruction::F64Gt);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
                f.instruction(&Instruction::F64Const(PI_2));
                f.instruction(&Instruction::LocalSet(15));
            }
            f.instruction(&Instruction::Else);
            {
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::F64Const(0.0));
                f.instruction(&Instruction::F64Lt);
                f.instruction(&Instruction::If(BlockType::Empty));
                {
                    f.instruction(&Instruction::F64Const(-PI_2));
                    f.instruction(&Instruction::LocalSet(15));
                }
                f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::Else);
        {
            // z = y / x
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::F64Div);
            f.instruction(&Instruction::LocalSet(2));
            // sign = z < 0 ? -1 : 1
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Const(0.0));
            f.instruction(&Instruction::F64Lt);
            f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
            f.instruction(&Instruction::F64Const(-1.0));
            f.instruction(&Instruction::Else);
            f.instruction(&Instruction::F64Const(1.0));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalSet(13));
            // a = |z|
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Abs);
            f.instruction(&Instruction::LocalSet(3));
            // 默认 b=a, base2=0, s2=1
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalSet(4));
            f.instruction(&Instruction::F64Const(0.0));
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::F64Const(1.0));
            f.instruction(&Instruction::LocalSet(6));
            // if a > 1 { b=1/a; base2=π/2; s2=-1 }
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::F64Const(1.0));
            f.instruction(&Instruction::F64Gt);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
                f.instruction(&Instruction::F64Const(1.0));
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::F64Div);
                f.instruction(&Instruction::LocalSet(4));
                f.instruction(&Instruction::F64Const(PI_2));
                f.instruction(&Instruction::LocalSet(5));
                f.instruction(&Instruction::F64Const(-1.0));
                f.instruction(&Instruction::LocalSet(6));
            }
            f.instruction(&Instruction::End);
            // 默认 c=b, base1=0
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::F64Const(0.0));
            f.instruction(&Instruction::LocalSet(8));
            // if b > tan(π/8) { c=(b-1)/(b+1); base1=π/4 }
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::F64Const(TAN_PI_8));
            f.instruction(&Instruction::F64Gt);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
                f.instruction(&Instruction::LocalGet(4));
                f.instruction(&Instruction::F64Const(1.0));
                f.instruction(&Instruction::F64Sub);
                f.instruction(&Instruction::LocalGet(4));
                f.instruction(&Instruction::F64Const(1.0));
                f.instruction(&Instruction::F64Add);
                f.instruction(&Instruction::F64Div);
                f.instruction(&Instruction::LocalSet(7));
                f.instruction(&Instruction::F64Const(PI_4));
                f.instruction(&Instruction::LocalSet(8));
            }
            f.instruction(&Instruction::End);
            // 泰勒：term=c, sum=c, c_sq=c*c, denom=3
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalSet(10));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalSet(11));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::F64Mul);
            f.instruction(&Instruction::LocalSet(9));
            f.instruction(&Instruction::F64Const(3.0));
            f.instruction(&Instruction::LocalSet(12));
            for _ in 0..16 {
                // term = -term * c_sq
                f.instruction(&Instruction::LocalGet(10));
                f.instruction(&Instruction::F64Neg);
                f.instruction(&Instruction::LocalGet(9));
                f.instruction(&Instruction::F64Mul);
                f.instruction(&Instruction::LocalSet(10));
                // sum += term / denom
                f.instruction(&Instruction::LocalGet(11));
                f.instruction(&Instruction::LocalGet(10));
                f.instruction(&Instruction::LocalGet(12));
                f.instruction(&Instruction::F64Div);
                f.instruction(&Instruction::F64Add);
                f.instruction(&Instruction::LocalSet(11));
                // denom += 2
                f.instruction(&Instruction::LocalGet(12));
                f.instruction(&Instruction::F64Const(2.0));
                f.instruction(&Instruction::F64Add);
                f.instruction(&Instruction::LocalSet(12));
            }
            // atan_z = sign * (base2 + s2*(base1 + sum))
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::LocalGet(11));
            f.instruction(&Instruction::F64Add);
            f.instruction(&Instruction::F64Mul);
            f.instruction(&Instruction::F64Add);
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::F64Mul);
            f.instruction(&Instruction::LocalSet(14));
            // if x < 0 { y>=0 → atan_z+π ; 否则 atan_z-π } else { result=atan_z }
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::F64Const(0.0));
            f.instruction(&Instruction::F64Lt);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::F64Const(0.0));
                f.instruction(&Instruction::F64Ge);
                f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
                f.instruction(&Instruction::LocalGet(14));
                f.instruction(&Instruction::F64Const(PI));
                f.instruction(&Instruction::F64Add);
                f.instruction(&Instruction::Else);
                f.instruction(&Instruction::LocalGet(14));
                f.instruction(&Instruction::F64Const(PI));
                f.instruction(&Instruction::F64Sub);
                f.instruction(&Instruction::End);
                f.instruction(&Instruction::LocalSet(15));
            }
            f.instruction(&Instruction::Else);
            {
                f.instruction(&Instruction::LocalGet(14));
                f.instruction(&Instruction::LocalSet(15));
            }
            f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::End);
        f
    }

    /// __pow_i64(base: i64, exp: i64) -> i64
    /// Integer exponentiation: base ** exp (returns 0 for negative exp)。
    /// w59a：checked 模式下逐次乘法做有符号溢出检查，溢出且在 try 体内时抛
    /// 可捕获异常（ArithmeticException，message "pow"），否则保持原 wrap 语义。
    fn build_rt_pow_i64(&self) -> wasm_encoder::Function {
        // locals: 0=base, 1=exp, 2=result, 3=excptr(i32), 4=tmp(i64)
        let mut f = wasm_encoder::Function::new(vec![(1, ValType::I64), (1, ValType::I32), (1, ValType::I64)]);
        // exp < 0 -> return 0
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64LtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // result = 1
        f.instruction(&Instruction::I64Const(1));
        f.instruction(&Instruction::LocalSet(2));
        // loop: if exp <= 0 break; result *= base; exp--
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64LeS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // tmp = result * base
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I64Mul);
        f.instruction(&Instruction::LocalSet(4));
        if self.checked {
            // 溢出 iff base != 0 && base != -1 && tmp / base != result
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I64Const(0));
            f.instruction(&Instruction::I64Ne);
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I64Const(-1));
            f.instruction(&Instruction::I64Ne);
            f.instruction(&Instruction::I32And);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I64DivS);
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I64Ne);
            f.instruction(&Instruction::If(BlockType::Empty));
            self.emit_raise_exc(&mut f, 3, "pow", "ArithmeticException", Some(ValType::I64), false);
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);
        }
        // result = tmp
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalSet(2));
        // exp--
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(1));
        f.instruction(&Instruction::I64Sub);
        f.instruction(&Instruction::LocalSet(1));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f
    }

    /// __i64_to_str(val: i64) -> i32 (string pointer)（有符号）
    /// Converts an i64 to a decimal string, allocates memory: [len: i32][bytes...]
    fn build_rt_i64_to_str(alloc_idx: u32) -> wasm_encoder::Function {
        Self::build_rt_int_to_str(alloc_idx, false)
    }

    /// __u64_to_str(val: u64) -> i32（无符号；w54c：用于 UInt64/UIntNative 打印）
    fn build_rt_u64_to_str(alloc_idx: u32) -> wasm_encoder::Function {
        Self::build_rt_int_to_str(alloc_idx, true)
    }

    /// w127c：`__i64_to_str_radix(val: i64, radix: i64) -> i32` /
    /// `__u64_to_str_radix(...)` —— std.convert 的 `toString(radix:)` 语义。
    /// 支持 2..=36 进制（10 以上用小写字母），radix 越界抛 IllegalArgumentException
    /// "The radix out of range."（对齐 cjc 1.0.5）。内存 0..24 复用为数字暂存区，
    /// 结果字符串 [len: i32][bytes...] 由 __alloc 分配。
    fn build_rt_int_to_str_radix(&self, alloc_idx: u32, unsigned: bool) -> wasm_encoder::Function {
        use wasm_encoder::{BlockType, Instruction::*};
        // 0=val(i64) 1=radix(i64)；locals: 2=buf_pos 3=is_neg 4=abs(i64)
        // 5=digit(i64) 6=len 7=res 8=copy_i 9=ch 10=exc
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32),
            (1, ValType::I32),
            (1, ValType::I64),
            (1, ValType::I64),
            (1, ValType::I32),
            (1, ValType::I32),
            (1, ValType::I32),
            (1, ValType::I32),
            (1, ValType::I32),
        ]);
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // radix < 2 || radix > 36 → 抛出（异常路径直接 Return 0）
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(2));
        f.instruction(&I64LtS);
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(36));
        f.instruction(&I64GtS);
        f.instruction(&I32Or);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc_full(
            &mut f,
            10,
            "The radix out of range.",
            "IllegalArgumentException",
            Some(ValType::I32),
            false,
            0,
        );
        f.instruction(&End);
        // buf_pos = 23（从高地址向左写）
        f.instruction(&I32Const(23));
        f.instruction(&LocalSet(2));
        // 零值特判
        f.instruction(&LocalGet(0));
        f.instruction(&I64Eqz);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&I32Const(23));
        f.instruction(&I32Const(48)); // '0'
        f.instruction(&I32Store8(mem(0, 0)));
        f.instruction(&I32Const(22));
        f.instruction(&LocalSet(2));
        f.instruction(&Else);
        {
            if unsigned {
                f.instruction(&LocalGet(0));
                f.instruction(&LocalSet(4));
            } else {
                f.instruction(&LocalGet(0));
                f.instruction(&I64Const(0));
                f.instruction(&I64LtS);
                f.instruction(&LocalSet(3));
                f.instruction(&LocalGet(3));
                f.instruction(&If(BlockType::Result(ValType::I64)));
                f.instruction(&I64Const(0));
                f.instruction(&LocalGet(0));
                f.instruction(&I64Sub);
                f.instruction(&Else);
                f.instruction(&LocalGet(0));
                f.instruction(&End);
                f.instruction(&LocalSet(4));
            }
            f.instruction(&Block(BlockType::Empty));
            f.instruction(&Loop(BlockType::Empty));
            {
                f.instruction(&LocalGet(4));
                f.instruction(&I64Eqz);
                f.instruction(&BrIf(1));
                // digit = abs % radix；abs /= radix（无符号语义）
                f.instruction(&LocalGet(4));
                f.instruction(&LocalGet(1));
                f.instruction(&I64RemU);
                f.instruction(&LocalSet(5));
                f.instruction(&LocalGet(4));
                f.instruction(&LocalGet(1));
                f.instruction(&I64DivU);
                f.instruction(&LocalSet(4));
                // ch = digit < 10 ? '0'+digit : 'a'+(digit-10)
                f.instruction(&LocalGet(5));
                f.instruction(&I64Const(10));
                f.instruction(&I64LtS);
                f.instruction(&If(BlockType::Result(ValType::I32)));
                f.instruction(&LocalGet(5));
                f.instruction(&I32WrapI64);
                f.instruction(&I32Const(48));
                f.instruction(&I32Add);
                f.instruction(&Else);
                f.instruction(&LocalGet(5));
                f.instruction(&I32WrapI64);
                f.instruction(&I32Const(87)); // 'a' - 10
                f.instruction(&I32Add);
                f.instruction(&End);
                f.instruction(&LocalSet(9));
                f.instruction(&LocalGet(2));
                f.instruction(&LocalGet(9));
                f.instruction(&I32Store8(mem(0, 0)));
                f.instruction(&LocalGet(2));
                f.instruction(&I32Const(1));
                f.instruction(&I32Sub);
                f.instruction(&LocalSet(2));
                f.instruction(&Br(0));
            }
            f.instruction(&End);
            f.instruction(&End);
            if !unsigned {
                f.instruction(&LocalGet(3));
                f.instruction(&If(BlockType::Empty));
                f.instruction(&LocalGet(2));
                f.instruction(&I32Const(45)); // '-'
                f.instruction(&I32Store8(mem(0, 0)));
                f.instruction(&LocalGet(2));
                f.instruction(&I32Const(1));
                f.instruction(&I32Sub);
                f.instruction(&LocalSet(2));
                f.instruction(&End);
            }
        }
        f.instruction(&End); // 零值 if
        // len = 23 - buf_pos
        f.instruction(&I32Const(23));
        f.instruction(&LocalGet(2));
        f.instruction(&I32Sub);
        f.instruction(&LocalSet(6));
        // res = __alloc(4 + len)
        f.instruction(&I32Const(4));
        f.instruction(&LocalGet(6));
        f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(7));
        f.instruction(&LocalGet(7));
        f.instruction(&LocalGet(6));
        f.instruction(&I32Store(mem(0, 2)));
        // 逐字节复制
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(8));
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            f.instruction(&LocalGet(8));
            f.instruction(&LocalGet(6));
            f.instruction(&I32GeS);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(7));
            f.instruction(&I32Const(4));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(8));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(8));
            f.instruction(&I32Add);
            f.instruction(&I32Load8U(mem(0, 0)));
            f.instruction(&I32Store8(mem(0, 0)));
            f.instruction(&LocalGet(8));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(8));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(7));
        f.instruction(&Return);
        f.instruction(&End);
        f
    }

    /// 十进制整数转字符串。`unsigned=true` 时按无符号位模式解释且不输出符号。
    fn build_rt_int_to_str(alloc_idx: u32, unsigned: bool) -> wasm_encoder::Function {
        // locals: 0=val(i64), 1=buf_pos(i32), 2=is_neg(i32), 3=abs_val(i64),
        // 4=digit(i32), 5=str_len(i32), 6=result_ptr(i32)
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), // 1: buf_pos
            (1, ValType::I32), // 2: is_neg
            (1, ValType::I64), // 3: abs_val
            (1, ValType::I32), // 4: digit
            (1, ValType::I32), // 5: str_len
            (1, ValType::I32), // 6: result_ptr
        ]);
        let mem = |offset: u64, align: u32| wasm_encoder::MemArg { offset, align, memory_index: 0 };

        // Use scratch area at address 0-23 as temp digit buffer (max 20 digits + sign)
        // buf_pos = 23 (write digits right to left)
        f.instruction(&Instruction::I32Const(23));
        f.instruction(&Instruction::LocalSet(1));

        // Handle zero case
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I64Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            f.instruction(&Instruction::I32Const(23));
            f.instruction(&Instruction::I32Const(48)); // '0'
            f.instruction(&Instruction::I32Store8(mem(0, 0)));
            f.instruction(&Instruction::I32Const(22));
            f.instruction(&Instruction::LocalSet(1));
        }
        f.instruction(&Instruction::Else);
        {
            if unsigned {
                // 无符号：abs_val = val，is_neg 保持 0
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::LocalSet(3));
            } else {
                // is_neg = val < 0
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I64Const(0));
                f.instruction(&Instruction::I64LtS);
                f.instruction(&Instruction::LocalSet(2));
                // abs_val = is_neg ? -val : val
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::If(BlockType::Result(ValType::I64)));
                f.instruction(&Instruction::I64Const(0));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I64Sub);
                f.instruction(&Instruction::Else);
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::End);
                f.instruction(&Instruction::LocalSet(3));
            }

            // while abs_val > 0: digit = abs_val % 10; buf[buf_pos] = '0' + digit; abs_val /= 10; buf_pos--
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::I64Eqz);
                f.instruction(&Instruction::BrIf(1));

                // digit = abs_val % 10
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::I64Const(10));
                f.instruction(&Instruction::I64RemU);
                f.instruction(&Instruction::I32WrapI64);
                f.instruction(&Instruction::LocalSet(4));
                // buf[buf_pos] = '0' + digit
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::LocalGet(4));
                f.instruction(&Instruction::I32Const(48));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Store8(mem(0, 0)));
                // abs_val /= 10
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::I64Const(10));
                f.instruction(&Instruction::I64DivU);
                f.instruction(&Instruction::LocalSet(3));
                // buf_pos--
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Sub);
                f.instruction(&Instruction::LocalSet(1));

                f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End); // end loop
            f.instruction(&Instruction::End); // end block

            // if is_neg: buf[buf_pos] = '-'; buf_pos--
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(45)); // '-'
            f.instruction(&Instruction::I32Store8(mem(0, 0)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::LocalSet(1));
            f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End); // end if-else (zero case)

        // str_len = 23 - buf_pos
        f.instruction(&Instruction::I32Const(23));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(5));

        // Allocate string: result_ptr = __alloc(4 + str_len)
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(6));

        // result_ptr[0] = str_len (length header)
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Store(mem(0, 2)));

        // Copy digits from scratch buf to result string
        // Simple byte-by-byte copy loop
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(4)); // reuse local 4 as loop counter
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32GeS);
            f.instruction(&Instruction::BrIf(1));

            // result_ptr[4 + i] = buf[buf_pos + 1 + i]
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Add);

            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load8U(mem(0, 0)));

            f.instruction(&Instruction::I32Store8(mem(0, 0)));

            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(4));
            f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End); // end loop
        f.instruction(&Instruction::End); // end block

        // return result_ptr
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::End);
        f
    }

    /// __bool_to_str(val: i32) -> i32 (string pointer)
    fn build_rt_bool_to_str(alloc_idx: u32) -> wasm_encoder::Function {
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), // 1: result_ptr
        ]);
        let mem = |offset: u64, align: u32| wasm_encoder::MemArg { offset, align, memory_index: 0 };

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        {
            // "true" = [4, 't', 'r', 'u', 'e']
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::Call(alloc_idx));
            f.instruction(&Instruction::LocalTee(1));
            f.instruction(&Instruction::I32Const(4)); // len
            f.instruction(&Instruction::I32Store(mem(0, 2)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(0x65757274)); // "true" in little-endian
            f.instruction(&Instruction::I32Store(mem(4, 2)));
            f.instruction(&Instruction::LocalGet(1));
        }
        f.instruction(&Instruction::Else);
        {
            // "false" = [5, 'f', 'a', 'l', 's', 'e']
            f.instruction(&Instruction::I32Const(9));
            f.instruction(&Instruction::Call(alloc_idx));
            f.instruction(&Instruction::LocalTee(1));
            f.instruction(&Instruction::I32Const(5)); // len
            f.instruction(&Instruction::I32Store(mem(0, 2)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(0x736c6166)); // "fals" in little-endian
            f.instruction(&Instruction::I32Store(mem(4, 2)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(101)); // 'e'
            f.instruction(&Instruction::I32Store8(mem(8, 0)));
            f.instruction(&Instruction::LocalGet(1));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f
    }

    /// __str_to_i64(str_ptr: i32) -> i64
    fn build_rt_str_to_i64() -> wasm_encoder::Function {
        // locals: 0=str_ptr, 1=result(i64), 2=sign(i64), 3=i(i32), 4=len(i32), 5=byte(i32)
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I64), // 1: result
            (1, ValType::I64), // 2: sign
            (1, ValType::I32), // 3: i
            (1, ValType::I32), // 4: len
            (1, ValType::I32), // 5: byte
        ]);
        let mem = |offset: u64, align: u32| wasm_encoder::MemArg { offset, align, memory_index: 0 };

        // result = 0, sign = 1, i = 0
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::LocalSet(1));
        f.instruction(&Instruction::I64Const(1));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));

        // len = str_ptr[0]
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(4));

        // Check for '-' or '+'
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32GtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load8U(mem(4, 0)));
            f.instruction(&Instruction::I32Const(45)); // '-'
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I64Const(-1));
            f.instruction(&Instruction::LocalSet(2));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::Else);
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load8U(mem(4, 0)));
            f.instruction(&Instruction::I32Const(43)); // '+'
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);

        // while i < len: result = result * 10 + (byte - '0')
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeS);
            f.instruction(&Instruction::BrIf(1));

            // byte = str_ptr[4 + i]
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load8U(mem(0, 0)));
            f.instruction(&Instruction::LocalSet(5));

            // if byte < '0' || byte > '9': break
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(48));
            f.instruction(&Instruction::I32LtU);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(57));
            f.instruction(&Instruction::I32GtU);
            f.instruction(&Instruction::I32Or);
            f.instruction(&Instruction::BrIf(1));

            // result = result * 10 + (byte - '0')
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I64Const(10));
            f.instruction(&Instruction::I64Mul);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(48));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::I64ExtendI32S);
            f.instruction(&Instruction::I64Add);
            f.instruction(&Instruction::LocalSet(1));

            // i++
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(3));

            f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End); // end loop
        f.instruction(&Instruction::End); // end block

        // return result * sign
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64Mul);
        f.instruction(&Instruction::End);
        f
    }

    /// __str_concat(ptr1: i32, ptr2: i32) -> i32
    fn build_rt_str_concat(alloc_idx: u32) -> wasm_encoder::Function {
        let mut f = wasm_encoder::Function::new(vec![(4, ValType::I32)]);
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // local 2=len1, 3=len2, 4=total_len, 5=new_ptr
        // len1 = mem[ptr1]
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(2));
        // len2 = mem[ptr2]
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(3));
        // total_len = len1 + len2
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(4));
        // new_ptr = alloc(total_len + 4)
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(5));
        // mem[new_ptr] = total_len
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        // memory.copy(new_ptr+4, ptr1+4, len1)
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
        // memory.copy(new_ptr+4+len1, ptr2+4, len2)
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
        // return new_ptr
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f
    }

    /// __str_repeat(ptr: i32, n: i32) -> i32
    ///
    /// 字符串重复（`str * n`）。字符串布局与 __str_concat 一致：`[len:i32][utf8 bytes...]`。
    /// n <= 0 时返回空串。
    fn build_rt_str_repeat(alloc_idx: u32) -> wasm_encoder::Function {
        // locals: 2=len(字节) 3=i 4=total 5=new_ptr 6=dst 7=nc(>=0 的计数)
        let mut f = wasm_encoder::Function::new(vec![(6, ValType::I32)]);
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // nc = n > 0 ? n : 0   （select: [a=n, b=0, cond=n>0]）
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32GtS);
        f.instruction(&Instruction::Select);
        f.instruction(&Instruction::LocalSet(7));
        // len = mem[ptr]
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(2));
        // total = len * nc
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::LocalSet(4));
        // new_ptr = __alloc(total + 4)
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(5));
        // mem[new_ptr] = total
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        // i = 0
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
        // block { loop { if i >= nc break; memcpy(new_ptr+4+i*len, ptr+4, len); i++ } }
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        // dst = new_ptr + 4 + i * len
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));
        // memory.copy(dst, ptr + 4, len)
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
        // i++
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        // return new_ptr
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f
    }

    /// w54c: 生成"分配 [len][bytes] 字面量字符串并 return 其指针"的指令序列。
    /// 用于 __f64_to_str 的 inf/-inf/nan 特判。`local_idx` 为可复用的 i32 临时局部。
    fn emit_float_literal_str(
        f: &mut wasm_encoder::Function,
        alloc_idx: u32,
        local_idx: u32,
        text: &[u8],
    ) {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        let len = text.len();
        // ptr = alloc(4 + len)
        f.instruction(&Instruction::I32Const((4 + len) as i32));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(local_idx));
        // [0] = len
        f.instruction(&Instruction::LocalGet(local_idx));
        f.instruction(&Instruction::I32Const(len as i32));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        // bytes at offset 4..
        for (i, b) in text.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(local_idx));
            f.instruction(&Instruction::I32Const(*b as i32));
            f.instruction(&Instruction::I32Store8(mem((4 + i) as u64, 0)));
        }
        // return ptr
        f.instruction(&Instruction::LocalGet(local_idx));
        f.instruction(&Instruction::Return);
    }

    /// __f64_to_str(val: f64) -> i32
    ///
    /// 对齐 cjc 的 `Float64.toString()` / `%f` 语义：整数部分 + "." + 6 位小数
    /// （小数部分左侧补零，如 `2.05` → `"2.050000"`；`0.5` → `"0.500000"`）。
    /// 负数整数部分为 0 时也保留符号（`-0.5` → `"-0.500000"`）。
    fn build_rt_f64_to_str(alloc_idx: u32, f64_int_str_idx: u32, str_concat_idx: u32) -> wasm_encoder::Function {
        // locals:
        //  1: is_neg (i32)   2: int_str (i32)  3: dot_str (i32)
        //  4: frac_str (i32) 5: frac_val (i64)  6: int_val (i64)
        //  7: sign_str (i32) 8: frac_buf (i32)  9: i (i32)
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), // 1: is_neg
            (1, ValType::I32), // 2: int_str
            (1, ValType::I32), // 3: dot_str
            (1, ValType::I32), // 4: frac_str
            (1, ValType::I64), // 5: frac_val
            (1, ValType::I64), // 6: int_val
            (1, ValType::I32), // 7: sign_str
            (1, ValType::I32), // 8: frac_buf
            (1, ValType::I32), // 9: i
            (1, ValType::I32), // 10: lit_ptr（inf/-inf/nan 字面量指针）
            (1, ValType::F64), // 11: int_f（整数部分的 f64 原值，避免 u64 截断）
        ]);
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };

        // ── w54c: inf / -inf / nan 特判（cjc：inf / -inf / nan）──
        // 必须先于 I64TruncF64 处理，否则 Non-Finite → 整数会触发 wasm trap。
        // nan: val != val
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            Self::emit_float_literal_str(&mut f, alloc_idx, 10, b"nan");
        }
        f.instruction(&Instruction::End);
        // +inf
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Const(f64::INFINITY));
        f.instruction(&Instruction::F64Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            Self::emit_float_literal_str(&mut f, alloc_idx, 10, b"inf");
        }
        f.instruction(&Instruction::End);
        // -inf
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Const(f64::NEG_INFINITY));
        f.instruction(&Instruction::F64Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            Self::emit_float_literal_str(&mut f, alloc_idx, 10, b"-inf");
        }
        f.instruction(&Instruction::End);

        // is_neg = 符号位（-0.0 也应为负 → "-0.000000"）
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I64ReinterpretF64);
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64LtS);
        f.instruction(&Instruction::LocalSet(1));

        // int_f = trunc(abs(val))（保留 f64 原值：1e20 等超过 u64 的值需按真实
        // 十进制展开打印，cjc 输出 100000000000000000000.000000）
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Abs);
        f.instruction(&Instruction::F64Trunc);
        f.instruction(&Instruction::LocalSet(11));

        // frac_val = round((abs(val) - trunc(abs(val))) * 1e6) as u64
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Abs);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Abs);
        f.instruction(&Instruction::F64Trunc);
        f.instruction(&Instruction::F64Sub);
        f.instruction(&Instruction::F64Const(1000000.0));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::F64Nearest);
        f.instruction(&Instruction::I64TruncSatF64U);
        f.instruction(&Instruction::LocalSet(5));

        // 进位：舍入到 1000000 时整数部分 +1（如 0.9999999 → 1.000000）
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I64Const(1000000));
        f.instruction(&Instruction::I64GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I64Const(1000000));
        f.instruction(&Instruction::I64Sub);
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::F64Const(1.0));
        f.instruction(&Instruction::F64Add);
        f.instruction(&Instruction::LocalSet(11));
        f.instruction(&Instruction::End);

        // int_str = __f64_int_str(int_f) —— 任意位宽十进制展开
        // （cjc 对 1e20 打印 100000000000000000000.000000，不能用 u64 截断）
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(f64_int_str_idx));
        f.instruction(&Instruction::LocalSet(2));

        // sign_str = alloc(5)：len = is_neg ? 1 : 0，负数时首字节 '-'
        f.instruction(&Instruction::I32Const(5));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(45)); // '-'
        f.instruction(&Instruction::I32Store8(mem(4, 0)));
        f.instruction(&Instruction::End);

        // dot_str = alloc(5)：len=1，byte='.'
        f.instruction(&Instruction::I32Const(5));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(46)); // '.'
        f.instruction(&Instruction::I32Store8(mem(4, 0)));

        // frac_buf = alloc(10)：len=6，6 位小数从右向左写入（左侧补 '0'）
        f.instruction(&Instruction::I32Const(10));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(6));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::I32Const(5));
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        // addr = frac_buf + 4 + i
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        // byte = '0' + (frac_val % 10)
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I64Const(10));
        f.instruction(&Instruction::I64RemU);
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::I32Const(48)); // '0'
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store8(mem(0, 0)));
        // frac_val /= 10
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I64Const(10));
        f.instruction(&Instruction::I64DivU);
        f.instruction(&Instruction::LocalSet(5));
        // if i == 0 break; i--
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalSet(4));

        // result = concat(sign_str, int_str, dot_str, frac_str)
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(str_concat_idx));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::Call(str_concat_idx));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::Call(str_concat_idx));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f
    }

    /// now() -> i64: call clock_time_get(0, 1, scratch), return i64 from scratch
    fn build_rt_now() -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&Instruction::I32Const(0));           // clock_id = realtime
        f.instruction(&Instruction::I64Const(1));           // precision = 1ns
        f.instruction(&Instruction::I32Const(WASI_SCRATCH)); // output buffer
        f.instruction(&Instruction::Call(IDX_CLOCK_TIME_GET));
        f.instruction(&Instruction::Drop);                  // drop errno
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I64Load(mem(0, 3)));
        f.instruction(&Instruction::End);
        f
    }

    /// randomInt64() -> i64: call random_get(scratch, 8), return i64 from scratch
    fn build_rt_random_int64() -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Const(8));
        f.instruction(&Instruction::Call(IDX_RANDOM_GET));
        f.instruction(&Instruction::Drop);
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I64Load(mem(0, 3)));
        f.instruction(&Instruction::End);
        f
    }

    /// randomFloat64() -> f64: randomInt64 as u64 / MAX_U64 (simplified)
    fn build_rt_random_float64() -> wasm_encoder::Function {        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Const(8));
        f.instruction(&Instruction::Call(IDX_RANDOM_GET));
        f.instruction(&Instruction::Drop);
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I64Load(mem(0, 3)));
        // Mask to positive (clear sign bit) then convert to f64 / MAX_I64
        f.instruction(&Instruction::I64Const(0x7FFFFFFFFFFFFFFF));
        f.instruction(&Instruction::I64And);
        f.instruction(&Instruction::F64ConvertI64U);
        f.instruction(&Instruction::F64Const(9223372036854775807.0)); // MAX_I63
        f.instruction(&Instruction::F64Div);
        f.instruction(&Instruction::End);
        f
    }

    /// w168a: `__random_new(seed: i64) -> i32` —— std.random.Random(seed) 的
    /// MT19937-64 状态块。布局：[mti: i64 @0][mt[0..312): i64 @8..2504]，
    /// 共 2504B（分配 2520B 对齐余量）。初始化对齐 cjc（标准 init_genrand64）：
    ///   mt[0] = seed
    ///   mt[i] = 6364136223846793005 * (mt[i-1] ^ (mt[i-1] >> 62)) + i  (1<=i<312)
    ///   mti = 312（首次 next 触发 twist）
    fn build_rt_random_new(alloc_idx: u32) -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // locals: 1=p(i32) 2=i(i32) 3=prev(i64)
        let mut f = wasm_encoder::Function::new(vec![
            (2, ValType::I32),
            (1, ValType::I64),
        ]);
        // p = __alloc(2520)
        f.instruction(&Instruction::I32Const(2520));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(1));
        // mt[0] = seed
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I64Store(mem(8, 3)));
        // prev = seed; i = 1
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(2));
        // block { loop { if i>=312 break; prev=MULT*(prev^(prev>>62))+i;
        //               mt[i]=prev; i++; } }
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(312));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        // prev = 6364136223846793005 * (prev ^ (prev >> 62)) + i
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64Const(62));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::I64Const(6364136223846793005));
        f.instruction(&Instruction::I64Mul);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64ExtendI32U);
        f.instruction(&Instruction::I64Add);
        f.instruction(&Instruction::LocalSet(3));
        // mt[i] = prev  (p + 8 + i*8)
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64Store(mem(8, 3)));
        // i++
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // loop
        f.instruction(&Instruction::End); // block
        // mti = 312
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(312));
        f.instruction(&Instruction::I64Store(mem(0, 3)));
        // w175a：gaussian 缓存标志清零（have@2504，cache@2512；块大小 2520 足够）
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64Store(mem(2504, 3)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::End);
        f
    }

    /// w168a: `__random_next(ptr: i32) -> i64` —— 标准 MT19937-64 genrand64_int64：
    ///   mti>=312 时 twist（312 轮，MF/MT），随后取 mt[mti++] 并做 temper。
    fn build_rt_random_next() -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // locals: 1=mti(i64) 2=y(i64) 3=x(i64) 4=xa(i64)
        //         5=i(i32) 6=j(i32) 7=k(i32) 8=tmp(i32)
        let mut f = wasm_encoder::Function::new(vec![
            (4, ValType::I64),
            (4, ValType::I32),
        ]);
        // mti = load(p)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I64Load(mem(0, 3)));
        f.instruction(&Instruction::LocalSet(1));
        // if mti >= 312 { twist; mti = 0 }
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(312));
        f.instruction(&Instruction::I64GeU);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        // i = 0
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        // if i >= 312 break
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(312));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        // j = i + 1; if j == 312 { j = 0 }
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(312));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::End);
        // x = (mt[i] & UPPER) | (mt[j] & LOWER)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I64Load(mem(8, 3)));
        f.instruction(&Instruction::I64Const(0xFFFFFFFF80000000u64 as i64));
        f.instruction(&Instruction::I64And);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I64Load(mem(8, 3)));
        f.instruction(&Instruction::I64Const(0x7FFFFFFFu64 as i64));
        f.instruction(&Instruction::I64And);
        f.instruction(&Instruction::I64Or);
        f.instruction(&Instruction::LocalSet(3));
        // xa = x >> 1
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64Const(1));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::LocalSet(4));
        // if (x & 1) != 0 { xa ^= MATRIX }
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64Const(1));
        f.instruction(&Instruction::I64And);
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64Ne);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I64Const(0xB5026F5AA96619E9u64 as i64));
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::End);
        // k = i + 156; if k >= 312 { k -= 312 }
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(156));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(312));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(312));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::End);
        // mt[i] = mt[k] ^ xa
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I64Load(mem(8, 3)));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::I64Store(mem(8, 3)));
        // i++
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // loop
        f.instruction(&Instruction::End); // block
        // mti = 0（同时写回内存与局部）
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64Store(mem(0, 3)));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::LocalSet(1));
        f.instruction(&Instruction::End); // if mti>=312
        // y = mt[mti]  (p + 8 + mti*8)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I64Load(mem(8, 3)));
        f.instruction(&Instruction::LocalSet(2));
        // mti++; store back
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(1));
        f.instruction(&Instruction::I64Add);
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I64Store(mem(0, 3)));
        // y ^= (y >> 29) & 0x5555555555555555
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64Const(29));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::I64Const(0x5555555555555555u64 as i64));
        f.instruction(&Instruction::I64And);
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::LocalSet(2));
        // y ^= (y << 17) & 0x71D67FFFEDA60000
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64Const(17));
        f.instruction(&Instruction::I64Shl);
        f.instruction(&Instruction::I64Const(0x71D67FFFEDA60000u64 as i64));
        f.instruction(&Instruction::I64And);
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::LocalSet(2));
        // y ^= (y << 37) & 0xFFF7EEE000000000
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64Const(37));
        f.instruction(&Instruction::I64Shl);
        f.instruction(&Instruction::I64Const(0xFFF7EEE000000000u64 as i64));
        f.instruction(&Instruction::I64And);
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::LocalSet(2));
        // y ^= y >> 43
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64Const(43));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::End);
        f
    }

    /// w169a: `__random_next_upper(ptr: i32, upper: i64, mask: i64, signbit: i64) -> i64`
    /// —— cjc 1.0.5 带 upper 实参的 Random 方法逐值口径（1200+ 行实测拟合）：
    ///   无符号：v = nextBits(bits)（temper 值低位截断，mask 见调用点）；
    ///           返回 v % upper（**无** rejection 阈值——新版 stdlib 源码中的
    ///           threshold 公式在 1.0.5 并未生效）。
    ///   有符号：v 符号位（signbit）为 1 时重新抽取；否则返回 v % upper。
    ///   upper == 0/非正（有符号）→ IllegalArgumentException
    ///   "Upper must be positive, got: N."（w175a：校验先于抽取，不消耗 MT 状态）。
    fn build_rt_random_next_upper(&self, next_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        // params: 0=ptr(i32) 1=upper(i64) 2=mask(i64) 3=signbit(i64)
        // locals: 4=v(i64) 5=msg(i32) 6=exc(i32)
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I64),
            (2, ValType::I32),
        ]);
        // 合法性：signbit != 0（有符号）时拒绝 upper <= 0；无符号时拒绝 upper == 0。
        f.instruction(&LocalGet(3));
        f.instruction(&I64Eqz);
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(0));
        f.instruction(&I64LeS);
        f.instruction(&Else);
        f.instruction(&LocalGet(1));
        f.instruction(&I64Eqz);
        f.instruction(&End);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            let i64s = self.func_indices.get(RT_I64_TO_STR).copied().unwrap_or(0);
            let concat = self.func_indices.get(RT_STR_CONCAT).copied().unwrap_or(0);
            let prefix = self
                .string_addresses
                .get("Upper must be positive, got: ")
                .copied()
                .unwrap_or(0) as i32;
            let dot = self.string_addresses.get(".").copied().unwrap_or(0) as i32;
            // msg = "Upper must be positive, got: " + str(upper) + "."
            f.instruction(&I32Const(prefix));
            f.instruction(&LocalGet(1));
            f.instruction(&Call(i64s));
            f.instruction(&Call(concat));
            f.instruction(&I32Const(dot));
            f.instruction(&Call(concat));
            f.instruction(&LocalSet(5));
            self.emit_raise_exc_msg_local(
                &mut f,
                6,
                5,
                "IllegalArgumentException",
                Some(ValType::I64),
            );
        }
        f.instruction(&End);
        // block (result i64) { loop { ... } }
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        // v = next(ptr) & mask
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(next_idx));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64And);
        f.instruction(&Instruction::LocalSet(4));
        // if (v & signbit) != 0 { continue }
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64And);
        f.instruction(&Instruction::I64Eqz);
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::BrIf(0));
        // return v % upper（无符号取模）
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64RemU);
        f.instruction(&Instruction::Br(1));
        f.instruction(&Instruction::End); // loop
        f.instruction(&Instruction::I64Const(0)); // unreachable
        f.instruction(&Instruction::End); // block
        f.instruction(&Instruction::End); // function
        f
    }

    /// w175a: `__random_next_bits(ptr: i32, bits: i64) -> i64`
    /// —— Random.nextBits(bits: UInt64)（cjc 1.0.5 实测）：返回 next(ptr) 的
    /// 低 bits 位（bits==64 为完整 u64）；bits==0 / bits>64 抛
    /// IllegalArgumentException，且校验先于抽取（不消耗 MT 状态）。
    fn build_rt_random_next_bits(&self, next_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        // params: 0=ptr(i32) 1=bits(i64)
        // locals: 2=v(i64) 3=msg(i32) 4=exc(i32)
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I64),
            (2, ValType::I32),
        ]);
        let i64s = self.func_indices.get(RT_I64_TO_STR).copied().unwrap_or(0);
        let concat = self.func_indices.get(RT_STR_CONCAT).copied().unwrap_or(0);
        let msg_zero = self.string_addresses.get("Bits cannot be 0.").copied().unwrap_or(0) as i32;
        let msg_gt = self
            .string_addresses
            .get("Bits must be less than or equal to 64.")
            .copied()
            .unwrap_or(0) as i32;
        // bits == 0 → IAE "Bits cannot be 0."
        f.instruction(&LocalGet(1));
        f.instruction(&I64Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(msg_zero));
        f.instruction(&LocalSet(3));
        self.emit_raise_exc_msg_local(&mut f, 4, 3, "IllegalArgumentException", Some(ValType::I64));
        f.instruction(&End);
        // bits > 64（无符号比较）→ IAE "Bits must be less than or equal to 64."
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(64));
        f.instruction(&I64GtU);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(msg_gt));
        f.instruction(&LocalSet(3));
        self.emit_raise_exc_msg_local(&mut f, 4, 3, "IllegalArgumentException", Some(ValType::I64));
        f.instruction(&End);
        // mask = 0xFFFF... >> (64 - bits)；v = next(ptr) & mask
        f.instruction(&LocalGet(0));
        f.instruction(&Call(next_idx));
        f.instruction(&I64Const(-1));
        f.instruction(&I64Const(64));
        f.instruction(&LocalGet(1));
        f.instruction(&I64Sub);
        f.instruction(&I64ShrU);
        f.instruction(&I64And);
        f.instruction(&LocalSet(2));
        f.instruction(&LocalGet(2));
        f.instruction(&End);
        f
    }

    /// w175a: `__random_gauss(ptr: i32, mean: f64, sigma: f64) -> f64`
    /// —— Random.nextGaussianFloat*（cjc 1.0.5 Box-Muller，逐值反解）：
    ///   首次：u1,u2 = nextBits(53)/2^53；mag = sqrt(-2*ln u1)；
    ///         返回 mean + sigma*mag*sin(2πu2)，缓存 mag*cos(2πu2)
    ///         （状态块 have@2504, cache@2512）。
    ///   之后：取缓存值（按本次 mean/sigma 变换）并清标志。
    fn build_rt_random_gauss(
        &self,
        next_idx: u32,
        sin_idx: u32,
        cos_idx: u32,
        log_idx: u32,
    ) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // params: 0=ptr(i32) 1=mean(f64) 2=sigma(f64)
        // locals: 3=u1 4=u2 5=mag 6=ang 7=z0 8=z1（均 f64）
        let mut f = wasm_encoder::Function::new(vec![(6, ValType::F64)]);
        // if have@2504 != 0 { 取缓存 }
        f.instruction(&LocalGet(0));
        f.instruction(&I64Load(mem(2504, 3)));
        f.instruction(&I64Eqz);
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::F64)));
        // 清标志
        f.instruction(&LocalGet(0));
        f.instruction(&I64Const(0));
        f.instruction(&I64Store(mem(2504, 3)));
        // mean + sigma * cache
        f.instruction(&LocalGet(1));
        f.instruction(&LocalGet(2));
        f.instruction(&LocalGet(0));
        f.instruction(&F64Load(mem(2512, 3)));
        f.instruction(&F64Mul);
        f.instruction(&F64Add);
        f.instruction(&Else);
        // u1 = (next & (2^53-1)) / 2^53
        f.instruction(&LocalGet(0));
        f.instruction(&Call(next_idx));
        f.instruction(&I64Const(0x001F_FFFF_FFFF_FFFF));
        f.instruction(&I64And);
        f.instruction(&F64ConvertI64U);
        f.instruction(&F64Const(9007199254740992.0)); // 2^53
        f.instruction(&F64Div);
        f.instruction(&LocalSet(3));
        // u2 = ...
        f.instruction(&LocalGet(0));
        f.instruction(&Call(next_idx));
        f.instruction(&I64Const(0x001F_FFFF_FFFF_FFFF));
        f.instruction(&I64And);
        f.instruction(&F64ConvertI64U);
        f.instruction(&F64Const(9007199254740992.0));
        f.instruction(&F64Div);
        f.instruction(&LocalSet(4));
        // mag = sqrt(-2 * ln u1)
        f.instruction(&LocalGet(3));
        f.instruction(&Call(log_idx));
        f.instruction(&F64Const(-2.0));
        f.instruction(&F64Mul);
        f.instruction(&F64Sqrt);
        f.instruction(&LocalSet(5));
        // ang = 2π u2
        f.instruction(&LocalGet(4));
        f.instruction(&F64Const(std::f64::consts::TAU));
        f.instruction(&F64Mul);
        f.instruction(&LocalSet(6));
        // z0 = mag*sin(ang)；z1 = mag*cos(ang)
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(6));
        f.instruction(&Call(sin_idx));
        f.instruction(&F64Mul);
        f.instruction(&LocalSet(7));
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(6));
        f.instruction(&Call(cos_idx));
        f.instruction(&F64Mul);
        f.instruction(&LocalSet(8));
        // cache z1，标志置 1
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(8));
        f.instruction(&F64Store(mem(2512, 3)));
        f.instruction(&LocalGet(0));
        f.instruction(&I64Const(1));
        f.instruction(&I64Store(mem(2504, 3)));
        // mean + sigma * z0
        f.instruction(&LocalGet(1));
        f.instruction(&LocalGet(2));
        f.instruction(&LocalGet(7));
        f.instruction(&F64Mul);
        f.instruction(&F64Add);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w168a: `__pow_i64_wrap(base: i64, exp: i64) -> i64` —— @OverflowWrapping
    /// 下的整数幂：平方-乘循环，i64 乘法天然按模 2^64 回绕。exp 按无符号处理
    /// （cjc `Int64 ** UInt64` 的指数位型）。
    fn build_rt_pow_i64_wrap() -> wasm_encoder::Function {
        // locals: 2=res 3=base 4=exp
        let mut f = wasm_encoder::Function::new(vec![(3, ValType::I64)]);
        // res = 1; base = a; exp = b
        f.instruction(&Instruction::I64Const(1));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        // if exp == 0 break
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I64Eqz);
        f.instruction(&Instruction::BrIf(1));
        // if (exp & 1) != 0 { res = res * base }
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I64Const(1));
        f.instruction(&Instruction::I64And);
        f.instruction(&Instruction::I64Eqz);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Else);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64Mul);
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::End);
        // base = base * base
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64Mul);
        f.instruction(&Instruction::LocalSet(3));
        // exp >>= 1（逻辑右移，按无符号指数位型）
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I64Const(1));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::End);
        f
    }

    /// __str_contains(str: i32, sub: i32) -> i32 (0/1)
    /// Inline substring search — returns 1 if `sub` appears anywhere in `str`.
    fn build_rt_str_contains() -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // locals: 0=str, 1=sub, 2=str_len, 3=sub_len, 4=i, 5=j, 6=matched
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32),
        ]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(3));
        // sub_len == 0 → return 1
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // i = 0
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        {
            // if i > str_len - sub_len → not found
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::I32GtS);
            f.instruction(&Instruction::BrIf(1));
            // matched = 1; j = 0
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(6));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::I32GeU);
                f.instruction(&Instruction::BrIf(1));
                // str[4+i+j] vs sub[4+j]
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Const(4));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalGet(4));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Load8U(mem(0, 0)));
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Const(4));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Load8U(mem(0, 0)));
                f.instruction(&Instruction::I32Ne);
                f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::LocalSet(6));
                f.instruction(&Instruction::Br(2));
                f.instruction(&Instruction::End);
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalSet(5));
                f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End); // loop
            f.instruction(&Instruction::End); // block
            // if matched → return 1
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);
            // i++
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(4));
            f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End); // loop
        f.instruction(&Instruction::End); // block
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::End);
        f
    }

    /// __str_starts_with(str: i32, prefix: i32) -> i32 (0/1)
    fn build_rt_str_starts_with() -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // locals: 0=str, 1=prefix, 2=str_len, 3=pre_len, 4=i
        let mut f = wasm_encoder::Function::new(vec![(3, ValType::I32)]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(3));
        // if pre_len > str_len → return 0
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::End);
        f
    }

    /// __str_ends_with(str: i32, suffix: i32) -> i32 (0/1)
    fn build_rt_str_ends_with() -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // locals: 0=str, 1=suffix, 2=str_len, 3=suf_len, 4=i, 5=offset
        let mut f = wasm_encoder::Function::new(vec![(4, ValType::I32)]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(3));
        // if suf_len > str_len → return 0
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // offset = str_len - suf_len
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::End);
        f
    }

    /// __str_trim(str: i32) -> i32: allocates a new trimmed string
    /// `__str_trim(str: i32, mode: i32, chars: i32) -> i32`
    ///
    /// 三种裁剪语义（cjc 1.0.5 实测）：
    /// - mode 0/1/2：ASCII 空白（`trimAscii` / `trimAsciiStart` / `trimAsciiEnd`），
    ///   空白集合精确为 {0x20, 0x09, 0x0A, 0x0B, 0x0C, 0x0D}；旧实现按
    ///   `byte <= 0x20` 判定会把 0x00–0x08 / 0x0E–0x1F 误删。
    /// - mode 3/4：按 Rune 集合（`chars` 指向 `Array<Rune>`，[len i32][4 字节元素]）
    ///   裁剪前导/尾随 Rune（`trimStart(chars)` / `trimEnd(chars)`）。
    fn build_rt_str_trim(&self, alloc_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        let rune_at = self.func_indices.get(RT_STR_RUNE_AT).copied().unwrap_or(0);
        // params: 0=str, 1=mode, 2=chars
        // locals: 3=len, 4=start, 5=end, 6=new_len, 7=new_ptr, 8=copy_i,
        //         9=byte, 10=rlen, 11=clen, 12=j, 13=found, 14=k, 15=rune
        let mut f = wasm_encoder::Function::new(vec![(13, ValType::I32)]);
        // 栈顶 byte → bool：是否 ASCII 空白（{0x20,0x09,0x0A,0x0B,0x0C,0x0D}）
        let emit_is_ascii_ws = |f: &mut wasm_encoder::Function| {
            f.instruction(&I::LocalSet(9));
            f.instruction(&I::LocalGet(9));
            f.instruction(&I::I32Const(32));
            f.instruction(&I::I32Eq);
            f.instruction(&I::LocalGet(9));
            f.instruction(&I::I32Const(9));
            f.instruction(&I::I32Eq);
            f.instruction(&I::I32Or);
            f.instruction(&I::LocalGet(9));
            f.instruction(&I::I32Const(10));
            f.instruction(&I::I32GeU);
            f.instruction(&I::LocalGet(9));
            f.instruction(&I::I32Const(13));
            f.instruction(&I::I32LeU);
            f.instruction(&I::I32And);
            f.instruction(&I::I32Or);
        };
        // rune 已置于 local 15；在 chars(param 2)[0..clen(local 11)] 中查成员，
        // 结果写入 local 13(found)。
        let emit_membership = |f: &mut wasm_encoder::Function| {
            f.instruction(&I::I32Const(0));
            f.instruction(&I::LocalSet(13));
            f.instruction(&I::I32Const(0));
            f.instruction(&I::LocalSet(12));
            f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
            f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
            f.instruction(&I::LocalGet(12));
            f.instruction(&I::LocalGet(11));
            f.instruction(&I::I32GeU);
            f.instruction(&I::BrIf(1));
            f.instruction(&I::LocalGet(2));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(12));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Mul);
            f.instruction(&I::I32Add);
            f.instruction(&I::I32Load(mem(0, 2)));
            f.instruction(&I::LocalGet(15));
            f.instruction(&I::I32Eq);
            f.instruction(&I::If(wasm_encoder::BlockType::Empty));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::LocalSet(13));
            f.instruction(&I::Br(2));
            f.instruction(&I::End);
            f.instruction(&I::LocalGet(12));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalSet(12));
            f.instruction(&I::Br(0));
            f.instruction(&I::End);
            f.instruction(&I::End);
        };
        // len = str[0]
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(3));
        // start = 0; end = len
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::LocalSet(5));
        // if mode <= 2 { ASCII 空白裁剪 } else { Rune 集合裁剪 }
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32Const(2));
        f.instruction(&I::I32LeU);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        // ── ASCII 空白：前导（mode != 2）──
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32Const(2));
        f.instruction(&I::I32Ne);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32GeU);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        emit_is_ascii_ws(&mut f);
        f.instruction(&I::I32Eqz);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::End);
        // ── ASCII 空白：尾随（mode != 1）──
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Ne);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32LeU);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Sub);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        emit_is_ascii_ws(&mut f);
        f.instruction(&I::I32Eqz);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Sub);
        f.instruction(&I::LocalSet(5));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::Else);
        // ── Rune 集合裁剪 ──
        // clen = chars == 0 ? 0 : chars[0]（0 表示空 Rune 集合）
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Eqz);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::Else);
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::End);
        f.instruction(&I::LocalSet(11));
        // if mode == 3 { 前导 } else { 尾随 }
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32Const(3));
        f.instruction(&I::I32Eq);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        // ── 前导 Rune 扫描 ──
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32GeU);
        f.instruction(&I::BrIf(1));
        // lead = str[4+start]
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::LocalSet(9));
        // rlen = lead<0x80 ? 1 : lead<0xE0 ? 2 : lead<0xF0 ? 3 : 4
        f.instruction(&I::LocalGet(9));
        f.instruction(&I::I32Const(0x80));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::Else);
        f.instruction(&I::LocalGet(9));
        f.instruction(&I::I32Const(0xE0));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I::I32Const(2));
        f.instruction(&I::Else);
        f.instruction(&I::LocalGet(9));
        f.instruction(&I::I32Const(0xF0));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I::I32Const(3));
        f.instruction(&I::Else);
        f.instruction(&I::I32Const(4));
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::LocalSet(10));
        // rune = rune_at(str, (i64) start)
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I64ExtendI32U);
        f.instruction(&I::Call(rune_at));
        f.instruction(&I::LocalSet(15));
        emit_membership(&mut f);
        f.instruction(&I::LocalGet(13));
        f.instruction(&I::I32Eqz);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::LocalGet(10));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::Else);
        // ── 尾随 Rune 扫描 ──
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32LeU);
        f.instruction(&I::BrIf(1));
        // k = end - 1
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Sub);
        f.instruction(&I::LocalSet(14));
        // 回退到该 Rune 的首字节（非续接字节 0b10xxxxxx）
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(14));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32LeU);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(14));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::I32Const(0xC0));
        f.instruction(&I::I32And);
        f.instruction(&I::I32Const(0x80));
        f.instruction(&I::I32Eq);
        f.instruction(&I::I32Eqz);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::LocalGet(14));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Sub);
        f.instruction(&I::LocalSet(14));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        // rune = rune_at(str, (i64) k)
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::LocalGet(14));
        f.instruction(&I::I64ExtendI32U);
        f.instruction(&I::Call(rune_at));
        f.instruction(&I::LocalSet(15));
        emit_membership(&mut f);
        f.instruction(&I::LocalGet(13));
        f.instruction(&I::I32Eqz);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::LocalGet(14));
        f.instruction(&I::LocalSet(5));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::End);
        // new_len = end - start
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Sub);
        f.instruction(&I::LocalSet(6));
        // allocate 4 + new_len
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::Call(alloc_idx));
        f.instruction(&I::LocalSet(7));
        // write length
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::I32Store(mem(0, 2)));
        // copy bytes
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(8));
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(8));
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::I32GeU);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(8));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(8));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::I32Store8(mem(0, 0)));
        f.instruction(&I::LocalGet(8));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(8));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        // return new_ptr
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::End);
        f
    }
    /// __str_to_array(str_ptr: i32) -> i32: string → Array<UInt8>（4 字节元素槽，
    /// 与 cjc `toArray(): Array<UInt8>` 签名及 ArrayGet/ArraySet 的 UInt8 步长一致）
    fn build_rt_str_to_array(alloc_idx: u32) -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // locals: 0=str_ptr, 1=len, 2=arr_ptr, 3=i
        let mut f = wasm_encoder::Function::new(vec![(3, ValType::I32)]);
        // len = load i32 at str_ptr
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(1));
        // arr_ptr = alloc(4 + len * 4)
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(2));
        // arr_ptr[0] = len (store size)
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        // i = 0
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
        // loop: while i < len
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        // arr_ptr + 4 + i*4 = (u8)byte at str_ptr + 4 + i
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Add);
        // load byte from str_ptr + 4 + i
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        // i++
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // end loop
        f.instruction(&Instruction::End); // end block
        // return arr_ptr
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::End);
        f
    }

    /// __str_index_of(haystack: i32, needle: i32, from_index: i64) -> i32
    ///
    /// w51a: 与 cjc 对齐返回 `Option<Int64>` 盒指针：
    ///   命中 → `[tag=1:i32 @0][offset:i64 @4]`（offset 为 UTF-8 字节偏移）
    ///   未命中 → `[tag=0:i32 @0]`（仅 4 字节）
    /// 语义同 cjc String.indexOf：
    ///   - from_index < 0 视为 0；
    ///   - from_index > haystack.size → None；
    ///   - needle 为空 → Some(max(from_index,0))；
    ///   - 否则自 from_index 起按字节扫描首个匹配。
    fn build_rt_str_index_of(alloc_idx: u32) -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // locals: 0=haystack, 1=needle, 2=from(i64),
        //         3=h_len, 4=n_len, 5=i, 6=j, 7=match_flag, 8=opt_ptr, 9=from_i32
        let mut f = wasm_encoder::Function::new(vec![(7, ValType::I32)]);
        // h_len = haystack[0]
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(3));
        // n_len = needle[0]
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(4));
        // if from > (i64)h_len → None（from 为负时按 0 处理，见下）
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::I64GtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // from_i32 = max(from, 0) as i32
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64LtS);
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Else);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalSet(9));
        // if n_len == 0 → Some(from_i32)
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::I64Store(mem(4, 3)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // if n_len > h_len → None
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // i = from_i32
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalSet(5));
        // outer loop: while i <= h_len - n_len
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32GtS); // if i > h_len - n_len, break
        f.instruction(&Instruction::BrIf(1));
        // match_flag = 1
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(7));
        // j = 0
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(6));
        // inner loop: while j < n_len
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        // compare haystack[4 + i + j] vs needle[4 + j]
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        // mismatch: match_flag = 0, break inner
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Br(2)); // break inner loop
        f.instruction(&Instruction::End);
        // j++
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // end inner loop
        f.instruction(&Instruction::End); // end inner block
        // if match_flag → Some(i)
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::I64Store(mem(4, 3)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // i++
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // end outer loop
        f.instruction(&Instruction::End); // end outer block
        // not found → None
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::End);
        f
    }

    /// __str_index_of_byte(haystack: i32, byte: i32, from_index: i64) -> i32
    ///
    /// w52b: `String.indexOf(b: UInt8[, fromIndex])` 的运行时助手。
    /// 按字节（UTF-8）扫描 haystack，返回 Option<Int64> 盒指针：
    ///   命中 → `[tag=1:i32 @0][offset:i64 @4]`；未命中 → `[tag=0:i32 @0]`。
    /// 语义：from < 0 视为 0；from > size → None；否则自 max(from,0) 起找首个等于 byte 的字节。
    fn build_rt_str_index_of_byte(alloc_idx: u32) -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // locals: 0=haystack 1=byte 2=from(i64) 3=h_len 4=i 5=opt 6=from_i32
        let mut f = wasm_encoder::Function::new(vec![(4, ValType::I32)]);
        // h_len = haystack[0]
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(3));
        // if from > (i64)h_len → None
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::I64GtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // from_i32 = max(from, 0) as i32
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64LtS);
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Else);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalSet(6));
        // i = from_i32
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalSet(4));
        // loop: while i < h_len
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1)); // i >= h_len → break
        // if haystack[4+i] == byte → Some(i)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::I64Store(mem(4, 3)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // i++
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // end loop
        f.instruction(&Instruction::End); // end block
        // not found → None
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::End);
        f
    }

    /// __str_last_index_of(haystack: i32, needle: i32, from_index: i64) -> i32
    ///
    /// w52b: `String.lastIndexOf(str[, fromIndex])` 的运行时助手，返回 Option<Int64> 盒指针。
    /// 按 cjc 1.0.5 实测语义：在 suffix `this[max(from,0)..]` 内查找**最右**出现
    /// （即匹配起点 ≥ max(from,0)）；from > size → None；空 needle → Some(size)。
    fn build_rt_str_last_index_of(alloc_idx: u32) -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // locals: 0=hay 1=needle 2=from(i64) 3=h_len 4=n_len 5=i 6=j 7=flag 8=opt 9=from_i32
        let mut f = wasm_encoder::Function::new(vec![(7, ValType::I32)]);
        // h_len = hay[0]
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(3));
        // n_len = needle[0]
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(4));
        // if from > (i64)h_len → None
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::I64GtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // from_i32 = max(from, 0)
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64LtS);
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Else);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalSet(9));
        // if n_len == 0 → Some(h_len)
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::I64Store(mem(4, 3)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // if n_len > h_len → None
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // i = h_len - n_len
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(5));
        // outer loop: while i >= from_i32 (signed)
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32LtS);
        f.instruction(&Instruction::BrIf(1)); // i < from_i32 → break
        // flag = 1
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(7));
        // j = 0
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(6));
        // inner loop: while j < n_len
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1)); // j >= n_len → break inner（整段匹配）
        // compare hay[4+i+j] vs needle[4+j]
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        // mismatch：flag = 0，跳出内层
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);
        // j++
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // end inner loop
        f.instruction(&Instruction::End); // end inner block
        // if flag → Some(i)
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::I64Store(mem(4, 3)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // i--
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // end outer loop
        f.instruction(&Instruction::End); // end outer block
        // not found → None
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::End);
        f
    }

    /// __str_last_index_of_byte(haystack: i32, byte: i32, from_index: i64) -> i32
    ///
    /// w52b: `String.lastIndexOf(b: UInt8[, fromIndex])` 的运行时助手。
    /// 语义：在 suffix `this[max(from,0)..]` 内查找**最右**等于 byte 的字节。
    fn build_rt_str_last_index_of_byte(alloc_idx: u32) -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // locals: 0=hay 1=byte 2=from(i64) 3=h_len 4=i 5=opt 6=from_i32
        let mut f = wasm_encoder::Function::new(vec![(4, ValType::I32)]);
        // h_len = hay[0]
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(3));
        // if from > (i64)h_len → None
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::I64GtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // from_i32 = max(from, 0)
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64LtS);
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Else);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalSet(6));
        // i = h_len - 1
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(4));
        // loop: while i >= from_i32 (signed)
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32LtS);
        f.instruction(&Instruction::BrIf(1)); // i < from_i32 → break
        // if hay[4+i] == byte → Some(i)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::I64Store(mem(4, 3)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        // i--
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // end loop
        f.instruction(&Instruction::End); // end block
        // not found → None
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::End);
        f
    }

    /// __str_replace(str: i32, old: i32, new: i32) -> i32
    ///
    /// 替换**全部**非重叠匹配（与 cjc / Rust `str::replace` 语义一致）：
    /// - 左到右扫描，匹配后跳过整段 old（重叠不重复替换：`"aaaa".replace("aa","b")=="bb"`）
    /// - `old` 为空时，在每个 UTF-8 字符边界（含首尾）插入 new：`"abc".replace("","-")=="-a-b-c-"`
    /// - `old` 非空但无匹配时原样返回 str
    ///
    /// 字符串布局：`[len:i32 @0][utf8 bytes @4]`。
    /// 两遍扫描：先计数得到 result_len，再分配、逐段（MemoryCopy）填充。
    ///
    /// locals: 0=str 1=old 2=new
    ///         3=str_len 4=old_len 5=new_len 6=count 7=pos
    ///         8=result_len 9=result_ptr 10=j 11=matched
    ///         12=src 13=dst 14=seg
    fn build_rt_str_replace(alloc_idx: u32) -> wasm_encoder::Function {
        let mem = |offset: u64, align: u32| MemArg { offset, align, memory_index: 0 };
        // 额外局部变量 3..=14（共 12 个 i32）
        let mut f = wasm_encoder::Function::new(vec![(12, ValType::I32)]);
        // str_len / old_len / new_len
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(5));

        // ── 特例：old 为空 → 在每个 UTF-8 字符边界（含首尾）插入 new ──
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            // 计数字符数 nc（char start：首字节 (b & 0xC0) != 0x80）——复用 count=6
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(6)); // nc = 0
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(12)); // i = 0
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));
            // if (str[4+i] & 0xC0) != 0x80 { nc++ }
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load8U(mem(0, 0)));
            f.instruction(&Instruction::I32Const(0xC0));
            f.instruction(&Instruction::I32And);
            f.instruction(&Instruction::I32Const(0x80));
            f.instruction(&Instruction::I32Ne);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalSet(6));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(12));
            f.instruction(&Instruction::Br(0));
            f.instruction(&Instruction::End); // loop
            f.instruction(&Instruction::End); // block
            // result_len = str_len + new_len * (nc + 1)
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Mul);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(8));
            // result_ptr = alloc(4 + result_len); store len
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::Call(alloc_idx));
            f.instruction(&Instruction::LocalSet(9));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::I32Store(mem(0, 2)));
            // dst = 0 (13)，i = 0（复用 src=12 作 i）
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(13));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(12));
            // 起始插入 new
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(13));
            // while i < str_len: { 复制一个完整字符；再插入 new }
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));
            // 复制首字节 str[4+i] → result[4+dst]
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load8U(mem(0, 0)));
            f.instruction(&Instruction::I32Store8(mem(0, 0)));
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(13));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(12));
            // 复制后续续字节（(str[4+i] & 0xC0) == 0x80）
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));
            // 非续字节 → 结束内层
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load8U(mem(0, 0)));
            f.instruction(&Instruction::I32Const(0xC0));
            f.instruction(&Instruction::I32And);
            f.instruction(&Instruction::I32Const(0x80));
            f.instruction(&Instruction::I32Ne);
            f.instruction(&Instruction::BrIf(1));
            // 复制续字节
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load8U(mem(0, 0)));
            f.instruction(&Instruction::I32Store8(mem(0, 0)));
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(13));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(12));
            f.instruction(&Instruction::Br(0));
            f.instruction(&Instruction::End); // inner loop
            f.instruction(&Instruction::End); // inner block
            // 插入 new
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(13));
            f.instruction(&Instruction::Br(0));
            f.instruction(&Instruction::End); // loop
            f.instruction(&Instruction::End); // block
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);

        // ── 第一遍：计数非重叠匹配 ──
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(6)); // count = 0
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(7)); // pos = 0
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        // if pos + old_len > str_len, break
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::BrIf(1));
        // matched = 1，j = 0
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(11));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(10));
        // 内层比较 str[pos..pos+old_len] == old
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(11));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);
        // j++
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(10));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // inner loop
        f.instruction(&Instruction::End); // inner block
        // if matched { count++; pos += old_len } else { pos += 1 }
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(6));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
        }
        f.instruction(&Instruction::Else);
        {
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // outer loop
        f.instruction(&Instruction::End); // outer block

        // if count == 0, 无匹配 → 原样返回 str
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // result_len = str_len - count*old_len + count*new_len
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(8));
        // result_ptr = alloc(4 + result_len); store len
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Store(mem(0, 2)));

        // ── 第二遍：逐段填充 ──
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(12)); // src = 0
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(13)); // dst = 0
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(14)); // seg = 0
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        // if src + old_len > str_len, break
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::BrIf(1));
        // matched = 1，j = 0
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(11));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(10));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem(0, 0)));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(11));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(10));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // inner loop
        f.instruction(&Instruction::End); // inner block
        // if matched { 复制 [seg,src) 段 + new } else { src++ }
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::If(BlockType::Empty));
        {
            // result[4+dst..] = str[4+seg .. 4+src]
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(14));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::LocalGet(14));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
            // dst += src - seg
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::LocalGet(14));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(13));
            // result[4+dst..] = new[4..4+new_len]
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
            // dst += new_len
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(13));
            // src += old_len; seg = src
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(12));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::LocalSet(14));
        }
        f.instruction(&Instruction::Else);
        {
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(12));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End); // outer loop
        f.instruction(&Instruction::End); // outer block

        // 复制尾段 str[seg..str_len] → result[dst..]
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });

        // return result_ptr
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::End);
        f
    }

    // ─── w54b: String API / 迭代 / 插值运行时助手 ────────────────────────────
    // 字符串布局：[len: i32 @0][utf8 bytes @4]；数组布局：[len: i32 @0][elems @4]

    /// __str_byte_at(str: i32, idx: i64) -> i32：读取第 idx 个字节（UInt8）。
    /// w130c：越界（idx<0 或 idx>=len）抛 IndexOutOfBoundsException，消息对齐
    /// cjc 1.0.5：“The length of the string is <len>, but the index is <idx>.”
    /// locals: 2=len, 3=exc, 4=msg
    fn build_rt_str_byte_at(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![(3, ValType::I32)]);
        // len = str[0]
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(2));
        // idx < 0 || idx >= len → 抛 IndexOutOfBoundsException
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I64Const(0));
        f.instruction(&I::I64LtS);
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I64ExtendI32S);
        f.instruction(&I::I64GeS);
        f.instruction(&I::I32Or);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        {
            let i64s = self.func_indices.get(RT_I64_TO_STR).copied().unwrap_or(0);
            let concat = self.func_indices.get(RT_STR_CONCAT).copied().unwrap_or(0);
            let prefix = self
                .string_addresses
                .get("The length of the string is ")
                .copied()
                .unwrap_or(0) as i32;
            let mid = self
                .string_addresses
                .get(", but the index is ")
                .copied()
                .unwrap_or(0) as i32;
            let dot = self.string_addresses.get(".").copied().unwrap_or(0) as i32;
            f.instruction(&I::I32Const(prefix));
            f.instruction(&I::LocalGet(2));
            f.instruction(&I::I64ExtendI32S);
            f.instruction(&I::Call(i64s));
            f.instruction(&I::Call(concat));
            f.instruction(&I::I32Const(mid));
            f.instruction(&I::Call(concat));
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::Call(i64s));
            f.instruction(&I::Call(concat));
            f.instruction(&I::I32Const(dot));
            f.instruction(&I::Call(concat));
            f.instruction(&I::LocalSet(4));
            self.emit_raise_exc_msg_local(
                &mut f,
                3,
                4,
                "IndexOutOfBoundsException",
                Some(ValType::I32),
            );
        }
        f.instruction(&I::End);
        // addr = str + 4 + (idx as i32); load8u
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32WrapI64);
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::End);
        f
    }

    /// w62b：`__str_rune_at(str: i32, idx: i64) -> i32`：解码字节偏移 `idx`
    /// 处的 UTF-8 字符，返回其码点（Rune）。字符串布局 `[len:i32 @0][utf8 @4]`。
    /// locals: 2=addr, 3=b0, 4=b1, 5=b2, 6=b3
    fn build_rt_str_rune_at() -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![(5, ValType::I32)]);
        // addr = str + 4 + (idx as i32)
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32WrapI64);
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(2));
        // b0..b3（实际使用量由首字节前缀决定）
        for (off, local) in [(0u64, 3u32), (1, 4), (2, 5), (3, 6)] {
            f.instruction(&I::LocalGet(2));
            f.instruction(&I::I32Load8U(mem(off, 0)));
            f.instruction(&I::LocalSet(local));
        }
        // if b0 < 0x80 → b0（1 字节）
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32Const(0x80));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::Else);
        // if b0 < 0xE0 → 2 字节
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32Const(0xE0));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        {
            // ((b0 & 0x1F) << 6) | (b1 & 0x3F)
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::I32Const(0x1F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(6));
            f.instruction(&I::I32Shl);
            f.instruction(&I::LocalGet(4));
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Or);
        }
        f.instruction(&I::Else);
        // if b0 < 0xF0 → 3 字节
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32Const(0xF0));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        {
            // ((b0 & 0x0F) << 12) | ((b1 & 0x3F) << 6) | (b2 & 0x3F)
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::I32Const(0x0F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(12));
            f.instruction(&I::I32Shl);
            f.instruction(&I::LocalGet(4));
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(6));
            f.instruction(&I::I32Shl);
            f.instruction(&I::I32Or);
            f.instruction(&I::LocalGet(5));
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Or);
        }
        f.instruction(&I::Else);
        {
            // ((b0 & 0x07) << 18) | ((b1 & 0x3F) << 12) | ((b2 & 0x3F) << 6) | (b3 & 0x3F)
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::I32Const(0x07));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(18));
            f.instruction(&I::I32Shl);
            f.instruction(&I::LocalGet(4));
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(12));
            f.instruction(&I::I32Shl);
            f.instruction(&I::I32Or);
            f.instruction(&I::LocalGet(5));
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(6));
            f.instruction(&I::I32Shl);
            f.instruction(&I::I32Or);
            f.instruction(&I::LocalGet(6));
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Or);
        }
        f.instruction(&I::End); // if b0 < 0xF0
        f.instruction(&I::End); // if b0 < 0xE0
        f.instruction(&I::End); // if b0 < 0x80
        f.instruction(&I::End); // function
        f
    }

    /// w69d：`__str_to_rune_array(str: i32) -> i32`：把 UTF-8 字符串解码为
    /// `Array<Rune>`（头部 [len:i32 @0]，元素 4 字节码点）。按字节偏移逐 Rune
    /// 解码（复用 `__str_rune_at`），步进量 = 该码点的 UTF-8 字节数。
    /// locals: 1=len 2=idx 3=out 4=arr 5=rune 6=bytes
    fn build_rt_str_to_rune_array(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
        let rune_at_idx = self.func_indices.get(RT_STR_RUNE_AT).copied().unwrap_or(0);
        let mut f = wasm_encoder::Function::new(vec![(6, ValType::I32)]);
        // len = str[0]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(1));
        // arr = alloc(4 + len*4)（Rune 每元素 4 字节；len 为字节数，作上界）
        f.instruction(&I32Const(4));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Const(4));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(4));
        // idx = 0; out = 0
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(2));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(3));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            // if idx >= len → break
            f.instruction(&LocalGet(2));
            f.instruction(&LocalGet(1));
            f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            // rune = __str_rune_at(str, (i64) idx)
            f.instruction(&LocalGet(0));
            f.instruction(&LocalGet(2));
            f.instruction(&I64ExtendI32U);
            f.instruction(&Call(rune_at_idx));
            f.instruction(&LocalSet(5));
            // arr[4 + out*4] = rune
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(4));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(3));
            f.instruction(&I32Const(4));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Store(mem(0, 2)));
            // bytes = 1 + [rune>=0x80] + [rune>=0x800] + [rune>=0x10000]
            f.instruction(&I32Const(1));
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(0x80));
            f.instruction(&I32GeU);
            f.instruction(&I32Add);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(0x800));
            f.instruction(&I32GeU);
            f.instruction(&I32Add);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(0x10000));
            f.instruction(&I32GeU);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(6));
            // idx += bytes; out += 1
            f.instruction(&LocalGet(2));
            f.instruction(&LocalGet(6));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(2));
            f.instruction(&LocalGet(3));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(3));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        // arr[0] = out（实际 Rune 数）
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Store(mem(0, 2)));
        f.instruction(&LocalGet(4));
        f.instruction(&End);
        f
    }

    /// w69d：`__runes_to_str(arr: i32) -> i32`：把 `Array<Rune>`（4 字节码点/元素）
    /// 逐 Rune 编码为 UTF-8 新字符串。布局 `[len:i32 @0][bytes...]`。
    /// locals: 1=len 2=i 3=out 4=ptr 5=c
    fn build_rt_runes_to_str(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
        let mut f = wasm_encoder::Function::new(vec![(5, ValType::I32)]);
        // len = arr[0]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(1));
        // ptr = alloc(4 + len*4)（每 Rune 最多 4 字节）
        f.instruction(&I32Const(4));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Const(4));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(4));
        // i=0; out=0
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(2));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(3));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            // if i >= len break
            f.instruction(&LocalGet(2));
            f.instruction(&LocalGet(1));
            f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            // c = load32(arr + 4 + i*4)
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(4));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32Const(4));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&LocalSet(5));
            // store8(ptr + 4 + out + disp, val)
            let store8 = |f: &mut wasm_encoder::Function, disp: u32| {
                f.instruction(&LocalGet(4));
                f.instruction(&I32Const(4));
                f.instruction(&I32Add);
                f.instruction(&LocalGet(3));
                f.instruction(&I32Add);
                if disp > 0 {
                    f.instruction(&I32Const(disp as i32));
                    f.instruction(&I32Add);
                }
            };
            let adv = |f: &mut wasm_encoder::Function, n: i32| {
                f.instruction(&LocalGet(3));
                f.instruction(&I32Const(n));
                f.instruction(&I32Add);
                f.instruction(&LocalSet(3));
            };
            // if c < 0x80 → 1 字节
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(0x80));
            f.instruction(&I32LtU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            store8(&mut f, 0);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Store8(mem(0, 0)));
            adv(&mut f, 1);
            f.instruction(&Else);
            // if c < 0x800 → 2 字节
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(0x800));
            f.instruction(&I32LtU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            store8(&mut f, 0);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(6));
            f.instruction(&I32ShrU);
            f.instruction(&I32Const(0xC0));
            f.instruction(&I32Or);
            f.instruction(&I32Store8(mem(0, 0)));
            store8(&mut f, 1);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(0x3F));
            f.instruction(&I32And);
            f.instruction(&I32Const(0x80));
            f.instruction(&I32Or);
            f.instruction(&I32Store8(mem(0, 0)));
            adv(&mut f, 2);
            f.instruction(&Else);
            // if c < 0x10000 → 3 字节
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(0x10000));
            f.instruction(&I32LtU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            store8(&mut f, 0);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(12));
            f.instruction(&I32ShrU);
            f.instruction(&I32Const(0xE0));
            f.instruction(&I32Or);
            f.instruction(&I32Store8(mem(0, 0)));
            store8(&mut f, 1);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(6));
            f.instruction(&I32ShrU);
            f.instruction(&I32Const(0x3F));
            f.instruction(&I32And);
            f.instruction(&I32Const(0x80));
            f.instruction(&I32Or);
            f.instruction(&I32Store8(mem(0, 0)));
            store8(&mut f, 2);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(0x3F));
            f.instruction(&I32And);
            f.instruction(&I32Const(0x80));
            f.instruction(&I32Or);
            f.instruction(&I32Store8(mem(0, 0)));
            adv(&mut f, 3);
            f.instruction(&Else);
            // 4 字节
            store8(&mut f, 0);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(18));
            f.instruction(&I32ShrU);
            f.instruction(&I32Const(0xF0));
            f.instruction(&I32Or);
            f.instruction(&I32Store8(mem(0, 0)));
            store8(&mut f, 1);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(12));
            f.instruction(&I32ShrU);
            f.instruction(&I32Const(0x3F));
            f.instruction(&I32And);
            f.instruction(&I32Const(0x80));
            f.instruction(&I32Or);
            f.instruction(&I32Store8(mem(0, 0)));
            store8(&mut f, 2);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(6));
            f.instruction(&I32ShrU);
            f.instruction(&I32Const(0x3F));
            f.instruction(&I32And);
            f.instruction(&I32Const(0x80));
            f.instruction(&I32Or);
            f.instruction(&I32Store8(mem(0, 0)));
            store8(&mut f, 3);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(0x3F));
            f.instruction(&I32And);
            f.instruction(&I32Const(0x80));
            f.instruction(&I32Or);
            f.instruction(&I32Store8(mem(0, 0)));
            adv(&mut f, 4);
            f.instruction(&End); // if c < 0x10000
            f.instruction(&End); // if c < 0x800
            f.instruction(&End); // if c < 0x80
            // i++
            f.instruction(&LocalGet(2));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(2));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        // ptr[0] = out
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Store(mem(0, 2)));
        f.instruction(&LocalGet(4));
        f.instruction(&End);
        f
    }

    /// w69d / w79c(D7)：`__arr_bytes_to_str(arr: i32, stride: i32) -> i32`：
    /// 字节数组 → 直接复制字节为新字符串。每个元素取其槽内低字节
    /// （`load8u(arr + 4 + i*stride)`），按原字节序逐字节拷贝为 String 内容——
    /// 不按码点解码（UTF-8 字节序列原样保留）。
    /// `stride` 由调用点按数组元素槽宽给出：`Array<UInt8>` 字面量为 4 字节 i32 槽，
    /// `String.toArray()` 产出的 i64 槽为 8。
    /// locals: 2=len 3=i 4=ptr（0=arr 1=stride）
    fn build_rt_arr_bytes_to_str(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
        let mut f = wasm_encoder::Function::new(vec![(3, ValType::I32)]);
        // len = arr[0]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(2));
        // ptr = alloc(4 + len)
        f.instruction(&I32Const(4));
        f.instruction(&LocalGet(2));
        f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(4));
        // ptr[0] = len
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(2));
        f.instruction(&I32Store(mem(0, 2)));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(3));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(3));
            f.instruction(&LocalGet(2));
            f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            // store8(ptr + 4 + i, load8u(arr + 4 + i*stride))
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(4));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(3));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(4));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(3));
            f.instruction(&LocalGet(1));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&I32Load8U(mem(0, 0)));
            f.instruction(&I32Store8(mem(0, 0)));
            f.instruction(&LocalGet(3));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(3));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(4));
        f.instruction(&End);
        f
    }

    /// __rune_to_str(r: i32) -> i32：码点 → UTF-8 新字符串（Rune 按字符打印）。
    fn build_rt_rune_to_str(alloc_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![(2, ValType::I32)]); // 1=ptr,2=len
        // len = r < 0x80 ? 1 : r < 0x800 ? 2 : r < 0x10000 ? 3 : 4
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(0x80));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::Else);
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(0x800));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I::I32Const(2));
        f.instruction(&I::Else);
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(0x10000));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I::I32Const(3));
        f.instruction(&I::Else);
        f.instruction(&I::I32Const(4));
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::LocalSet(2));
        // ptr = alloc(4 + len)
        f.instruction(&I::I32Const(4));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Add);
        f.instruction(&I::Call(alloc_idx));
        f.instruction(&I::LocalSet(1));
        // ptr[0] = len
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Store(mem(0, 2)));
        // 按 len 分支编码
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Eq);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        {
            // ptr[4] = r
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Store8(mem(4, 0)));
        }
        f.instruction(&I::Else);
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Const(2));
        f.instruction(&I::I32Eq);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        {
            // ptr[4] = 0xC0 | r>>6
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(6));
            f.instruction(&I::I32ShrU);
            f.instruction(&I::I32Const(0xC0));
            f.instruction(&I::I32Or);
            f.instruction(&I::I32Store8(mem(4, 0)));
            // ptr[5] = 0x80 | (r & 0x3F)
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(0x80));
            f.instruction(&I::I32Or);
            f.instruction(&I::I32Store8(mem(5, 0)));
        }
        f.instruction(&I::Else);
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Const(3));
        f.instruction(&I::I32Eq);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        {
            // ptr[4] = 0xE0 | r>>12
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(12));
            f.instruction(&I::I32ShrU);
            f.instruction(&I::I32Const(0xE0));
            f.instruction(&I::I32Or);
            f.instruction(&I::I32Store8(mem(4, 0)));
            // ptr[5] = 0x80 | ((r>>6)&0x3F)
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(6));
            f.instruction(&I::I32ShrU);
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(0x80));
            f.instruction(&I::I32Or);
            f.instruction(&I::I32Store8(mem(5, 0)));
            // ptr[6] = 0x80 | (r & 0x3F)
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(0x80));
            f.instruction(&I::I32Or);
            f.instruction(&I::I32Store8(mem(6, 0)));
        }
        f.instruction(&I::Else);
        {
            // 4 字节
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(18));
            f.instruction(&I::I32ShrU);
            f.instruction(&I::I32Const(0xF0));
            f.instruction(&I::I32Or);
            f.instruction(&I::I32Store8(mem(4, 0)));
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(12));
            f.instruction(&I::I32ShrU);
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(0x80));
            f.instruction(&I::I32Or);
            f.instruction(&I::I32Store8(mem(5, 0)));
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(6));
            f.instruction(&I::I32ShrU);
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(0x80));
            f.instruction(&I::I32Or);
            f.instruction(&I::I32Store8(mem(6, 0)));
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(0x3F));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(0x80));
            f.instruction(&I::I32Or);
            f.instruction(&I::I32Store8(mem(7, 0)));
        }
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::End);
        // return ptr
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::End);
        f
    }

    /// __str_substring(str: i32, start: i64, end: i64) -> i32
    /// 按 UTF-8 字节区间 [start, end) 切片；边界钳制到 [0, len]。
    fn build_rt_str_substring(&self, alloc_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params: 0=str, 1=start(i64), 2=end(i64)
        // locals: 3=len, 4=s, 5=e, 6=newlen, 7=ptr, 8=exc, 9=msg, 10=end_res(i64)
        let mut f = wasm_encoder::Function::new(vec![(7, ValType::I32), (1, ValType::I64)]);
        // len = str[0]
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(3));
        // w70b（项 4）：区间越界对齐 cjc 1.0.5 —— 不再夹取（clamp），而是抛
        // IndexOutOfBoundsException("Invalid range start: S or end: E")。
        // 开放上界（parser 以 i64::MAX 哨兵表示）先解析为 len。
        // end_res(local10) = end == i64::MAX ? (i64)len : end
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I64Const(i64::MAX));
        f.instruction(&I::I64Eq);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I64ExtendI32S);
        f.instruction(&I::Else);
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::End);
        f.instruction(&I::LocalSet(10));
        // 越界判定：start<0 || end<0 || start>len || end>len || start>end
        let range_prefix = self
            .string_addresses
            .get("Invalid range start: ")
            .copied()
            .unwrap_or(0) as i32;
        let range_mid = self
            .string_addresses
            .get(" or end: ")
            .copied()
            .unwrap_or(0) as i32;
        let range_i64s = self.func_indices.get(RT_I64_TO_STR).copied().unwrap_or(0);
        let range_concat = self.func_indices.get(RT_STR_CONCAT).copied().unwrap_or(0);
        let raise_bad_range = |f: &mut wasm_encoder::Function| {
            // msg = prefix + str(start) + mid + str(end_res)
            f.instruction(&I::I32Const(range_prefix));
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::Call(range_i64s));
            f.instruction(&I::Call(range_concat));
            f.instruction(&I::I32Const(range_mid));
            f.instruction(&I::Call(range_concat));
            f.instruction(&I::LocalGet(10));
            f.instruction(&I::Call(range_i64s));
            f.instruction(&I::Call(range_concat));
            f.instruction(&I::LocalSet(9));
            self.emit_raise_exc_msg_local(f, 8, 9, "IndexOutOfBoundsException", Some(ValType::I32));
        };
        // start < 0
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I64Const(0));
        f.instruction(&I::I64LtS);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        raise_bad_range(&mut f);
        f.instruction(&I::End);
        // end_res < 0
        f.instruction(&I::LocalGet(10));
        f.instruction(&I::I64Const(0));
        f.instruction(&I::I64LtS);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        raise_bad_range(&mut f);
        f.instruction(&I::End);
        // start > len
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I64ExtendI32S);
        f.instruction(&I::I64GtS);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        raise_bad_range(&mut f);
        f.instruction(&I::End);
        // end_res > len
        f.instruction(&I::LocalGet(10));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I64ExtendI32S);
        f.instruction(&I::I64GtS);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        raise_bad_range(&mut f);
        f.instruction(&I::End);
        // start > end_res
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::LocalGet(10));
        f.instruction(&I::I64GtS);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        raise_bad_range(&mut f);
        f.instruction(&I::End);
        // 已校验在 [0,len] 内，安全截断为 i32
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32WrapI64);
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::LocalGet(10));
        f.instruction(&I::I32WrapI64);
        f.instruction(&I::LocalSet(5));
        // w69d：UTF-8 边界校验 —— 起点/终点须落在字符边界上（cjc：非边界抛
        // IllegalArgumentException "Invalid utf8 byte sequence."）。判据：位置 p<len
        // 且 str[4+p] 是续字节（高两位 10）即为非边界；p==len 恒为边界。
        let msg_addr = self
            .string_addresses
            .get("Invalid utf8 byte sequence.")
            .copied()
            .unwrap_or(0) as i32;
        // is_cont(p) = p < len ? ((load8u(str+4+p) & 0xC0) == 0x80) : 0
        let is_cont = |f: &mut wasm_encoder::Function, p_local: u32| {
            f.instruction(&I::LocalGet(p_local));
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::I32LtU);
            f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(p_local));
            f.instruction(&I::I32Add);
            f.instruction(&I::I32Load8U(mem(0, 0)));
            f.instruction(&I::I32Const(0xC0));
            f.instruction(&I::I32And);
            f.instruction(&I::I32Const(0x80));
            f.instruction(&I::I32Eq);
            f.instruction(&I::Else);
            f.instruction(&I::I32Const(0));
            f.instruction(&I::End);
        };
        is_cont(&mut f, 4);
        is_cont(&mut f, 5);
        f.instruction(&I::I32Or);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::I32Const(msg_addr));
        f.instruction(&I::LocalSet(9));
        self.emit_raise_exc_msg_local(&mut f, 8, 9, "IllegalArgumentException", Some(ValType::I32));
        f.instruction(&I::End);
        // newlen = e - s
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Sub);
        f.instruction(&I::LocalSet(6));
        // ptr = alloc(4 + newlen)
        f.instruction(&I::I32Const(4));
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::I32Add);
        f.instruction(&I::Call(alloc_idx));
        f.instruction(&I::LocalSet(7));
        // ptr[0] = newlen
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::I32Store(mem(0, 2)));
        // memory.copy(ptr+4, str+4+s, newlen)
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::MemoryCopy { src_mem: 0, dst_mem: 0 });
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::End);
        f
    }

    /// __str_split(str: i32, sep: i32) -> i32：返回 Array<String>（4 字节指针槽）。
    /// 语义（cjc 实测）：空串 → 0 个元素；空分隔符 → 逐 Rune 拆分；
    /// 否则按非重叠出现拆分，保留空段（含连续/首尾分隔符）。
    fn build_rt_str_split(alloc_idx: u32, substring_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // locals: 2=slen,3=seplen,4=arr,5=count,6=start,7=i,8=j,9=match,10=part,11=b,12=rlen
        let mut f = wasm_encoder::Function::new(vec![(11, ValType::I32)]);
        // slen = str[0], seplen = sep[0]
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(2));
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(3));
        // arr = alloc(4 + (slen+1)*4)
        f.instruction(&I::I32Const(4));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Mul);
        f.instruction(&I::I32Add);
        f.instruction(&I::Call(alloc_idx));
        f.instruction(&I::LocalSet(4));
        // count = 0; start = 0
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(5));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(6));
        // if slen == 0 → done（0 个元素）
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Eqz);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Else);
        // if seplen == 0 → 逐 Rune
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32Eqz);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        {
            // i = 0
            f.instruction(&I::I32Const(0));
            f.instruction(&I::LocalSet(7));
            f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
            f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
            f.instruction(&I::LocalGet(7));
            f.instruction(&I::LocalGet(2));
            f.instruction(&I::I32GeU);
            f.instruction(&I::BrIf(1));
            // start = i
            f.instruction(&I::LocalGet(7));
            f.instruction(&I::LocalSet(6));
            // b = str[4+i]
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(7));
            f.instruction(&I::I32Add);
            f.instruction(&I::I32Load8U(mem(0, 0)));
            f.instruction(&I::LocalSet(11));
            // rlen = utf8 续字节长度
            f.instruction(&I::LocalGet(11));
            f.instruction(&I::I32Const(0x80));
            f.instruction(&I::I32LtU);
            f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::Else);
            f.instruction(&I::LocalGet(11));
            f.instruction(&I::I32Const(0xE0));
            f.instruction(&I::I32LtU);
            f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
            f.instruction(&I::I32Const(2));
            f.instruction(&I::Else);
            f.instruction(&I::LocalGet(11));
            f.instruction(&I::I32Const(0xF0));
            f.instruction(&I::I32LtU);
            f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
            f.instruction(&I::I32Const(3));
            f.instruction(&I::Else);
            f.instruction(&I::I32Const(4));
            f.instruction(&I::End);
            f.instruction(&I::End);
            f.instruction(&I::End);
            f.instruction(&I::LocalSet(12));
            // i += rlen
            f.instruction(&I::LocalGet(7));
            f.instruction(&I::LocalGet(12));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalSet(7));
            // part = substring(str, start, i)
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::LocalGet(6));
            f.instruction(&I::I64ExtendI32U);
            f.instruction(&I::LocalGet(7));
            f.instruction(&I::I64ExtendI32U);
            f.instruction(&I::Call(substring_idx));
            f.instruction(&I::LocalSet(10));
            // arr[4+count*4] = part
            f.instruction(&I::LocalGet(4));
            f.instruction(&I::LocalGet(5));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Mul);
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(10));
            f.instruction(&I::I32Store(mem(4, 2)));
            // count++
            f.instruction(&I::LocalGet(5));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalSet(5));
            f.instruction(&I::Br(0));
            f.instruction(&I::End);
            f.instruction(&I::End);
        }
        f.instruction(&I::Else);
        {
            // 常规分隔符扫描
            f.instruction(&I::I32Const(0));
            f.instruction(&I::LocalSet(7));
            f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
            f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
            // if i + seplen > slen → 退出
            f.instruction(&I::LocalGet(7));
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(2));
            f.instruction(&I::I32GtU);
            f.instruction(&I::BrIf(1));
            // j = 0; match = 1
            f.instruction(&I::I32Const(0));
            f.instruction(&I::LocalSet(8));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::LocalSet(9));
            // block $nomatch
            f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
            f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
            // if j >= seplen → br 1（完整匹配）
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::I32GeU);
            f.instruction(&I::BrIf(1));
            // if str[4+i+j] != sep[4+j] → match=0; br 1
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(7));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I32Add);
            f.instruction(&I::I32Load8U(mem(0, 0)));
            f.instruction(&I::LocalGet(1));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I32Add);
            f.instruction(&I::I32Load8U(mem(0, 0)));
            f.instruction(&I::I32Ne);
            f.instruction(&I::If(wasm_encoder::BlockType::Empty));
            f.instruction(&I::I32Const(0));
            f.instruction(&I::LocalSet(9));
            f.instruction(&I::Br(2));
            f.instruction(&I::End);
            // j++
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalSet(8));
            f.instruction(&I::Br(0));
            f.instruction(&I::End);
            f.instruction(&I::End);
            // if match: 切出 [start, i)；i += seplen; start = i
            f.instruction(&I::LocalGet(9));
            f.instruction(&I::If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&I::LocalGet(0));
                f.instruction(&I::LocalGet(6));
                f.instruction(&I::I64ExtendI32U);
                f.instruction(&I::LocalGet(7));
                f.instruction(&I::I64ExtendI32U);
                f.instruction(&I::Call(substring_idx));
                f.instruction(&I::LocalSet(10));
                f.instruction(&I::LocalGet(4));
                f.instruction(&I::LocalGet(5));
                f.instruction(&I::I32Const(4));
                f.instruction(&I::I32Mul);
                f.instruction(&I::I32Add);
                f.instruction(&I::LocalGet(10));
                f.instruction(&I::I32Store(mem(4, 2)));
                f.instruction(&I::LocalGet(5));
                f.instruction(&I::I32Const(1));
                f.instruction(&I::I32Add);
                f.instruction(&I::LocalSet(5));
                // i += seplen
                f.instruction(&I::LocalGet(7));
                f.instruction(&I::LocalGet(3));
                f.instruction(&I::I32Add);
                f.instruction(&I::LocalSet(7));
                // start = i
                f.instruction(&I::LocalGet(7));
                f.instruction(&I::LocalSet(6));
            }
            f.instruction(&I::Else);
            {
                // i++
                f.instruction(&I::LocalGet(7));
                f.instruction(&I::I32Const(1));
                f.instruction(&I::I32Add);
                f.instruction(&I::LocalSet(7));
            }
            f.instruction(&I::End);
            f.instruction(&I::Br(0));
            f.instruction(&I::End);
            f.instruction(&I::End);
            // 尾段 [start, slen)
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::LocalGet(6));
            f.instruction(&I::I64ExtendI32U);
            f.instruction(&I::LocalGet(2));
            f.instruction(&I::I64ExtendI32U);
            f.instruction(&I::Call(substring_idx));
            f.instruction(&I::LocalSet(10));
            f.instruction(&I::LocalGet(4));
            f.instruction(&I::LocalGet(5));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Mul);
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(10));
            f.instruction(&I::I32Store(mem(4, 2)));
            f.instruction(&I::LocalGet(5));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalSet(5));
        }
        f.instruction(&I::End);
        f.instruction(&I::End);
        // arr[0] = count
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Store(mem(0, 2)));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::End);
        f
    }

    /// __str_pad_start / __str_pad_end (str: i32, n: i64, pad: i32) -> i32
    /// 按字节长度补到 n（cjc 语义：不足时用 padding 循环填充，多出则原样返回）。
    fn build_rt_str_pad(alloc_idx: u32, is_start: bool) -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // locals: 3=len,4=plen,5=target,6=needed,7=i,8=res,9=pad
        let mut f = wasm_encoder::Function::new(vec![(7, ValType::I32)]);
        // len = str[0]; plen = pad[0]
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(3));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(4));
        // target = (i32)n
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32WrapI64);
        f.instruction(&I::LocalSet(5));
        // if target <= len || plen == 0 → return str
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32LeS);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Eqz);
        f.instruction(&I::I32Or);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::Return);
        f.instruction(&I::End);
        // needed = target - len
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32Sub);
        f.instruction(&I::LocalSet(6));
        // pad = ceil(needed/plen)*plen —— cjc 按 padding 的整份重复补齐，
        // 结果长度可超过 target（如 "h".padStart(4, padding: "ab") → "ababh"）。
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Sub);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32DivU);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Mul);
        f.instruction(&I::LocalSet(9));
        // res = alloc(4 + len + pad)
        f.instruction(&I::I32Const(4));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(9));
        f.instruction(&I::I32Add);
        f.instruction(&I::Call(alloc_idx));
        f.instruction(&I::LocalSet(8));
        // res[0] = len + pad
        f.instruction(&I::LocalGet(8));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::LocalGet(9));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Store(mem(0, 2)));
        if is_start {
            // 先拷原串到 res+4+pad
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(9));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::MemoryCopy { src_mem: 0, dst_mem: 0 });
        } else {
            // 先拷原串到 res+4
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::MemoryCopy { src_mem: 0, dst_mem: 0 });
        }
        // 循环 i in 0..pad
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(7));
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::LocalGet(9));
        f.instruction(&I::I32GeU);
        f.instruction(&I::BrIf(1));
        // 目标偏移 = is_start ? 4+i : 4+len+i
        f.instruction(&I::LocalGet(8));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        if !is_start {
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::I32Add);
        }
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::I32Add);
        // 源字节 = pad[4 + i % plen]
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32RemU);
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::I32Store8(mem(0, 0)));
        // i++
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(7));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::LocalGet(8));
        f.instruction(&I::End);
        f
    }

    /// __str_ascii_lower / __str_ascii_upper (str: i32) -> i32（仅 ASCII 字母转换）
    fn build_rt_str_ascii_case(alloc_idx: u32, lower: bool) -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params: 0=str；locals: 1(未用),2=len,3=res,4=i,5=b
        let mut f = wasm_encoder::Function::new(vec![(5, ValType::I32)]);
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(2));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Add);
        f.instruction(&I::Call(alloc_idx));
        f.instruction(&I::LocalSet(3));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Store(mem(0, 2)));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32GeU);
        f.instruction(&I::BrIf(1));
        // b = str[4+i]
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::LocalSet(5));
        // 条件转换
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Const(if lower { 65 } else { 97 }));
        f.instruction(&I::I32GeU);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Const(if lower { 90 } else { 122 }));
        f.instruction(&I::I32LeU);
        f.instruction(&I::I32And);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(5));
        if lower {
            f.instruction(&I::I32Const(32));
            f.instruction(&I::I32Add);
        } else {
            f.instruction(&I::I32Const(32));
            f.instruction(&I::I32Sub);
        }
        f.instruction(&I::LocalSet(5));
        f.instruction(&I::End);
        // res[4+i] = b
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Store8(mem(0, 0)));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::End);
        f
    }

    /// __str_count(str: i32, sub: i32) -> i64（非重叠计数；空 sub → len+1）
    fn build_rt_str_count() -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // locals: 2=slen,3=sublen,4=i,5=count(i64),6=j,7=match
        let mut f = wasm_encoder::Function::new(vec![
            (5, ValType::I32), // 2..6
            (1, ValType::I64), // 7 = count
        ]);
        // 重新编号：2=slen,3=sublen,4=i,5=j,6=match,7=count
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(2));
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(3));
        // sublen == 0 → return slen+1
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32Eqz);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I64ExtendI32U);
        f.instruction(&I::I64Const(1));
        f.instruction(&I::I64Add);
        f.instruction(&I::Return);
        f.instruction(&I::End);
        // i=0; count=0
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::I64Const(0));
        f.instruction(&I::LocalSet(7));
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32GtU);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(5));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::LocalSet(6));
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32GeU);
        f.instruction(&I::BrIf(1));
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::I32Ne);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(6));
        f.instruction(&I::Br(2));
        f.instruction(&I::End);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(5));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        // if match { count++; i += sublen } else i++
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::I64Const(1));
        f.instruction(&I::I64Add);
        f.instruction(&I::LocalSet(7));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::Else);
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::End);
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::End);
        f
    }

    /// __str_compare(a: i32, b: i32) -> i32（0=LT, 1=EQ, 2=GT；UTF-8 字节序）
    fn build_rt_str_compare() -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // locals: 2=alen,3=blen,4=minlen,5=i,6=ab,7=bb
        let mut f = wasm_encoder::Function::new(vec![(6, ValType::I32)]);
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(2));
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(3));
        // minlen = alen < blen ? alen : blen
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::Else);
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::End);
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(5));
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32GeU);
        f.instruction(&I::BrIf(1));
        // ab = a[4+i]; bb = b[4+i]
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::LocalSet(6));
        f.instruction(&I::LocalGet(1));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::LocalSet(7));
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::Return);
        f.instruction(&I::End);
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::LocalGet(7));
        f.instruction(&I::I32GtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::I32Const(2));
        f.instruction(&I::Return);
        f.instruction(&I::End);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(5));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        // 前缀相等 → 比较长度
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::Return);
        f.instruction(&I::End);
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::I32GtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        f.instruction(&I::I32Const(2));
        f.instruction(&I::Return);
        f.instruction(&I::End);
        f.instruction(&I::I32Const(1));
        f.instruction(&I::End);
        f
    }

    /// __str_lines(str: i32) -> i32：返回 Array<String>（按 '\n' 分行，
    /// 行尾 '\r' 去除；末尾空行不产生元素；空串 → 0 行）。
    fn build_rt_str_lines(alloc_idx: u32, substring_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction as I;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params: 0=str；locals: 1(未用),2=len,3=arr,4=count,5=i,6=start,7=part,8=end
        let mut f = wasm_encoder::Function::new(vec![(8, ValType::I32)]);
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Load(mem(0, 2)));
        f.instruction(&I::LocalSet(2));
        // arr = alloc(4 + (len+1)*4)
        f.instruction(&I::I32Const(4));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Mul);
        f.instruction(&I::I32Add);
        f.instruction(&I::Call(alloc_idx));
        f.instruction(&I::LocalSet(3));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(4));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(5));
        f.instruction(&I::I32Const(0));
        f.instruction(&I::LocalSet(6));
        f.instruction(&I::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&I::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32GeU);
        f.instruction(&I::BrIf(1));
        // if str[4+i] == '\n'
        f.instruction(&I::LocalGet(0));
        f.instruction(&I::I32Const(4));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Add);
        f.instruction(&I::I32Load8U(mem(0, 0)));
        f.instruction(&I::I32Const(10));
        f.instruction(&I::I32Eq);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        {
            // end = i；若 end>start 且 str[4+end-1]=='\r' → end--
            f.instruction(&I::LocalGet(5));
            f.instruction(&I::LocalSet(8));
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::LocalGet(6));
            f.instruction(&I::I32GtU);
            f.instruction(&I::If(wasm_encoder::BlockType::Empty));
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I32Add);
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Sub);
            f.instruction(&I::I32Load8U(mem(0, 0)));
            f.instruction(&I::I32Const(13));
            f.instruction(&I::I32Eq);
            f.instruction(&I::If(wasm_encoder::BlockType::Empty));
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Sub);
            f.instruction(&I::LocalSet(8));
            f.instruction(&I::End);
            f.instruction(&I::End);
            // part = substring(str,start,end)
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::LocalGet(6));
            f.instruction(&I::I64ExtendI32U);
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I64ExtendI32U);
            f.instruction(&I::Call(substring_idx));
            f.instruction(&I::LocalSet(7));
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::LocalGet(4));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Mul);
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(7));
            f.instruction(&I::I32Store(mem(4, 2)));
            f.instruction(&I::LocalGet(4));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalSet(4));
            // start = i + 1
            f.instruction(&I::LocalGet(5));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalSet(6));
        }
        f.instruction(&I::End);
        f.instruction(&I::LocalGet(5));
        f.instruction(&I::I32Const(1));
        f.instruction(&I::I32Add);
        f.instruction(&I::LocalSet(5));
        f.instruction(&I::Br(0));
        f.instruction(&I::End);
        f.instruction(&I::End);
        // 尾段：start < len 时产生最后一行
        f.instruction(&I::LocalGet(6));
        f.instruction(&I::LocalGet(2));
        f.instruction(&I::I32LtU);
        f.instruction(&I::If(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&I::LocalGet(2));
            f.instruction(&I::LocalSet(8));
            // 去行尾 '\r'
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I32Add);
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Sub);
            f.instruction(&I::I32Load8U(mem(0, 0)));
            f.instruction(&I::I32Const(13));
            f.instruction(&I::I32Eq);
            f.instruction(&I::If(wasm_encoder::BlockType::Empty));
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Sub);
            f.instruction(&I::LocalSet(8));
            f.instruction(&I::End);
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::LocalGet(6));
            f.instruction(&I::I64ExtendI32U);
            f.instruction(&I::LocalGet(8));
            f.instruction(&I::I64ExtendI32U);
            f.instruction(&I::Call(substring_idx));
            f.instruction(&I::LocalSet(7));
            f.instruction(&I::LocalGet(3));
            f.instruction(&I::LocalGet(4));
            f.instruction(&I::I32Const(4));
            f.instruction(&I::I32Mul);
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalGet(7));
            f.instruction(&I::I32Store(mem(4, 2)));
            f.instruction(&I::LocalGet(4));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalSet(4));
        }
        f.instruction(&I::End);
        // arr[0] = count
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::LocalGet(4));
        f.instruction(&I::I32Store(mem(0, 2)));
        f.instruction(&I::LocalGet(3));
        f.instruction(&I::End);
        f
    }

    // ─── 集合运行时函数 ─────────────────────────────────────────────────────
    // ArrayList 布局: [len: i32][cap: i32][data_ptr: i32][modCount: i32] (16 bytes), data: [elem0: i64]...
    // HashMap 布局: [size: i32][cap: i32][buckets_ptr: i32] (12 bytes), bucket: [occupied: i32][key: i64][val: i64] (20 bytes)
    // HashSet 布局: [size: i32][cap: i32][entries_ptr: i32] (12 bytes), entry: [val: i64][occupied: i32] (12 bytes)

    fn emit_arraylist_new(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        let mut f = wasm_encoder::Function::new(vec![(1, ValType::I32), (1, ValType::I32)]);
        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(0));
        f.instruction(&Instruction::I32Const(64));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(1));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(8));
        f.instruction(&Instruction::I32Store(mem(4, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Store(mem(8, 2)));
        // w76c（D9）：modCount@12 初值 0（迭代器并发修改检测用）。
        // w158c：高字节写入 ArrayList magic（0x4C），供 __iface_kind 识别；
        // 迭代并发检测只比较相等，常量基址不影响语义。
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(IFACE_MAGIC_LIST_VAL));
        f.instruction(&Instruction::I32Store(mem(12, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::End);
        f
    }

    fn emit_arraylist_append(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
        ]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(4, 2)));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(8, 2)));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
        {
            // w148c：cjc 1.0.5 实测 ArrayList/ArrayStack 扩容为 1.5x 增长
            // （ArrayStack 8→12→18→27；ArrayList 16→24→36→54），且新容量不足
            // 容纳 `len+1` 时取 `len+1`（如 cap=0 add→1、cap=1 add→2、cap=3 add→4）。
            // 此前按 2x 翻倍，容量序列与 cjc 不一致。
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32ShrU);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(5));
            // if newcap < len + 1 { newcap = len + 1 }
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32LtU);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::I32Mul);
            f.instruction(&Instruction::Call(alloc_idx));
            f.instruction(&Instruction::LocalSet(6));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::I32Mul);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::I32Mul);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I64Load(mem(0, 3)));
            f.instruction(&Instruction::I64Store(mem(0, 3)));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::Br(0));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem(4, 2)));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Store(mem(8, 2)));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::LocalSet(4));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(8));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Store(mem(0, 3)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        // w76c（D9）：结构修改 modCount++（迭代期间并发修改检测）。
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(12, 2)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem(12, 2)));
        f.instruction(&Instruction::End);
        f
    }

    fn emit_arraylist_get(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(8, 2)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::I32Const(8));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I64Load(mem(0, 3)));
        f.instruction(&Instruction::End);
        f
    }

    /// w86a（项 2）：`__arraylist_get_chk(arr: i32, idx: i64) -> i64`。
    /// checked 模式下 ArrayList 下标读。越界（idx < 0 或 idx >= size）抛可捕获
    /// IndexOutOfBoundsException，消息逐字节对齐 cjc 1.0.5：`index: {idx}, size: {size}`。
    /// 未越界时按 8 字节槽读取原始 i64（浮点元素由 lowering 侧按位重解释）。
    fn build_rt_arraylist_get_chk(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let i64s = self.func_indices.get(RT_I64_TO_STR).copied().unwrap_or(0);
        let concat = self.func_indices.get(RT_STR_CONCAT).copied().unwrap_or(0);
        let prefix = self.string_addresses.get("index: ").copied().unwrap_or(0) as i32;
        let mid = self.string_addresses.get(", size: ").copied().unwrap_or(0) as i32;
        // locals: 2=exc i32, 3=size i64, 4=msg i32
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I64), (1, ValType::I32),
        ]);
        // size = (load(arr+0) & 0x7fffffff) as u32 → i64
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&I64ExtendI32U);
        f.instruction(&LocalSet(3));
        // bad = idx < 0 || idx >= size
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(0));
        f.instruction(&I64LtS);
        f.instruction(&LocalGet(1));
        f.instruction(&LocalGet(3));
        f.instruction(&I64GeS);
        f.instruction(&I32Or);
        f.instruction(&If(BlockType::Empty));
        {
            // msg = "index: " + str(idx) + ", size: " + str(size)
            f.instruction(&I32Const(prefix));
            f.instruction(&LocalSet(4));
            f.instruction(&LocalGet(4));
            f.instruction(&LocalGet(1));
            f.instruction(&Call(i64s));
            f.instruction(&Call(concat));
            f.instruction(&LocalSet(4));
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(mid));
            f.instruction(&Call(concat));
            f.instruction(&LocalSet(4));
            f.instruction(&LocalGet(4));
            f.instruction(&LocalGet(3));
            f.instruction(&Call(i64s));
            f.instruction(&Call(concat));
            f.instruction(&LocalSet(4));
            self.emit_raise_exc_msg_local(&mut f, 2, 4, "IndexOutOfBoundsException", Some(ValType::I64));
        }
        f.instruction(&End);
        // data[idx]（8 字节槽）
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalGet(1));
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(8));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&I64Load(mem(0, 3)));
        f.instruction(&End);
        f
    }

    /// w86a（项 2）：`__arraylist_set_chk(arr: i32, idx: i64, val: i64)`。
    /// checked 模式下 ArrayList 下标写；越界同 `__arraylist_get_chk` 抛可捕获异常。
    fn build_rt_arraylist_set_chk(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let i64s = self.func_indices.get(RT_I64_TO_STR).copied().unwrap_or(0);
        let concat = self.func_indices.get(RT_STR_CONCAT).copied().unwrap_or(0);
        let prefix = self.string_addresses.get("index: ").copied().unwrap_or(0) as i32;
        // cjc 1.0.5 的 ArrayList 写越界消息与读不同：
        // `index: {idx} cannot be less than 0 or greater than the arraylist size: {size}.`
        let mid = self
            .string_addresses
            .get(" cannot be less than 0 or greater than the arraylist size: ")
            .copied()
            .unwrap_or(0) as i32;
        let dot = self.string_addresses.get(".").copied().unwrap_or(0) as i32;
        // params: 0=arr, 1=idx i64, 2=val i64; locals: 3=exc i32, 4=size i64, 5=msg i32
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I64), (1, ValType::I32),
        ]);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&I64ExtendI32U);
        f.instruction(&LocalSet(4));
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(0));
        f.instruction(&I64LtS);
        f.instruction(&LocalGet(1));
        f.instruction(&LocalGet(4));
        f.instruction(&I64GeS);
        f.instruction(&I32Or);
        f.instruction(&If(BlockType::Empty));
        {
            f.instruction(&I32Const(prefix));
            f.instruction(&LocalSet(5));
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(1));
            f.instruction(&Call(i64s));
            f.instruction(&Call(concat));
            f.instruction(&LocalSet(5));
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(mid));
            f.instruction(&Call(concat));
            f.instruction(&LocalSet(5));
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(4));
            f.instruction(&Call(i64s));
            f.instruction(&Call(concat));
            f.instruction(&LocalSet(5));
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(dot));
            f.instruction(&Call(concat));
            f.instruction(&LocalSet(5));
            self.emit_raise_exc_msg_local(&mut f, 3, 5, "IndexOutOfBoundsException", None);
        }
        f.instruction(&End);
        // data[idx] = val
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalGet(1));
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(8));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalGet(2));
        f.instruction(&I64Store(mem(0, 3)));
        f.instruction(&End);
        f
    }

    fn emit_arraylist_set(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(8, 2)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::I32Const(8));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I64Store(mem(0, 3)));
        f.instruction(&Instruction::End);
        f
    }

    fn emit_arraylist_remove(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I64), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32),
        ]);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(8, 2)));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(8));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I64Load(mem(0, 3)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(8));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(8));
        f.instruction(&Instruction::I32Mul);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I64Load(mem(0, 3)));
        f.instruction(&Instruction::I64Store(mem(0, 3)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        // w76c（D9）：结构修改 modCount++（迭代期间并发修改检测）。
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(12, 2)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem(12, 2)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::End);
        f
    }

    fn emit_arraylist_size(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::End);
        f
    }

    /// w95a（NF19）：HashSet 专用扩容助手。HashSet 条目布局与 HashMap 不同：
    /// 12 字节 `[key:i64 @0][occupied:i32 @8]`（HashMap 是 state@0/key@4/value@12）。
    /// 旧实现复用 `emit_hashcol_grow(12, false)`，按 HashMap 布局写入 state@0/key@4，
    /// 与 add/contains/remove 读取的 key@0/occupied@8 错位，负载因子越过 0.75 触发
    /// 扩容后大量键被当作空槽，出现「size 正确但 contains/迭代丢元素」。
    ///
    /// 当 `size*4 >= capacity*3` 时翻倍扩容，按内容（或 i64 键值）哈希重新线性
    /// 探测落位；`str_hash` 非空时键槽是被哈希字符串的指针。
    fn emit_hashset_grow(alloc_idx: u32, str_hash: Option<u32>) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = move |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // locals 1..10 i32：1=cap 2=size 3=old 4=newcap 5=newbuckets 6=i 7=entry 8=idx 9=newentry 10=tmp
        // 11=key(i64) 12=hash(i64)
        let mut f = wasm_encoder::Function::new(vec![(10, ValType::I32), (2, ValType::I64)]);
        let mut emit = |xs: &[Instruction]| {
            for x in xs { f.instruction(x); }
        };
        // l1 = cap; l2 = size
        emit(&[
            LocalGet(0), I32Load(mem(4, 2)), LocalSet(1),
            LocalGet(0), I32Load(mem(0, 2)), LocalSet(2),
        ]);
        // if size*4 < cap*3 → return
        emit(&[
            LocalGet(2), I32Const(4), I32Mul,
            LocalGet(1), I32Const(3), I32Mul,
            I32LtU,
            If(wasm_encoder::BlockType::Empty), Return, End,
        ]);
        // l3 = old_buckets; l4 = newcap = cap*2; l5 = alloc(newcap*12)
        emit(&[
            LocalGet(0), I32Load(mem(8, 2)), LocalSet(3),
            LocalGet(1), I32Const(2), I32Mul, LocalSet(4),
            LocalGet(4), I32Const(12), I32Mul, Call(alloc_idx), LocalSet(5),
        ]);
        // 清零新桶数组（newcap*12 字节）
        emit(&[
            I32Const(0), LocalSet(10),
            Block(wasm_encoder::BlockType::Empty),
            Loop(wasm_encoder::BlockType::Empty),
            LocalGet(10), LocalGet(4), I32Const(12), I32Mul, I32GeU, BrIf(1),
            LocalGet(5), LocalGet(10), I32Add, I32Const(0), I32Store8(mem(0, 0)),
            LocalGet(10), I32Const(1), I32Add, LocalSet(10),
            Br(0),
            End,
            End,
        ]);
        // 重插循环：i over old buckets
        emit(&[
            I32Const(0), LocalSet(6),
            Block(wasm_encoder::BlockType::Empty), // B_out
            Loop(wasm_encoder::BlockType::Empty),  // L_out
            LocalGet(6), LocalGet(1), I32GeU, BrIf(1),
            // entry = old + i*12
            LocalGet(3), LocalGet(6), I32Const(12), I32Mul, I32Add, LocalSet(7),
            // if occupied != 0
            LocalGet(7), I32Load(mem(8, 2)), I32Const(0), I32Ne,
            If(wasm_encoder::BlockType::Empty),
            // key = i64load(entry+0)
            LocalGet(7), I64Load(mem(0, 3)), LocalSet(11),
        ]);
        if let Some(h) = str_hash {
            emit(&[
                LocalGet(11), I32WrapI64, Call(h), LocalSet(12),
                LocalGet(12), LocalGet(12), I64Const(32), I64ShrU, I64Xor, LocalSet(12),
            ]);
        } else {
            emit(&[
                LocalGet(11), LocalGet(11), I64Const(32), I64ShrU, I64Xor, LocalSet(12),
            ]);
        }
        // idx = (hash & 0x7fffffff) % newcap；线性探测插入
        emit(&[
            LocalGet(12), I32WrapI64, I32Const(0x7fffffff), I32And,
            LocalGet(4), I32RemU, LocalSet(8),
            Block(wasm_encoder::BlockType::Empty), // B_in
            Loop(wasm_encoder::BlockType::Empty),  // L_in
            LocalGet(5), LocalGet(8), I32Const(12), I32Mul, I32Add, LocalSet(9),
            LocalGet(9), I32Load(mem(8, 2)), I32Eqz,
            If(wasm_encoder::BlockType::Empty),
            LocalGet(9), LocalGet(11), I64Store(mem(0, 3)),
            LocalGet(9), I32Const(1), I32Store(mem(8, 2)),
            Br(2),
            End, // If_np
            LocalGet(8), I32Const(1), I32Add, LocalGet(4), I32RemU, LocalSet(8),
            Br(0),
            End, // L_in
            End, // B_in
            End, // If_occ
            LocalGet(6), I32Const(1), I32Add, LocalSet(6),
            Br(0),
            End, // L_out
            End, // B_out
            LocalGet(0), LocalGet(4), I32Store(mem(4, 2)),
            LocalGet(0), LocalGet(5), I32Store(mem(8, 2)),
        ]);
        f.instruction(&Instruction::End);
        f
    }

    /// w59b：哈希容器扩容助手。桶布局：
    /// - HashMap（stride=20, has_value=true）：[state:i32@0][key:i64@4][value:i64@12]
    /// - HashSet（stride=12, has_value=false）：[state:i32@0][key:i64@4]
    /// 容器头：[size@0][capacity@4][buckets@8]。
    ///
    /// 当 `size*4 >= capacity*3`（负载因子 ≥ 0.75）时：新桶数 = 2*capacity，
    /// 分配并清零新桶数组，遍历旧桶把全部有效项按 home 重新线性探测落位，
    /// 最后写回 capacity 与 buckets 指针。get/contains/remove 直接读头字段，
    /// 无需改动。
    fn emit_hashcol_grow(
        alloc_idx: u32,
        stride: u32,
        has_value: bool,
        str_hash: Option<u32>,
    ) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = move |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // local 0 = map ptr；locals 1..9 = i32；local 10 = i64 key；local 11 = i64 hash
        let mut f = wasm_encoder::Function::new(vec![
            (9, ValType::I32),
            (2, ValType::I64),
        ]);
        fn emit(f: &mut wasm_encoder::Function, xs: &[wasm_encoder::Instruction]) {
            for x in xs {
                f.instruction(x);
            }
        }
        let sz = stride as i32;
        // l1 = cap, l2 = size
        emit(&mut f, &[
            LocalGet(0), I32Load(mem(4, 2)), LocalSet(1),
            LocalGet(0), I32Load(mem(0, 2)), LocalSet(2),
        ]);
        // if size*4 < cap*3 → return
        emit(&mut f, &[
            LocalGet(2), I32Const(4), I32Mul,
            LocalGet(1), I32Const(3), I32Mul,
            I32LtU,
            If(wasm_encoder::BlockType::Empty), Return, End,
        ]);
        // l3 = old_buckets; l4 = new_cap = cap*2; l5 = alloc(new_cap*stride)
        emit(&mut f, &[
            LocalGet(0), I32Load(mem(8, 2)), LocalSet(3),
            LocalGet(1), I32Const(2), I32Mul, LocalSet(4),
            LocalGet(4), I32Const(sz), I32Mul, Call(alloc_idx), LocalSet(5),
        ]);
        // 清零新桶数组：l6 从 0 到 new_cap*stride
        emit(&mut f, &[
            I32Const(0), LocalSet(6),
            Block(wasm_encoder::BlockType::Empty),
            Loop(wasm_encoder::BlockType::Empty),
            LocalGet(6), LocalGet(4), I32Const(sz), I32Mul, I32GeU, BrIf(1),
            LocalGet(5), LocalGet(6), I32Add, I32Const(0), I32Store8(mem(0, 0)),
            LocalGet(6), I32Const(1), I32Add, LocalSet(6),
            Br(0),
            End,
            End,
        ]);
        // 重插循环：l6 = i over old buckets
        emit(&mut f, &[
            I32Const(0), LocalSet(6),
            Block(wasm_encoder::BlockType::Empty), // B_out
            Loop(wasm_encoder::BlockType::Empty),  // L_out
            LocalGet(6), LocalGet(1), I32GeU, BrIf(1),
            // l7 = old_buckets + i*stride
            LocalGet(3), LocalGet(6), I32Const(sz), I32Mul, I32Add, LocalSet(7),
            // if state(entry) != 0
            LocalGet(7), I32Load(mem(0, 2)), I32Const(1), I32Eq,
            If(wasm_encoder::BlockType::Empty),
            // l10 = key = i64load(entry+4)
            LocalGet(7), I64Load(mem(4, 3)), LocalSet(10),
        ]);
        // l11 = 混合哈希：i64 键直接 `key ^ (key>>32)`；String 键先 __str_hash 再混合。
        if let Some(h) = str_hash {
            emit(&mut f, &[
                LocalGet(10), I32WrapI64, Call(h), LocalSet(11),
                LocalGet(11), LocalGet(11), I64Const(32), I64ShrU, I64Xor, LocalSet(11),
            ]);
        } else {
            emit(&mut f, &[
                LocalGet(10), LocalGet(10), I64Const(32), I64ShrU, I64Xor, LocalSet(11),
            ]);
        }
        // l8 = (hash & 0x7fffffff) % new_cap；开启探测插入 Block B_in { Loop L_in }
        emit(&mut f, &[
            LocalGet(11), I32WrapI64, I32Const(0x7fffffff), I32And,
            LocalGet(4), I32RemU, LocalSet(8),
            // 探测插入：Block B_in { Loop L_in { ... } }
            Block(wasm_encoder::BlockType::Empty), // B_in
            Loop(wasm_encoder::BlockType::Empty),  // L_in
            // l9 = new_buckets + idx*stride
            LocalGet(5), LocalGet(8), I32Const(sz), I32Mul, I32Add, LocalSet(9),
            // if state(np)==0 { 写入; br 2 }  (frames: If_np=0, L_in=1, B_in=2)
            LocalGet(9), I32Load(mem(0, 2)), I32Eqz,
            If(wasm_encoder::BlockType::Empty),
        ]);
        // 写入 state=1, key, 可选 value
        emit(&mut f, &[
            LocalGet(9), I32Const(1), I32Store(mem(0, 2)),
            LocalGet(9), LocalGet(10), I64Store(mem(4, 3)),
        ]);
        if has_value {
            emit(&mut f, &[
                LocalGet(9), LocalGet(7), I64Load(mem(12, 3)), I64Store(mem(12, 3)),
            ]);
        }
        emit(&mut f, &[
            Br(2),
            End, // If_np
            // idx = (idx+1) % new_cap
            LocalGet(8), I32Const(1), I32Add, LocalGet(4), I32RemU, LocalSet(8),
            Br(0),
            End, // L_in
            End, // B_in
            End, // If_entry
            // i++
            LocalGet(6), I32Const(1), I32Add, LocalSet(6),
            Br(0),
            End, // L_out
            End, // B_out
            // 写回头字段：capacity = new_cap, buckets = new_buckets
            LocalGet(0), LocalGet(4), I32Store(mem(4, 2)),
            LocalGet(0), LocalGet(5), I32Store(mem(8, 2)),
        ]);
        // 函数体结束 END（wasm_encoder 不会自动补函数末尾的 End）。
        f.instruction(&Instruction::End);
        f
    }

    fn emit_hashmap_new(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        let mut f = wasm_encoder::Function::new(vec![(1, ValType::I32), (1, ValType::I32)]);
        // w61a：头部扩展为 16 字节（0=size, 4=capacity, 8=buckets, 12=modCount）。
        // w69d：再扩展为 32 字节，追加 16=ord_ptr / 20=ord_cap / 24=ord_len，
        // 维护插入序键表（for-in 按插入序迭代，对齐 cjc 1.0.5）。
        // w223a：头部再扩展为 48 字节，44 = 逻辑 capacity（cjc 报告的 capacity，
        // 与内部桶数 offset 4 解耦：集合构造后逻辑容量 = 元素数，但桶数仍为
        // 16 以免改变哈希布局）。
        f.instruction(&Instruction::I32Const(48));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(0));
        f.instruction(&Instruction::I32Const(320));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(1));
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::I32Const(320));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store8(mem(0, 0)));
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::I32Store(mem(4, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Store(mem(8, 2)));
        // w61a：modCount = 0
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(12, 2)));
        // w69d：ord_ptr / ord_cap / ord_len = 0（插入序键表惰性分配）
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(16, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(20, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(24, 2)));
        // w158c：@28 写 HashMap magic（保留槽），供 __iface_kind 识别 Map 种类。
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(IFACE_MAGIC_MAP));
        f.instruction(&Instruction::I32Store(mem(28, 2)));
        // w223a：@44 写逻辑容量（cjc 默认 HashMap 容量 16）。
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::I32Store(mem(44, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::End);
        f
    }

    /// w69d：向 HashMap 头部追加新键到「插入序键表」（ord）。
    /// 头部布局：16=ord_ptr，20=ord_cap，24=ord_len；ord 为 i64 键槽数组。
    /// 需调用方为 put/put_str 预留 i32 局部 9..14（ord,olen,ocap,nptr,newcap）。
    fn emit_hashmap_ord_append(&self, f: &mut wasm_encoder::Function, key_is_str: bool) {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
        // ord = map[16]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(16, 2)));
        f.instruction(&LocalSet(9));
        // if ord == 0 → 初始分配 16 键（128 字节）
        f.instruction(&LocalGet(9));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(128));
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(9));
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(9));
        f.instruction(&I32Store(mem(16, 2)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(16));
        f.instruction(&I32Store(mem(20, 2)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(0));
        f.instruction(&I32Store(mem(24, 2)));
        f.instruction(&End);
        // olen = map[24]; ocap = map[20]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(24, 2)));
        f.instruction(&LocalSet(10));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(20, 2)));
        f.instruction(&LocalSet(11));
        // if olen == ocap → 翻倍扩容
        f.instruction(&LocalGet(10));
        f.instruction(&LocalGet(11));
        f.instruction(&I32Eq);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(11));
        f.instruction(&I32Const(2));
        f.instruction(&I32Mul);
        f.instruction(&LocalSet(13));
        f.instruction(&LocalGet(13));
        f.instruction(&I32Const(8));
        f.instruction(&I32Mul);
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(12));
        // memory.copy(nptr, ord, olen*8)
        f.instruction(&LocalGet(12));
        f.instruction(&LocalGet(9));
        f.instruction(&LocalGet(10));
        f.instruction(&I32Const(8));
        f.instruction(&I32Mul);
        f.instruction(&MemoryCopy { src_mem: 0, dst_mem: 0 });
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(12));
        f.instruction(&I32Store(mem(16, 2)));
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(13));
        f.instruction(&I32Store(mem(20, 2)));
        f.instruction(&LocalGet(12));
        f.instruction(&LocalSet(9));
        f.instruction(&End);
        // ord[olen] = key
        f.instruction(&LocalGet(9));
        f.instruction(&LocalGet(10));
        f.instruction(&I32Const(8));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalGet(1));
        if key_is_str {
            f.instruction(&I64ExtendI32U);
        }
        f.instruction(&I64Store(mem(0, 3)));
        // map[24] = olen + 1
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(10));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&I32Store(mem(24, 2)));
    }

    fn emit_hashmap_put(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // locals 3..8 = cap/buckets/hash/idx/addr；w69d 追加 9..14 供插入序键表使用。
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
        ]);
        // w59b：插入前按需扩容（负载因子 ≥ 0.75 时桶数翻倍 + rehash）。
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(self.func_indices[RT_HASHMAP_GROW]));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(4, 2)));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(8, 2)));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(32));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::I32Const(0x7fffffff));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32RemU);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(20));
            f.instruction(&Instruction::I32Mul);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Load(mem(0, 2)));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Store(mem(0, 2)));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I64Store(mem(4, 3)));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I64Store(mem(12, 3)));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Load(mem(0, 2)));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Store(mem(0, 2)));
                // w81d（D2）：仅在「新键插入」时 modCount++（供迭代期间并发修改
                // 检测）。cjc 允许迭代中修改已存在键的值（只改值不改结构），故
                // 更新分支不得递增版本，否则误抛 ConcurrentModificationException。
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Load(mem(12, 2)));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Store(mem(12, 2)));
                // w69d：新键 → 记录插入序
                self.emit_hashmap_ord_append(&mut f, false);
                f.instruction(&Instruction::Br(2));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I64Load(mem(4, 3)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I64Eq);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I64Store(mem(12, 3)));
                f.instruction(&Instruction::Br(2));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32RemU);
            f.instruction(&Instruction::LocalSet(6));
            f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f
    }

    fn emit_hashmap_get(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
        ]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(4, 2)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(8, 2)));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(32));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::I32Const(0x7fffffff));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32RemU);
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::I64Const(0));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(20));
            f.instruction(&Instruction::I32Mul);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(6));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Load(mem(0, 2)));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::I64Const(0));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I64Load(mem(4, 3)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I64Eq);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I64Load(mem(12, 3)));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32RemU);
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::Unreachable);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f
    }

    fn emit_hashmap_contains(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
        ]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(4, 2)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(8, 2)));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(32));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::I32Const(0x7fffffff));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32RemU);
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Const(20));
            f.instruction(&Instruction::I32Mul);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(6));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Load(mem(0, 2)));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I64Load(mem(4, 3)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I64Eq);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32RemU);
            f.instruction(&Instruction::LocalSet(4));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::Unreachable);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f
    }

    fn emit_hashmap_remove(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        fn emit(f: &mut wasm_encoder::Function, xs: &[Instruction]) {
            for x in xs { f.instruction(x); }
        }
        // w57b：删除后回填（backward-shift）——固定 16 桶线性探测下，直接清空
        // 被删桶会在探测链中留下空洞，使后续键的 contains/get 提前判定“不存在”。
        // 删除后沿链扫描，把之后每个元素按“从 home 探测到首个空桶”重新落位，
        // 直到遇到原本就空的桶为止，从而闭合探测链。put/get/contains 无需改动。
        // params 0=map(i32),1=key(i64)；locals:
        //   2=cap 3=buckets 4=idx 5=probes 6=addr/kaddr 7=k 8=p 9=tmpidx (i32)
        //   10=res 11=key2 12=val2 (i64)
        let mut f = wasm_encoder::Function::new(vec![
            (8, ValType::I32), (3, ValType::I64),
        ]);
        // cap / buckets
        emit(&mut f, &[
            LocalGet(0), I32Load(mem(4, 2)), LocalSet(2),
            LocalGet(0), I32Load(mem(8, 2)), LocalSet(3),
        ]);
        // res = 0
        emit(&mut f, &[I64Const(0), LocalSet(10)]);
        // idx = ((key ^ (key>>32)) & 0x7fffffff) % cap
        emit(&mut f, &[
            LocalGet(1), LocalGet(1), I64Const(32), I64ShrU, I64Xor,
            I32WrapI64, I32Const(0x7fffffff), I32And,
            LocalGet(2), I32RemU, LocalSet(4),
        ]);
        // probes = 0
        emit(&mut f, &[I32Const(0), LocalSet(5)]);
        emit(&mut f, &[Block(wasm_encoder::BlockType::Empty)]); // OUT
        emit(&mut f, &[Loop(wasm_encoder::BlockType::Empty)]);  // LOOP
        {
            // if probes >= cap → OUT
            emit(&mut f, &[
                LocalGet(5), LocalGet(2), I32GeU,
                If(wasm_encoder::BlockType::Empty), Br(2), End,
            ]);
            // addr = buckets + idx*20
            emit(&mut f, &[
                LocalGet(3), LocalGet(4), I32Const(20), I32Mul, I32Add, LocalSet(6),
            ]);
            // if status(addr)==0 → OUT
            emit(&mut f, &[
                LocalGet(6), I32Load(mem(0, 2)), I32Eqz,
                If(wasm_encoder::BlockType::Empty), Br(2), End,
            ]);
            // if status==1 && key match → 命中
            emit(&mut f, &[
                LocalGet(6), I32Load(mem(0, 2)), I32Const(1), I32Eq,
                If(wasm_encoder::BlockType::Empty),          // IF1
                LocalGet(6), I64Load(mem(4, 3)), LocalGet(1), I64Eq,
                If(wasm_encoder::BlockType::Empty),          // IF2
            ]);
            {
                // res = val; status(addr)=0; size--
                emit(&mut f, &[
                    LocalGet(6), I64Load(mem(12, 3)), LocalSet(10),
                    LocalGet(6), I32Const(0), I32Store(mem(0, 2)),
                    LocalGet(0), LocalGet(0), I32Load(mem(0, 2)),
                    I32Const(1), I32Sub, I32Store(mem(0, 2)),
                    // w61a：modCount++
                    LocalGet(0), LocalGet(0), I32Load(mem(12, 2)),
                    I32Const(1), I32Add, I32Store(mem(12, 2)),
                    // k = (idx+1) % cap
                    LocalGet(4), I32Const(1), I32Add, LocalGet(2), I32RemU, LocalSet(7),
                ]);
                // 回填扫描
                emit(&mut f, &[Block(wasm_encoder::BlockType::Empty)]); // SHIFT_OUT
                emit(&mut f, &[Loop(wasm_encoder::BlockType::Empty)]);  // SHIFT_LOOP
                {
                    // if status(k)==0 → SHIFT_OUT (链尾)
                    emit(&mut f, &[
                        LocalGet(3), LocalGet(7), I32Const(20), I32Mul, I32Add,
                        I32Load(mem(0, 2)), I32Eqz,
                        If(wasm_encoder::BlockType::Empty), Br(2), End,
                    ]);
                    // kaddr = buckets + k*20; key2=load(kaddr+4); val2=load(kaddr+12)
                    emit(&mut f, &[
                        LocalGet(3), LocalGet(7), I32Const(20), I32Mul, I32Add, LocalSet(6),
                        LocalGet(6), I64Load(mem(4, 3)), LocalSet(11),
                        LocalGet(6), I64Load(mem(12, 3)), LocalSet(12),
                        // 清空 k
                        LocalGet(6), I32Const(0), I32Store(mem(0, 2)),
                        // tmpidx = home(key2) = ((key2 ^ (key2>>32)) & 0x7fffffff) % cap
                        LocalGet(11), LocalGet(11), I64Const(32), I64ShrU, I64Xor,
                        I32WrapI64, I32Const(0x7fffffff), I32And,
                        LocalGet(2), I32RemU, LocalSet(9),
                    ]);
                    // 从 home 探测首个空桶并落位
                    emit(&mut f, &[Block(wasm_encoder::BlockType::Empty)]); // REINSERT_OUT
                    emit(&mut f, &[Loop(wasm_encoder::BlockType::Empty)]);  // REINSERT_LOOP
                    {
                        emit(&mut f, &[
                            LocalGet(3), LocalGet(9), I32Const(20), I32Mul, I32Add, LocalSet(8),
                        ]);
                        emit(&mut f, &[
                            LocalGet(8), I32Load(mem(0, 2)), I32Eqz,
                            If(wasm_encoder::BlockType::Empty),
                            LocalGet(8), I32Const(1), I32Store(mem(0, 2)),
                            LocalGet(8), LocalGet(11), I64Store(mem(4, 3)),
                            LocalGet(8), LocalGet(12), I64Store(mem(12, 3)),
                            Br(2),
                            End,
                        ]);
                        emit(&mut f, &[
                            LocalGet(9), I32Const(1), I32Add, LocalGet(2), I32RemU, LocalSet(9),
                            Br(0),
                        ]);
                    }
                    emit(&mut f, &[End, End]); // REINSERT_LOOP, REINSERT_OUT
                    // k = (k+1)%cap; 继续 SHIFT_LOOP
                    emit(&mut f, &[
                        LocalGet(7), I32Const(1), I32Add, LocalGet(2), I32RemU, LocalSet(7),
                        Br(0),
                    ]);
                }
                emit(&mut f, &[End, End]); // SHIFT_LOOP, SHIFT_OUT
                // 退出 OUT：depth 0=IF2,1=IF1,2=LOOP,3=OUT
                emit(&mut f, &[Br(3)]);
            }
            emit(&mut f, &[End, End]); // IF2, IF1
            // idx=(idx+1)%cap; probes++; continue
            emit(&mut f, &[
                LocalGet(4), I32Const(1), I32Add, LocalGet(2), I32RemU, LocalSet(4),
                LocalGet(5), I32Const(1), I32Add, LocalSet(5),
                Br(0),
            ]);
        }
        emit(&mut f, &[End, End]); // LOOP, OUT
        emit(&mut f, &[LocalGet(10)]);
        emit(&mut f, &[End]); // 函数体终止
        f
    }

    fn emit_hashmap_size(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::End);
        f
    }

    fn emit_hashset_new(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        let mut f = wasm_encoder::Function::new(vec![(1, ValType::I32), (1, ValType::I32)]);
        // w61a：头部扩展为 16 字节（0=size, 4=capacity, 8=entries, 12=modCount）。
        // w94a：再扩展 16 字节（16=ord 指针, 20=ord cap, 24=ord len），供用户
        // Hashable 元素按插入序迭代（对齐 cjc 的 for-in/toArray 顺序）。
        // w99b（NFC4）：再扩展 16 字节（28=空闲槽栈指针, 32=空闲槽栈深度,
        // 36=槽存活字节表指针, 40=保留），实现「墓碑位图 + LIFO 空闲槽复用」，
        // 使 remove 后重插的元素回到原插入序位置（对齐 cjc HashSet）。
        f.instruction(&Instruction::I32Const(48));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(0));
        f.instruction(&Instruction::I32Const(192));
        f.instruction(&Instruction::Call(alloc_idx));
        f.instruction(&Instruction::LocalSet(1));
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::I32Const(192));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store8(mem(0, 0)));
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Const(WASI_SCRATCH));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::Br(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(0, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::I32Store(mem(4, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Store(mem(8, 2)));
        // w61a：modCount = 0
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(12, 2)));
        // w94a：插入序表初始化 ord=0 / ocap=16 / olen=0（首次 add_struct 惰性分配）
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(16, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::I32Store(mem(20, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(24, 2)));
        // w99b（NFC4）：空闲槽栈 / 槽存活字节表惰性分配（首次插入序表分配时初始化）。
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(28, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(32, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(36, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(IFACE_MAGIC_SET));
        f.instruction(&Instruction::I32Store(mem(40, 2)));
        // w223a：@44 写逻辑容量（cjc 默认 HashSet 容量 16）。
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::I32Store(mem(44, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::End);
        f
    }

    fn emit_hashset_add(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // w99b（NFC5）：i64 标量键同样维护插入序表（cjc 迭代 = 插入序）。
        // 局部 2..7 为桶探测用；8..15 供插入序表插入助手使用。
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32),
        ]);
        // w59b：插入前按需扩容（负载因子 ≥ 0.75 时桶数翻倍 + rehash）。
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(self.func_indices[RT_HASHSET_GROW]));
        // w61a：modCount++（供迭代期间并发修改检测）。
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(12, 2)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem(12, 2)));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(4, 2)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(8, 2)));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(32));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::I32Const(0x7fffffff));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32RemU);
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(12));
            f.instruction(&Instruction::I32Mul);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(6));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Load(mem(8, 2)));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I64Store(mem(0, 3)));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Store(mem(8, 2)));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Load(mem(0, 2)));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Store(mem(0, 2)));
                // w99b（NFC5）：新增元素记入插入序表（空闲槽 LIFO 复用）。
                self.emit_hashset_ord_append(&mut f, false, 8);
                f.instruction(&Instruction::Br(2));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I64Load(mem(0, 3)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I64Eq);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32RemU);
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f
    }

    fn emit_hashset_contains(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
        ]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(4, 2)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(8, 2)));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I64Const(32));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::I64Xor);
        f.instruction(&Instruction::I32WrapI64);
        f.instruction(&Instruction::I32Const(0x7fffffff));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32RemU);
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::Block(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Const(12));
            f.instruction(&Instruction::I32Mul);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(6));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Load(mem(8, 2)));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I64Load(mem(0, 3)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I64Eq);
            f.instruction(&Instruction::If(wasm_encoder::BlockType::Empty));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32RemU);
            f.instruction(&Instruction::LocalSet(4));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::Unreachable);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f
    }

    fn emit_hashset_size(&self) -> wasm_encoder::Function {
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem(0, 2)));
        f.instruction(&Instruction::I64ExtendI32S);
        f.instruction(&Instruction::End);
        f
    }

    // ── w56d: 容器方法余项 ───────────────────────────────────────────────

    /// __arraylist_insert(list: i32, idx: i64, val: i64)：先 append 扩容并置尾，
    /// 再把 [idx, len-2] 的元素整体右移一位，最后写入 data[idx] = val。
    fn emit_arraylist_insert(&self, append_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params 0=list,1=idx,2=val; locals 3=len(i32),4=data(i32),5=i(i32)
        let mut f = wasm_encoder::Function::new(vec![(3, ValType::I32)]);
        // append(list, val)
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(2));
        f.instruction(&Call(append_idx));
        // len = load(list, 0); data = load(list, 8)
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(3));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalSet(4));
        // i = len - 1
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(1));
        f.instruction(&I32Sub);
        f.instruction(&LocalSet(5));
        // while i > idx: data[i] = data[i-1]; i--
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(1));
        f.instruction(&I32WrapI64);
        f.instruction(&I32LeU);
        f.instruction(&BrIf(1));
        // data + i*8 ← data + (i-1)*8
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(5));
        f.instruction(&I32Const(8));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(5));
        f.instruction(&I32Const(1));
        f.instruction(&I32Sub);
        f.instruction(&I32Const(8));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&I64Load(mem(0, 3)));
        f.instruction(&I64Store(mem(0, 3)));
        f.instruction(&LocalGet(5));
        f.instruction(&I32Const(1));
        f.instruction(&I32Sub);
        f.instruction(&LocalSet(5));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        // data[idx] = val
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(1));
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(8));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalGet(2));
        f.instruction(&I64Store(mem(0, 3)));
        f.instruction(&End);
        f
    }

    /// w97a（NFB1）：开放寻址（线性探测）删除的「后向簇重排」。
    ///
    /// 直接清 occupied 会在探测链中间留下空槽，使后续本应探测越过该槽的键
    /// 不可达（cjc `contains` 为 true 而 cjwasm 为 false）。此处按标准
    /// backward-shift deletion：从空洞 hole 之后沿簇前进，把「home 槽不在
    /// 环区间 (hole, j] 内」的条目依次后移入空洞，最终在空洞处清 occupied=0。
    /// 维持「任一键从其 home 槽到自身槽位之间无空槽」的不变式，contains/grow
    /// 等既有探测逻辑无需改动。
    ///
    /// 约定（调用方提供局部编号）：cap 为桶数、entries 为桶数组、hole 为被删
    /// 槽位（进入时其 occupied 仍为 1，助手负责最终清零）；addr/j/addr_j/k 为
    /// i32 暂存；val_i64 保存条目键值；str_hash 为 Some((__str_hash 索引, h_i64
    /// 局部)) 时按字符串内容哈希，None 时按 i64 值 `v ^ (v>>32)` 哈希。
    fn emit_hashset_backshift_delete(
        f: &mut wasm_encoder::Function,
        cap: u32,
        entries: u32,
        hole: u32,
        addr: u32,
        j: u32,
        addr_j: u32,
        k: u32,
        val_i64: u32,
        str_hash: Option<(u32, u32)>,
    ) {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // j = hole
        f.instruction(&LocalGet(hole));
        f.instruction(&LocalSet(j));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            // j = (j + 1) % cap
            f.instruction(&LocalGet(j));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(cap));
            f.instruction(&I32RemU);
            f.instruction(&LocalSet(j));
            // addr_j = entries + j*12
            f.instruction(&LocalGet(entries));
            f.instruction(&LocalGet(j));
            f.instruction(&I32Const(12));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(addr_j));
            // 空槽 → 结束
            f.instruction(&LocalGet(addr_j));
            f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&I32Eqz);
            f.instruction(&BrIf(1));
            // val = i64load(addr_j)
            f.instruction(&LocalGet(addr_j));
            f.instruction(&I64Load(mem(0, 3)));
            f.instruction(&LocalSet(val_i64));
            // k = (hash(val) & 0x7fffffff) % cap
            if let Some((h_fn, h_tmp)) = str_hash {
                f.instruction(&LocalGet(val_i64));
                f.instruction(&I32WrapI64);
                f.instruction(&Call(h_fn));
                f.instruction(&LocalSet(h_tmp));
                f.instruction(&LocalGet(h_tmp));
                f.instruction(&LocalGet(h_tmp));
            } else {
                f.instruction(&LocalGet(val_i64));
                f.instruction(&LocalGet(val_i64));
            }
            f.instruction(&I64Const(32));
            f.instruction(&I64ShrU);
            f.instruction(&I64Xor);
            f.instruction(&I32WrapI64);
            f.instruction(&I32Const(0x7fffffff));
            f.instruction(&I32And);
            f.instruction(&LocalGet(cap));
            f.instruction(&I32RemU);
            f.instruction(&LocalSet(k));
            // 是否后移：(j>hole && (k<=hole || k>j)) || (j<hole && (k<=hole && k>j))
            f.instruction(&LocalGet(j));
            f.instruction(&LocalGet(hole));
            f.instruction(&I32GtU);
            f.instruction(&LocalGet(k));
            f.instruction(&LocalGet(hole));
            f.instruction(&I32LeU);
            f.instruction(&LocalGet(k));
            f.instruction(&LocalGet(j));
            f.instruction(&I32GtU);
            f.instruction(&I32Or);
            f.instruction(&I32And);
            f.instruction(&LocalGet(j));
            f.instruction(&LocalGet(hole));
            f.instruction(&I32LtU);
            f.instruction(&LocalGet(k));
            f.instruction(&LocalGet(hole));
            f.instruction(&I32LeU);
            f.instruction(&LocalGet(k));
            f.instruction(&LocalGet(j));
            f.instruction(&I32GtU);
            f.instruction(&I32And);
            f.instruction(&I32And);
            f.instruction(&I32Or);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                // addr = entries + hole*12；条目 j → hole
                f.instruction(&LocalGet(entries));
                f.instruction(&LocalGet(hole));
                f.instruction(&I32Const(12));
                f.instruction(&I32Mul);
                f.instruction(&I32Add);
                f.instruction(&LocalSet(addr));
                f.instruction(&LocalGet(addr));
                f.instruction(&LocalGet(val_i64));
                f.instruction(&I64Store(mem(0, 3)));
                f.instruction(&LocalGet(addr));
                f.instruction(&I32Const(1));
                f.instruction(&I32Store(mem(8, 2)));
                // hole = j
                f.instruction(&LocalGet(j));
                f.instruction(&LocalSet(hole));
            }
            f.instruction(&End);
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        // 清最终空洞 occupied = 0
        f.instruction(&LocalGet(entries));
        f.instruction(&LocalGet(hole));
        f.instruction(&I32Const(12));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalSet(addr));
        f.instruction(&LocalGet(addr));
        f.instruction(&I32Const(0));
        f.instruction(&I32Store(mem(8, 2)));
    }

    /// __hashset_remove(set: i32, val: i64)：12 字节条目 [val:i64 @0][occupied:i32 @8]。
    fn emit_hashset_remove(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params 0=set,1=val; locals 2=cap,3=entries,4=idx/hole,5=probes,6=addr (i32)
        // w97a（NFB1）：7=j 8=addr_j 9=k(home) (i32)，10=entry_val (i64)。
        // w99b（NFC4）：11..18 供插入序表删除（墓碑 + 空闲槽压栈）助手使用。
        let mut f = wasm_encoder::Function::new(vec![
            (8, ValType::I32), (1, ValType::I64), (8, ValType::I32),
        ]);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalSet(2)); // cap
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalSet(3)); // entries
        // idx = (hash(val)) % cap
        f.instruction(&LocalGet(1));
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(32));
        f.instruction(&I64ShrU);
        f.instruction(&I64Xor);
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(0x7fffffff));
        f.instruction(&I32And);
        f.instruction(&LocalGet(2));
        f.instruction(&I32RemU);
        f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(5)); // probes
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            // probes >= cap → return
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(2));
            f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            // addr = entries + idx*12
            f.instruction(&LocalGet(3));
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(12));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(6));
            // empty slot → return
            f.instruction(&LocalGet(6));
            f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&I32Eqz);
            f.instruction(&BrIf(1));
            // val == param → 后向簇重排删除，size--，return
            f.instruction(&LocalGet(6));
            f.instruction(&I64Load(mem(0, 3)));
            f.instruction(&LocalGet(1));
            f.instruction(&I64Eq);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                // w97a（NFB1）：hole=4（idx），用后向簇重排维护探测链。
                Self::emit_hashset_backshift_delete(&mut f, 2, 3, 4, 6, 7, 8, 9, 10, None);
                f.instruction(&LocalGet(0));
                f.instruction(&LocalGet(0));
                f.instruction(&I32Load(mem(0, 2)));
                f.instruction(&I32Const(1));
                f.instruction(&I32Sub);
                f.instruction(&I32Store(mem(0, 2)));
                // w99b（NFC4）：从插入序表移除该键并把槽号压入空闲栈（LIFO 复用）。
                self.emit_hashset_ord_remove(&mut f, false, HashsetOrdCmp::I64, 11);
                f.instruction(&Br(2));
            }
            f.instruction(&End);
            // idx = (idx+1)%cap; probes++
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32RemU);
            f.instruction(&LocalSet(4));
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(5));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w95a（NF20）：`__hashset_add_str(set: i32, key: i32)` —— String 元素按**内容**
    /// 去重插入（对照 `__hashmap_put_str`）。条目布局 12 字节 `[key:i64 @0][occupied:i32 @8]`，
    /// 键槽存字符串指针，哈希用 `__str_hash`、相等用 `__checked_str_eq`。
    fn emit_hashset_add_str(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let grow_idx = self.func_indices[RT_HASHSET_GROW_STR];
        let str_hash_idx = self.func_indices[RT_STR_HASH];
        let str_eq_idx = self.func_indices[RT_CHK_STR_EQ];
        // params 0=set,1=key; locals 2=cap 3=buckets 4=idx 5=entry (i32); 6=h(i64)
        // w96a（NF22）：追加 12 个 i32 局部（7..18），供插入序表追加助手使用
        // （helpers 固定占用 14..18）。
        let mut f = wasm_encoder::Function::new(vec![
            (4, ValType::I32), (1, ValType::I64), (12, ValType::I32),
        ]);
        // 负载因子扩容（按内容哈希 rehash）
        f.instruction(&LocalGet(0));
        f.instruction(&Call(grow_idx));
        // modCount++
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(12, 2)));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&I32Store(mem(12, 2)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalSet(2));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalSet(3));
        // w154：cap == 0（未 put 过的空 map）时 hash % cap 除零——先返回 miss。
        f.instruction(&LocalGet(2));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(0));
        f.instruction(&Return);
        f.instruction(&End);

        // h = __str_hash(key); idx = ((h ^ (h>>32)) & 0x7fffffff) % cap
        f.instruction(&LocalGet(1));
        f.instruction(&Call(str_hash_idx));
        f.instruction(&LocalSet(6));
        f.instruction(&LocalGet(6));
        f.instruction(&LocalGet(6));
        f.instruction(&I64Const(32));
        f.instruction(&I64ShrU);
        f.instruction(&I64Xor);
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(0x7fffffff));
        f.instruction(&I32And);
        f.instruction(&LocalGet(2));
        f.instruction(&I32RemU);
        f.instruction(&LocalSet(4));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(3));
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(12));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(5));
            // 空槽 → 插入
            f.instruction(&LocalGet(5));
            f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&I32Eqz);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&LocalGet(5));
                f.instruction(&LocalGet(1));
                f.instruction(&I64ExtendI32U);
                f.instruction(&I64Store(mem(0, 3)));
                f.instruction(&LocalGet(5));
                f.instruction(&I32Const(1));
                f.instruction(&I32Store(mem(8, 2)));
                f.instruction(&LocalGet(0));
                f.instruction(&LocalGet(0));
                f.instruction(&I32Load(mem(0, 2)));
                f.instruction(&I32Const(1));
                f.instruction(&I32Add);
                f.instruction(&I32Store(mem(0, 2)));
                // w96a（NF22）：新元素追加到插入序表（cjc 迭代/ toArray/ clone 顺序）。
                self.emit_hashset_ord_append(&mut f, true, 11);
                f.instruction(&Br(2));
            }
            f.instruction(&End);
            // 内容相等 → 已存在，返回
            f.instruction(&LocalGet(5));
            f.instruction(&I64Load(mem(0, 3)));
            f.instruction(&I32WrapI64);
            f.instruction(&LocalGet(1));
            f.instruction(&Call(str_eq_idx));
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&Br(2));
            f.instruction(&End);
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32RemU);
            f.instruction(&LocalSet(4));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w95a（NF20）：`__hashset_contains_str(set: i32, key: i32) -> i32` —— 按内容判定。
    fn emit_hashset_contains_str(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let str_hash_idx = self.func_indices[RT_STR_HASH];
        let str_eq_idx = self.func_indices[RT_CHK_STR_EQ];
        // params 0=set,1=key; locals 2=cap 3=buckets 4=idx 5=probes 6=entry (i32); 7=h(i64)
        let mut f = wasm_encoder::Function::new(vec![(5, ValType::I32), (1, ValType::I64)]);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalSet(2));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalSet(3));
        // w154：cap == 0（未 put 过的空 map）时 hash % cap 除零——先返回 miss。
        f.instruction(&LocalGet(2));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(0));
        f.instruction(&Return);
        f.instruction(&End);

        f.instruction(&LocalGet(1));
        f.instruction(&Call(str_hash_idx));
        f.instruction(&LocalSet(7));
        f.instruction(&LocalGet(7));
        f.instruction(&LocalGet(7));
        f.instruction(&I64Const(32));
        f.instruction(&I64ShrU);
        f.instruction(&I64Xor);
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(0x7fffffff));
        f.instruction(&I32And);
        f.instruction(&LocalGet(2));
        f.instruction(&I32RemU);
        f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(5));
        f.instruction(&Block(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(2));
            f.instruction(&I32GeU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&I32Const(0));
            f.instruction(&Br(2));
            f.instruction(&End);
            f.instruction(&LocalGet(3));
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(12));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(6));
            f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&I32Eqz);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&I32Const(0));
            f.instruction(&Br(2));
            f.instruction(&End);
            f.instruction(&LocalGet(6));
            f.instruction(&I64Load(mem(0, 3)));
            f.instruction(&I32WrapI64);
            f.instruction(&LocalGet(1));
            f.instruction(&Call(str_eq_idx));
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&I32Const(1));
            f.instruction(&Br(2));
            f.instruction(&End);
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32RemU);
            f.instruction(&LocalSet(4));
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(5));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&Unreachable);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w95a（NF20）：`__hashset_remove_str(set: i32, key: i32)` —— 按内容删除。
    fn emit_hashset_remove_str(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let str_hash_idx = self.func_indices[RT_STR_HASH];
        let str_eq_idx = self.func_indices[RT_CHK_STR_EQ];
        // params 0=set,1=key; locals 2=cap 3=buckets 4=idx 5=probes 6=entry (i32); 7=h(i64)
        // w97a（NFB1）：12=j 13=addr_j 14=home (i32)，15=entry_val 16=h_tmp (i64)。
        // w99b（NFC4）：17..24 供插入序表删除（墓碑 + 空闲槽压栈）助手使用。
        let mut f = wasm_encoder::Function::new(vec![
            (5, ValType::I32), (1, ValType::I64), (4, ValType::I32),
            (3, ValType::I32), (2, ValType::I64), (8, ValType::I32),
        ]);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalSet(2));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalSet(3));
        // w154：cap == 0（未 put 过的空 set/map）时 hash % cap 除零——先返回 miss。
        f.instruction(&LocalGet(2));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(0));
        f.instruction(&Return);
        f.instruction(&End);

        f.instruction(&LocalGet(1));
        f.instruction(&Call(str_hash_idx));
        f.instruction(&LocalSet(7));
        f.instruction(&LocalGet(7));
        f.instruction(&LocalGet(7));
        f.instruction(&I64Const(32));
        f.instruction(&I64ShrU);
        f.instruction(&I64Xor);
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(0x7fffffff));
        f.instruction(&I32And);
        f.instruction(&LocalGet(2));
        f.instruction(&I32RemU);
        f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(5));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(2));
            f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(3));
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(12));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(6));
            f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&I32Eqz);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(6));
            f.instruction(&I64Load(mem(0, 3)));
            f.instruction(&I32WrapI64);
            f.instruction(&LocalGet(1));
            f.instruction(&Call(str_eq_idx));
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                // w97a（NFB1）：hole=4（idx），后向簇重排维护探测链（str 版本按内容哈希）。
                Self::emit_hashset_backshift_delete(
                    &mut f, 2, 3, 4, 6, 12, 13, 14, 15, Some((str_hash_idx, 16)),
                );
                f.instruction(&LocalGet(0));
                f.instruction(&LocalGet(0));
                f.instruction(&I32Load(mem(0, 2)));
                f.instruction(&I32Const(1));
                f.instruction(&I32Sub);
                f.instruction(&I32Store(mem(0, 2)));
                // w99b（NFC4）：从插入序表移除该键并把槽号压入空闲栈（LIFO 复用，
                // 重插回到原插入序位置）。取代此前的左移压缩（压缩会丢失槽位、
                // 重插只能追加到表尾，与 cjc 的顺序不一致）。
                self.emit_hashset_ord_remove(&mut f, true, HashsetOrdCmp::Str(str_eq_idx), 17);
                f.instruction(&Br(2));
            }
            f.instruction(&End);
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32RemU);
            f.instruction(&LocalSet(4));
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(5));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// __hashmap_keys(map: i32, mode: i32, esize: i32, eq_fn: i32) → 原生数组指针：
    /// 按 mode 取 key(0)/val(1)，按 esize(4/8) 写入新数组，数组头 4 字节为条目数。
    /// eq_fn==0：扫描 20 字节桶（普通键）。eq_fn!=0（w94a）：按 w69d 插入序键表
    /// 遍历（与 for-in 一致），逐键用 `__hashmap_contains_struct` 判定存活、用
    /// `__hashmap_get_struct` 取当前值——用户 Hashable 键（struct/class/enum/
    /// Option<...>）的 keys()/values()/removeIf 快照顺序对齐 cjc 插入序。
    fn build_rt_hashmap_keys(&self, alloc_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let con_struct = self.func_indices.get(RT_HASHMAP_CONTAINS_STRUCT).copied().unwrap_or(0);
        let get_struct = self.func_indices.get(RT_HASHMAP_GET_STRUCT).copied().unwrap_or(0);
        let hashop = self.func_indices.get(RT_HASHMAP_STRUCT_HASHOP).copied();
        let hash_ty = self.find_or_create_func_type_idx(&[ValType::I32], &[ValType::I64]);
        // params 0=map,1=mode,2=esize,3=eq_fn,4=hash_fn（w147b）。
        // 原局部 4（cap）改由可写形参槽 4 承载，5..14 不变；15=val(i64)；
        // 16=hash_fn 拷贝(i32)；17=entry(i64)。
        let mut f = wasm_encoder::Function::new(vec![
            (10, ValType::I32), (1, ValType::I64), (1, ValType::I32), (1, ValType::I64),
        ]);
        f.instruction(&LocalGet(4)); f.instruction(&LocalSet(16));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            // ── 普通键：桶扫描 ──
            f.instruction(&LocalGet(0));
            f.instruction(&I32Load(mem(4, 2)));
            f.instruction(&LocalSet(4));
            f.instruction(&LocalGet(0));
            f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&LocalSet(5));
            // arr = alloc(8 + cap*esize)；前 4 字节为 keys 标记槽（w158c），
            // 返回 arr = base+4 保持 `[len][data…]` 布局不变。
            f.instruction(&I32Const(8));
            f.instruction(&LocalGet(4));
            f.instruction(&LocalGet(2));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&Call(alloc_idx));
            f.instruction(&I32Const(4));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(8));
            // marker = (mode == 0) ? MAGIC_KEYS : 0，写到 arr-4
            f.instruction(&LocalGet(8));
            f.instruction(&I32Const(4));
            f.instruction(&I32Sub);
            f.instruction(&LocalGet(1));
            f.instruction(&I32Eqz);
            f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
            f.instruction(&I32Const(IFACE_MAGIC_KEYS));
            f.instruction(&Else);
            f.instruction(&I32Const(0));
            f.instruction(&End);
            f.instruction(&I32Store(mem(0, 2)));
            f.instruction(&I32Const(0));
            f.instruction(&LocalSet(7));
            f.instruction(&I32Const(0));
            f.instruction(&LocalSet(6));
            f.instruction(&Block(wasm_encoder::BlockType::Empty));
            f.instruction(&Loop(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&LocalGet(6));
                f.instruction(&LocalGet(4));
                f.instruction(&I32GeU);
                f.instruction(&BrIf(1));
                // addr = buckets + idx*20
                f.instruction(&LocalGet(5));
                f.instruction(&LocalGet(6));
                f.instruction(&I32Const(20));
                f.instruction(&I32Mul);
                f.instruction(&I32Add);
                f.instruction(&LocalSet(9));
                f.instruction(&LocalGet(9));
                f.instruction(&I32Load(mem(0, 2)));
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                {
                    // value = mode==0 ? key : val
                    f.instruction(&LocalGet(1));
                    f.instruction(&I32Eqz);
                    f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
                    f.instruction(&LocalGet(9));
                    f.instruction(&I64Load(mem(4, 3)));
                    f.instruction(&Else);
                    f.instruction(&LocalGet(9));
                    f.instruction(&I64Load(mem(12, 3)));
                    f.instruction(&End);
                    f.instruction(&LocalSet(15));
                    // base = arr + 4 + out*esize
                    f.instruction(&LocalGet(8));
                    f.instruction(&I32Const(4));
                    f.instruction(&I32Add);
                    f.instruction(&LocalGet(7));
                    f.instruction(&LocalGet(2));
                    f.instruction(&I32Mul);
                    f.instruction(&I32Add);
                    f.instruction(&LocalSet(10));
                    f.instruction(&LocalGet(2));
                    f.instruction(&I32Const(4));
                    f.instruction(&I32Eq);
                    f.instruction(&If(wasm_encoder::BlockType::Empty));
                    f.instruction(&LocalGet(10));
                    f.instruction(&LocalGet(15));
                    f.instruction(&I32WrapI64);
                    f.instruction(&I32Store(mem(0, 2)));
                    f.instruction(&Else);
                    f.instruction(&LocalGet(10));
                    f.instruction(&LocalGet(15));
                    f.instruction(&I64Store(mem(0, 3)));
                    f.instruction(&End);
                    f.instruction(&LocalGet(7));
                    f.instruction(&I32Const(1));
                    f.instruction(&I32Add);
                    f.instruction(&LocalSet(7));
                }
                f.instruction(&End);
                f.instruction(&LocalGet(6));
                f.instruction(&I32Const(1));
                f.instruction(&I32Add);
                f.instruction(&LocalSet(6));
                f.instruction(&Br(0));
            }
            f.instruction(&End);
            f.instruction(&End);
        }
        f.instruction(&Else);
        {
            // ── 用户键：插入序键表 + struct contains/get ──
            f.instruction(&LocalGet(0));
            f.instruction(&I32Load(mem(16, 2)));
            f.instruction(&LocalSet(11));
            f.instruction(&LocalGet(0));
            f.instruction(&I32Load(mem(24, 2)));
            f.instruction(&LocalSet(12));
            // arr = alloc(8 + olen*esize)；前 4 字节 keys 标记槽（w158c）。
            f.instruction(&I32Const(8));
            f.instruction(&LocalGet(12));
            f.instruction(&LocalGet(2));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&Call(alloc_idx));
            f.instruction(&I32Const(4));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(8));
            f.instruction(&LocalGet(8));
            f.instruction(&I32Const(4));
            f.instruction(&I32Sub);
            f.instruction(&LocalGet(1));
            f.instruction(&I32Eqz);
            f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
            f.instruction(&I32Const(IFACE_MAGIC_KEYS));
            f.instruction(&Else);
            f.instruction(&I32Const(0));
            f.instruction(&End);
            f.instruction(&I32Store(mem(0, 2)));
            f.instruction(&I32Const(0));
            f.instruction(&LocalSet(7));
            f.instruction(&I32Const(0));
            f.instruction(&LocalSet(6));
            f.instruction(&Block(wasm_encoder::BlockType::Empty));
            f.instruction(&Loop(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&LocalGet(6));
                f.instruction(&LocalGet(12));
                f.instruction(&I32GeU);
                f.instruction(&BrIf(1));
                // addr = ord + idx*8; key = load
                f.instruction(&LocalGet(11));
                f.instruction(&LocalGet(6));
                f.instruction(&I32Const(8));
                f.instruction(&I32Mul);
                f.instruction(&I32Add);
                f.instruction(&LocalSet(9));
                f.instruction(&LocalGet(9));
                f.instruction(&I64Load(mem(0, 3)));
                f.instruction(&LocalSet(15));
                if let Some(hop_idx) = hashop {
                    // w147b：entry = hashop(map, key, hash_fn(key), hash_fn, eq_fn, 1)
                    // —— hashCode 预筛 + operator==，等价键但 hash 不同时取到各自入口。
                    f.instruction(&LocalGet(0));
                    f.instruction(&LocalGet(15));
                    f.instruction(&LocalGet(15)); f.instruction(&I32WrapI64);
                    f.instruction(&LocalGet(16));
                    f.instruction(&CallIndirect { type_index: hash_ty, table_index: 0 });
                    f.instruction(&LocalGet(16));
                    f.instruction(&LocalGet(3));
                    f.instruction(&I32Const(1));
                    f.instruction(&Call(hop_idx));
                    f.instruction(&LocalSet(17));
                    f.instruction(&LocalGet(17));
                    f.instruction(&I64Const(0));
                    f.instruction(&I64Ne);
                } else {
                    // 回退：contains_struct(map, key, eq_fn)
                    f.instruction(&LocalGet(0));
                    f.instruction(&LocalGet(15));
                    f.instruction(&LocalGet(3));
                    f.instruction(&Call(con_struct));
                }
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                {
                    if hashop.is_some() {
                        // mode != 0 → val = i64.load(entry+12)
                        f.instruction(&LocalGet(1));
                        f.instruction(&I32Eqz);
                        f.instruction(&If(wasm_encoder::BlockType::Empty));
                        f.instruction(&Else);
                        f.instruction(&LocalGet(17));
                        f.instruction(&I32WrapI64);
                        f.instruction(&I64Load(mem(12, 3)));
                        f.instruction(&LocalSet(15));
                        f.instruction(&End);
                    } else {
                        // mode != 0 → val = get_struct(map, key, eq_fn)
                        f.instruction(&LocalGet(1));
                        f.instruction(&I32Eqz);
                        f.instruction(&If(wasm_encoder::BlockType::Empty));
                        f.instruction(&Else);
                        f.instruction(&LocalGet(0));
                        f.instruction(&LocalGet(15));
                        f.instruction(&LocalGet(3));
                        f.instruction(&Call(get_struct));
                        f.instruction(&LocalSet(15));
                        f.instruction(&End);
                    }
                    // base = arr + 4 + out*esize
                    f.instruction(&LocalGet(8));
                    f.instruction(&I32Const(4));
                    f.instruction(&I32Add);
                    f.instruction(&LocalGet(7));
                    f.instruction(&LocalGet(2));
                    f.instruction(&I32Mul);
                    f.instruction(&I32Add);
                    f.instruction(&LocalSet(10));
                    f.instruction(&LocalGet(2));
                    f.instruction(&I32Const(4));
                    f.instruction(&I32Eq);
                    f.instruction(&If(wasm_encoder::BlockType::Empty));
                    f.instruction(&LocalGet(10));
                    f.instruction(&LocalGet(15));
                    f.instruction(&I32WrapI64);
                    f.instruction(&I32Store(mem(0, 2)));
                    f.instruction(&Else);
                    f.instruction(&LocalGet(10));
                    f.instruction(&LocalGet(15));
                    f.instruction(&I64Store(mem(0, 3)));
                    f.instruction(&End);
                    f.instruction(&LocalGet(7));
                    f.instruction(&I32Const(1));
                    f.instruction(&I32Add);
                    f.instruction(&LocalSet(7));
                }
                f.instruction(&End);
                f.instruction(&LocalGet(6));
                f.instruction(&I32Const(1));
                f.instruction(&I32Add);
                f.instruction(&LocalSet(6));
                f.instruction(&Br(0));
            }
            f.instruction(&End);
            f.instruction(&End);
        }
        f.instruction(&End);
        f.instruction(&LocalGet(8));
        f.instruction(&LocalGet(7));
        f.instruction(&I32Store(mem(0, 2)));
        f.instruction(&LocalGet(8));
        f.instruction(&End);
        f
    }


    /// 算法：先用 f64 精确的 2^32 进制拆分得到 ≤33 个 u32 limb（f64 对 2 的幂
    /// 缩放/截断无损），再对 limb 数组反复整体除以 1e9，每次输出低 9 位数字，
    /// 从而与 cjc `%f` 的整数部分逐字节一致（如 1e20 → 100000000000000000000）。
    fn build_rt_f64_int_str(alloc_idx: u32, i64_to_str_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // param 0 = val(f64)
        // locals: 1 limbs(i32) 2 nlimbs(i32) 3 x(f64) 4 q(f64) 5 r(f64) 6 i(i32)
        //         7 rem(i64) 8 cur(i64) 9 q64(i64) 10 digits(i32) 11 pos(i32)
        //         12 q_any(i32) 13 out(i32) 14 out_len(i32) 15 k(i32) 16 tmp(i32) 17 n(i32)
        let mut f = wasm_encoder::Function::new(vec![
            (2, ValType::I32),
            (3, ValType::F64),
            (1, ValType::I32),
            (3, ValType::I64),
            (8, ValType::I32),
        ]);
        // limbs = alloc(136)（34 * 4）
        f.instruction(&I32Const(136));
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(1));
        // x = trunc(val); nlimbs = 0
        f.instruction(&LocalGet(0));
        f.instruction(&F64Trunc);
        f.instruction(&LocalSet(3));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(2));
        // while x > 0: 提取 2^32 进制 limb
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(3));
            f.instruction(&F64Const(0.0));
            f.instruction(&F64Gt);
            f.instruction(&I32Eqz);
            f.instruction(&BrIf(1));
            // q = trunc(x / 2^32)
            f.instruction(&LocalGet(3));
            f.instruction(&F64Const(4294967296.0));
            f.instruction(&F64Div);
            f.instruction(&F64Trunc);
            f.instruction(&LocalSet(4));
            // r = x - q * 2^32
            f.instruction(&LocalGet(3));
            f.instruction(&LocalGet(4));
            f.instruction(&F64Const(4294967296.0));
            f.instruction(&F64Mul);
            f.instruction(&F64Sub);
            f.instruction(&LocalSet(5));
            // limbs[nlimbs] = u32(r)
            f.instruction(&LocalGet(1));
            f.instruction(&LocalGet(2));
            f.instruction(&I32Const(4));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalGet(5));
            f.instruction(&I32TruncSatF64U);
            f.instruction(&I32Store(mem(0, 2)));
            // nlimbs++; x = q
            f.instruction(&LocalGet(2));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(2));
            f.instruction(&LocalGet(4));
            f.instruction(&LocalSet(3));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        // nlimbs == 0 → "0"
        f.instruction(&LocalGet(2));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I64Const(0));
        f.instruction(&Call(i64_to_str_idx));
        f.instruction(&Return);
        f.instruction(&End);
        // digits = alloc(320): 内容区 4..315（右对齐写入）
        f.instruction(&I32Const(320));
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(10));
        f.instruction(&I32Const(315));
        f.instruction(&LocalSet(11));
        // 外层：反复整体除 1e9
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&I64Const(0));
            f.instruction(&LocalSet(7));
            f.instruction(&I32Const(0));
            f.instruction(&LocalSet(12));
            f.instruction(&LocalGet(2));
            f.instruction(&I32Const(1));
            f.instruction(&I32Sub);
            f.instruction(&LocalSet(6));
            // 内层：i 从高到低做 long division
            f.instruction(&Block(wasm_encoder::BlockType::Empty));
            f.instruction(&Loop(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&LocalGet(6));
                f.instruction(&I32Const(0));
                f.instruction(&I32LtS);
                f.instruction(&BrIf(1));
                // tmp = limbs + i*4
                f.instruction(&LocalGet(1));
                f.instruction(&LocalGet(6));
                f.instruction(&I32Const(4));
                f.instruction(&I32Mul);
                f.instruction(&I32Add);
                f.instruction(&LocalSet(16));
                // cur = (rem << 32) | limb[i]
                f.instruction(&LocalGet(7));
                f.instruction(&I64Const(32));
                f.instruction(&I64Shl);
                f.instruction(&LocalGet(16));
                f.instruction(&I32Load(mem(0, 2)));
                f.instruction(&I64ExtendI32U);
                f.instruction(&I64Or);
                f.instruction(&LocalSet(8));
                // q64 = cur / 1e9; rem = cur % 1e9
                f.instruction(&LocalGet(8));
                f.instruction(&I64Const(1000000000));
                f.instruction(&I64DivU);
                f.instruction(&LocalSet(9));
                f.instruction(&LocalGet(8));
                f.instruction(&I64Const(1000000000));
                f.instruction(&I64RemU);
                f.instruction(&LocalSet(7));
                // limb[i] = q64
                f.instruction(&LocalGet(16));
                f.instruction(&LocalGet(9));
                f.instruction(&I32WrapI64);
                f.instruction(&I32Store(mem(0, 2)));
                // q64 != 0 → q_any = 1
                f.instruction(&LocalGet(9));
                f.instruction(&I64Eqz);
                f.instruction(&I32Eqz);
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                f.instruction(&I32Const(1));
                f.instruction(&LocalSet(12));
                f.instruction(&End);
                f.instruction(&LocalGet(6));
                f.instruction(&I32Const(1));
                f.instruction(&I32Sub);
                f.instruction(&LocalSet(6));
                f.instruction(&Br(0));
            }
            f.instruction(&End);
            f.instruction(&End);
            // q_any == 0 → 最高有效块：不补零，写完退出外层
            f.instruction(&LocalGet(12));
            f.instruction(&I32Eqz);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&Block(wasm_encoder::BlockType::Empty));
                f.instruction(&Loop(wasm_encoder::BlockType::Empty));
                f.instruction(&LocalGet(10));
                f.instruction(&LocalGet(11));
                f.instruction(&I32Add);
                f.instruction(&LocalGet(7));
                f.instruction(&I64Const(10));
                f.instruction(&I64RemU);
                f.instruction(&I32WrapI64);
                f.instruction(&I32Const(48));
                f.instruction(&I32Add);
                f.instruction(&I32Store8(mem(0, 0)));
                f.instruction(&LocalGet(11));
                f.instruction(&I32Const(1));
                f.instruction(&I32Sub);
                f.instruction(&LocalSet(11));
                f.instruction(&LocalGet(7));
                f.instruction(&I64Const(10));
                f.instruction(&I64DivU);
                f.instruction(&LocalSet(7));
                f.instruction(&LocalGet(7));
                f.instruction(&I64Eqz);
                f.instruction(&BrIf(1));
                f.instruction(&Br(0));
                f.instruction(&End);
                f.instruction(&End);
                // 退出外层 Block（If=0, Loop=1, Block=2）
                f.instruction(&Br(2));
            }
            f.instruction(&Else);
            {
                // 处理 9 位低位块（含前导零）
                f.instruction(&I32Const(9));
                f.instruction(&LocalSet(15));
                f.instruction(&Loop(wasm_encoder::BlockType::Empty));
                f.instruction(&LocalGet(10));
                f.instruction(&LocalGet(11));
                f.instruction(&I32Add);
                f.instruction(&LocalGet(7));
                f.instruction(&I64Const(10));
                f.instruction(&I64RemU);
                f.instruction(&I32WrapI64);
                f.instruction(&I32Const(48));
                f.instruction(&I32Add);
                f.instruction(&I32Store8(mem(0, 0)));
                f.instruction(&LocalGet(11));
                f.instruction(&I32Const(1));
                f.instruction(&I32Sub);
                f.instruction(&LocalSet(11));
                f.instruction(&LocalGet(7));
                f.instruction(&I64Const(10));
                f.instruction(&I64DivU);
                f.instruction(&LocalSet(7));
                f.instruction(&LocalGet(15));
                f.instruction(&I32Const(1));
                f.instruction(&I32Sub);
                f.instruction(&LocalSet(15));
                f.instruction(&LocalGet(15));
                f.instruction(&I32Const(0));
                f.instruction(&I32GtS);
                f.instruction(&BrIf(0));
                f.instruction(&End);
                // 继续外层循环（If=0, Loop=1）
                f.instruction(&Br(1));
            }
            f.instruction(&End);
        }
        f.instruction(&End);
        f.instruction(&End);
        // out_len = 315 - pos
        f.instruction(&I32Const(315));
        f.instruction(&LocalGet(11));
        f.instruction(&I32Sub);
        f.instruction(&LocalSet(14));
        // out = alloc(4 + out_len); store len
        f.instruction(&I32Const(4));
        f.instruction(&LocalGet(14));
        f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(13));
        f.instruction(&LocalGet(13));
        f.instruction(&LocalGet(14));
        f.instruction(&I32Store(mem(0, 2)));
        // 拷贝 digits[pos+1 .. 315] → out[4..]
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(17));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(17));
        f.instruction(&LocalGet(14));
        f.instruction(&I32LtU);
        f.instruction(&I32Eqz);
        f.instruction(&BrIf(1));
        // dst = out + 4 + n
        f.instruction(&LocalGet(13));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(17));
        f.instruction(&I32Add);
        // src = digits + pos + 1 + n
        f.instruction(&LocalGet(10));
        f.instruction(&LocalGet(11));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&I32Add);
        f.instruction(&LocalGet(17));
        f.instruction(&I32Add);
        f.instruction(&I32Load8U(mem(0, 0)));
        f.instruction(&I32Store8(mem(0, 0)));
        f.instruction(&LocalGet(17));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(17));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(13));
        f.instruction(&End);
        f
    }


    fn build_rt_hashmap_remove_str(str_hash_idx: u32, str_eq_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        fn emit(f: &mut wasm_encoder::Function, xs: &[Instruction]) {
            for x in xs { f.instruction(x); }
        }
        // w57b：与 emit_hashmap_remove 同构的回填（backward-shift）删除，避免
        // String 键探测链被留洞截断。删除后把后续桶按 home 重新落位直到链尾空桶。
        // params 0=map(i32),1=key(i32)；locals:
        //   2=cap 3=buckets 4=idx 5=probes 6=addr/kaddr 7=k 8=p 9=tmpidx (i32)
        //   10=res 11=key2 12=val2 13=h (i64)
        let mut f = wasm_encoder::Function::new(vec![
            (8, ValType::I32), (4, ValType::I64),
        ]);
        emit(&mut f, &[
            LocalGet(0), I32Load(mem(4, 2)), LocalSet(2),
            LocalGet(0), I32Load(mem(8, 2)), LocalSet(3),
            I64Const(0), LocalSet(10),
            // h = __str_hash(key)
            LocalGet(1), Call(str_hash_idx), LocalSet(13),
            // idx = ((h ^ (h>>32)) & 0x7fffffff) % cap
            LocalGet(13), LocalGet(13), I64Const(32), I64ShrU, I64Xor,
            I32WrapI64, I32Const(0x7fffffff), I32And,
            LocalGet(2), I32RemU, LocalSet(4),
            I32Const(0), LocalSet(5),
        ]);
        emit(&mut f, &[Block(wasm_encoder::BlockType::Empty)]); // OUT
        emit(&mut f, &[Loop(wasm_encoder::BlockType::Empty)]);  // LOOP
        {
            emit(&mut f, &[
                LocalGet(5), LocalGet(2), I32GeU,
                If(wasm_encoder::BlockType::Empty), Br(2), End,
            ]);
            emit(&mut f, &[
                LocalGet(3), LocalGet(4), I32Const(20), I32Mul, I32Add, LocalSet(6),
                LocalGet(6), I32Load(mem(0, 2)), I32Eqz,
                If(wasm_encoder::BlockType::Empty), Br(2), End,
            ]);
            // status==1 && __checked_str_eq(stored_ptr, key) → 命中
            emit(&mut f, &[
                LocalGet(6), I32Load(mem(0, 2)), I32Const(1), I32Eq,
                If(wasm_encoder::BlockType::Empty),          // IF1
                LocalGet(6), I64Load(mem(4, 3)), I32WrapI64, LocalGet(1),
                Call(str_eq_idx),
                If(wasm_encoder::BlockType::Empty),          // IF2
            ]);
            {
                emit(&mut f, &[
                    LocalGet(6), I64Load(mem(12, 3)), LocalSet(10),
                    LocalGet(6), I32Const(0), I32Store(mem(0, 2)),
                    LocalGet(0), LocalGet(0), I32Load(mem(0, 2)),
                    I32Const(1), I32Sub, I32Store(mem(0, 2)),
                    // w61a：modCount++
                    LocalGet(0), LocalGet(0), I32Load(mem(12, 2)),
                    I32Const(1), I32Add, I32Store(mem(12, 2)),
                    LocalGet(4), I32Const(1), I32Add, LocalGet(2), I32RemU, LocalSet(7),
                ]);
                emit(&mut f, &[Block(wasm_encoder::BlockType::Empty)]); // SHIFT_OUT
                emit(&mut f, &[Loop(wasm_encoder::BlockType::Empty)]);  // SHIFT_LOOP
                {
                    emit(&mut f, &[
                        LocalGet(3), LocalGet(7), I32Const(20), I32Mul, I32Add,
                        I32Load(mem(0, 2)), I32Eqz,
                        If(wasm_encoder::BlockType::Empty), Br(2), End,
                    ]);
                    emit(&mut f, &[
                        LocalGet(3), LocalGet(7), I32Const(20), I32Mul, I32Add, LocalSet(6),
                        LocalGet(6), I64Load(mem(4, 3)), LocalSet(11),
                        LocalGet(6), I64Load(mem(12, 3)), LocalSet(12),
                        LocalGet(6), I32Const(0), I32Store(mem(0, 2)),
                        // home(key2)
                        LocalGet(11), I32WrapI64, Call(str_hash_idx), LocalSet(13),
                        LocalGet(13), LocalGet(13), I64Const(32), I64ShrU, I64Xor,
                        I32WrapI64, I32Const(0x7fffffff), I32And,
                        LocalGet(2), I32RemU, LocalSet(9),
                    ]);
                    emit(&mut f, &[Block(wasm_encoder::BlockType::Empty)]); // REINSERT_OUT
                    emit(&mut f, &[Loop(wasm_encoder::BlockType::Empty)]);  // REINSERT_LOOP
                    {
                        emit(&mut f, &[
                            LocalGet(3), LocalGet(9), I32Const(20), I32Mul, I32Add, LocalSet(8),
                            LocalGet(8), I32Load(mem(0, 2)), I32Eqz,
                            If(wasm_encoder::BlockType::Empty),
                            LocalGet(8), I32Const(1), I32Store(mem(0, 2)),
                            LocalGet(8), LocalGet(11), I64Store(mem(4, 3)),
                            LocalGet(8), LocalGet(12), I64Store(mem(12, 3)),
                            Br(2),
                            End,
                            LocalGet(9), I32Const(1), I32Add, LocalGet(2), I32RemU, LocalSet(9),
                            Br(0),
                        ]);
                    }
                    emit(&mut f, &[End, End]); // REINSERT_LOOP, REINSERT_OUT
                    emit(&mut f, &[
                        LocalGet(7), I32Const(1), I32Add, LocalGet(2), I32RemU, LocalSet(7),
                        Br(0),
                    ]);
                }
                emit(&mut f, &[End, End]); // SHIFT_LOOP, SHIFT_OUT
                emit(&mut f, &[Br(3)]);
            }
            emit(&mut f, &[End, End]); // IF2, IF1
            emit(&mut f, &[
                LocalGet(4), I32Const(1), I32Add, LocalGet(2), I32RemU, LocalSet(4),
                LocalGet(5), I32Const(1), I32Add, LocalSet(5),
                Br(0),
            ]);
        }
        emit(&mut f, &[End, End]); // LOOP, OUT
        emit(&mut f, &[LocalGet(10)]);
        emit(&mut f, &[End]); // 函数体终止
        f
    }

    // ── w55c: HashMap<String,_> 内容哈希助手 ─────────────────────────────
    // String 布局：[len:i32 @0][bytes @4]。__str_hash 对字节做 FNV-1a 64 位哈希，
    // 使"等内容不同实例"的键落到同一桶；桶遍历用 __checked_str_eq 做内容比较，
    // 键槽保存的是 String 指针（i64.extend_i32_u）。

    /// __str_wyhash(str: i32) -> i64：与 cjc 1.0.5 String.hashCode() 一致的
    /// wyhash（seed=0，标准 `_wyp[4]` secret），对 String 的 UTF-8 字节求 64 位哈希。
    /// String 布局 `[len:i32 @0][bytes @4]`。
    fn build_rt_str_wyhash() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        const W0: i64 = 0xa0761d6478bd642fu64 as i64;
        const W1: i64 = 0xe7037ed1a0b428dbu64 as i64;
        const W2: i64 = 0x8ebc6af09c88c6e3u64 as i64;
        const W3: i64 = 0x589965cc75374cc3u64 as i64;
        // 参数 0 = str(i32)。I32 局部：1=len,2=i,3=p,4=addr。
        // I64 局部：5=S,6=a,7=b,8=see1,9=see2,10..18=mulmix 暂存,19=u,20=v。
        let (l_len, l_i, l_p, l_addr) = (1u32, 2u32, 3u32, 4u32);
        let (s, a, b, see1, see2) = (5u32, 6u32, 7u32, 8u32, 9u32);
        let scratch: [u32; 9] = [10, 11, 12, 13, 14, 15, 16, 17, 18];
        let (u, v) = (19u32, 20u32);
        let mut f = wasm_encoder::Function::new(vec![(4, ValType::I32), (16, ValType::I64)]);
        // len = i32.load(str + 0)
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(l_len));
        // S = mulmix(W0, W1)（seed=0）
        f.instruction(&I64Const(W0));
        f.instruction(&LocalSet(u));
        f.instruction(&I64Const(W1));
        f.instruction(&LocalSet(v));
        Self::emit_wyhash_mulmix(&mut f, u, v, s, &scratch);
        // if len == 0 { return S }
        f.instruction(&LocalGet(l_len));
        f.instruction(&I32Eqz);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&LocalGet(s));
        f.instruction(&Return);
        f.instruction(&End);
        // len<=3 ? ... : len==4 ? ... : len<=7 ? ... : len<=16 ? ... : big
        f.instruction(&LocalGet(l_len));
        f.instruction(&I32Const(3));
        f.instruction(&I32LeU);
        f.instruction(&If(BlockType::Empty));
        // a = b[0]<<16 | b[len/2]<<8 | b[len-1]; b = 0
        Self::emit_wyhash_addr(&mut f, 4, l_addr);
        f.instruction(&I64Const(0));
        f.instruction(&LocalSet(a));
        f.instruction(&LocalGet(l_addr));
        f.instruction(&I32Load8U(mem(0, 0)));
        f.instruction(&I64ExtendI32U);
        f.instruction(&I64Const(16));
        f.instruction(&I64Shl);
        f.instruction(&LocalSet(u));
        f.instruction(&LocalGet(a));
        f.instruction(&LocalGet(u));
        f.instruction(&I64Or);
        f.instruction(&LocalSet(a));
        f.instruction(&LocalGet(l_addr));
        f.instruction(&LocalGet(l_len));
        f.instruction(&I32Const(1));
        f.instruction(&I32ShrU);
        f.instruction(&I32Add);
        f.instruction(&I32Load8U(mem(0, 0)));
        f.instruction(&I64ExtendI32U);
        f.instruction(&I64Const(8));
        f.instruction(&I64Shl);
        f.instruction(&LocalSet(u));
        f.instruction(&LocalGet(a));
        f.instruction(&LocalGet(u));
        f.instruction(&I64Or);
        f.instruction(&LocalSet(a));
        f.instruction(&LocalGet(l_addr));
        f.instruction(&LocalGet(l_len));
        f.instruction(&I32Const(1));
        f.instruction(&I32Sub);
        f.instruction(&I32Add);
        f.instruction(&I32Load8U(mem(0, 0)));
        f.instruction(&I64ExtendI32U);
        f.instruction(&LocalSet(u));
        f.instruction(&LocalGet(a));
        f.instruction(&LocalGet(u));
        f.instruction(&I64Or);
        f.instruction(&LocalSet(a));
        f.instruction(&I64Const(0));
        f.instruction(&LocalSet(b));
        f.instruction(&Else);
        f.instruction(&LocalGet(l_len));
        f.instruction(&I32Const(4));
        f.instruction(&I32Eq);
        f.instruction(&If(BlockType::Empty));
        // len == 4: a = be32(str+4); b = a
        Self::emit_wyhash_addr(&mut f, 4, l_addr);
        Self::emit_wyhash_be(&mut f, l_addr, 0, a, 4);
        f.instruction(&LocalGet(a));
        f.instruction(&LocalSet(b));
        f.instruction(&Else);
        f.instruction(&LocalGet(l_len));
        f.instruction(&I32Const(7));
        f.instruction(&I32LeU);
        f.instruction(&If(BlockType::Empty));
        // 5..7: a = be32(str+4); b = be32(str+4+len-4)
        Self::emit_wyhash_addr(&mut f, 4, l_addr);
        Self::emit_wyhash_be(&mut f, l_addr, 0, a, 4);
        Self::emit_wyhash_addr(&mut f, 4, l_addr);
        f.instruction(&LocalGet(l_addr));
        f.instruction(&LocalGet(l_len));
        f.instruction(&I32Add);
        f.instruction(&I32Const(-4));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(l_addr));
        Self::emit_wyhash_be(&mut f, l_addr, 0, b, 4);
        f.instruction(&Else);
        f.instruction(&LocalGet(l_len));
        f.instruction(&I32Const(16));
        f.instruction(&I32LeU);
        f.instruction(&If(BlockType::Empty));
        // 8..16: a = be64(str+4); b = be64(str+4+len-8)
        Self::emit_wyhash_addr(&mut f, 4, l_addr);
        Self::emit_wyhash_be(&mut f, l_addr, 0, a, 8);
        Self::emit_wyhash_addr(&mut f, 4, l_addr);
        f.instruction(&LocalGet(l_addr));
        f.instruction(&LocalGet(l_len));
        f.instruction(&I32Add);
        f.instruction(&I32Const(-8));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(l_addr));
        Self::emit_wyhash_be(&mut f, l_addr, 0, b, 8);
        f.instruction(&Else);
        // len >= 17：i = len; p = 0
        f.instruction(&LocalGet(l_len));
        f.instruction(&LocalSet(l_i));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(l_p));
        // if i > 48 { see1 = see2 = S; do { ... } while i > 48; S ^= see1 ^ see2 }
        f.instruction(&LocalGet(l_i));
        f.instruction(&I32Const(48));
        f.instruction(&I32GtU);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&LocalGet(s));
        f.instruction(&LocalSet(see1));
        f.instruction(&LocalGet(s));
        f.instruction(&LocalSet(see2));
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        Self::emit_wyhash_addr(&mut f, 4, l_addr);
        f.instruction(&LocalGet(l_addr));
        f.instruction(&LocalGet(l_p));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(l_addr));
        Self::emit_wyhash_be(&mut f, l_addr, 0, u, 8);
        f.instruction(&LocalGet(u));
        f.instruction(&I64Const(W1));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(u));
        Self::emit_wyhash_be(&mut f, l_addr, 8, v, 8);
        f.instruction(&LocalGet(v));
        f.instruction(&LocalGet(s));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(v));
        Self::emit_wyhash_mulmix(&mut f, u, v, s, &scratch);
        Self::emit_wyhash_be(&mut f, l_addr, 16, u, 8);
        f.instruction(&LocalGet(u));
        f.instruction(&I64Const(W2));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(u));
        Self::emit_wyhash_be(&mut f, l_addr, 24, v, 8);
        f.instruction(&LocalGet(v));
        f.instruction(&LocalGet(see1));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(v));
        Self::emit_wyhash_mulmix(&mut f, u, v, see1, &scratch);
        Self::emit_wyhash_be(&mut f, l_addr, 32, u, 8);
        f.instruction(&LocalGet(u));
        f.instruction(&I64Const(W3));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(u));
        Self::emit_wyhash_be(&mut f, l_addr, 40, v, 8);
        f.instruction(&LocalGet(v));
        f.instruction(&LocalGet(see2));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(v));
        Self::emit_wyhash_mulmix(&mut f, u, v, see2, &scratch);
        f.instruction(&LocalGet(l_p));
        f.instruction(&I32Const(48));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(l_p));
        f.instruction(&LocalGet(l_i));
        f.instruction(&I32Const(48));
        f.instruction(&I32Sub);
        f.instruction(&LocalSet(l_i));
        f.instruction(&LocalGet(l_i));
        f.instruction(&I32Const(48));
        f.instruction(&I32GtU);
        f.instruction(&BrIf(0));
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(s));
        f.instruction(&LocalGet(see1));
        f.instruction(&I64Xor);
        f.instruction(&LocalGet(see2));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(s));
        f.instruction(&End);
        // while i > 16 { S = mulmix(be64(addr)^W1, be64(addr+8)^S); i-=16; p+=16 }
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        f.instruction(&LocalGet(l_i));
        f.instruction(&I32Const(16));
        f.instruction(&I32GtU);
        f.instruction(&I32Eqz);
        f.instruction(&BrIf(1));
        Self::emit_wyhash_addr(&mut f, 4, l_addr);
        f.instruction(&LocalGet(l_addr));
        f.instruction(&LocalGet(l_p));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(l_addr));
        Self::emit_wyhash_be(&mut f, l_addr, 0, u, 8);
        f.instruction(&LocalGet(u));
        f.instruction(&I64Const(W1));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(u));
        Self::emit_wyhash_be(&mut f, l_addr, 8, v, 8);
        f.instruction(&LocalGet(v));
        f.instruction(&LocalGet(s));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(v));
        Self::emit_wyhash_mulmix(&mut f, u, v, s, &scratch);
        f.instruction(&LocalGet(l_i));
        f.instruction(&I32Const(16));
        f.instruction(&I32Sub);
        f.instruction(&LocalSet(l_i));
        f.instruction(&LocalGet(l_p));
        f.instruction(&I32Const(16));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(l_p));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        // addr = str + 4 + p + i；a = be64(addr-16); b = be64(addr-8)
        Self::emit_wyhash_addr(&mut f, 4, l_addr);
        f.instruction(&LocalGet(l_addr));
        f.instruction(&LocalGet(l_p));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(l_i));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(l_addr));
        Self::emit_wyhash_be(&mut f, l_addr, -16, a, 8);
        Self::emit_wyhash_be(&mut f, l_addr, -8, b, 8);
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        // 最终混合：mulmix( b ^ S ^ W1, a ^ len ^ W0 ^ W1 )
        f.instruction(&LocalGet(b));
        f.instruction(&LocalGet(s));
        f.instruction(&I64Xor);
        f.instruction(&I64Const(W1));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(u));
        f.instruction(&LocalGet(a));
        f.instruction(&LocalGet(l_len));
        f.instruction(&I64ExtendI32U);
        f.instruction(&I64Xor);
        f.instruction(&I64Const(W0));
        f.instruction(&I64Xor);
        f.instruction(&I64Const(W1));
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(v));
        Self::emit_wyhash_mulmix(&mut f, u, v, s, &scratch);
        f.instruction(&LocalGet(s));
        f.instruction(&End);
        f
    }

    /// 计算 `addr = str + delta`（str 为参数 0）；delta 为常量，out 为 I32 局部。
    fn emit_wyhash_addr(f: &mut wasm_encoder::Function, delta: i32, out: u32) {
        use wasm_encoder::Instruction::*;
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(delta));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(out));
    }

    /// 从 `addr + off` 起按大端读取 n 字节（n=4/8），结果写入 out 局部（I64）。
    fn emit_wyhash_be(f: &mut wasm_encoder::Function, addr: u32, off: i32, out: u32, n: u32) {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        for j in 0..n {
            f.instruction(&LocalGet(addr));
            let d = off + j as i32;
            if d != 0 {
                f.instruction(&I32Const(d));
                f.instruction(&I32Add);
            }
            f.instruction(&I32Load8U(mem(0, 0)));
            f.instruction(&I64ExtendI32U);
            let shift = (n - 1 - j) * 8;
            if shift != 0 {
                f.instruction(&I64Const(shift as i64));
                f.instruction(&I64Shl);
            }
            if j != 0 {
                f.instruction(&I64Or);
            }
        }
        f.instruction(&LocalSet(out));
    }

    /// mulmix(u,v) = lo64(u*v) ^ hi64(u*v)，结果写入 out。scratch 为 9 个暂存 I64 局部。
    fn emit_wyhash_mulmix(
        f: &mut wasm_encoder::Function,
        u: u32,
        v: u32,
        out: u32,
        scratch: &[u32; 9],
    ) {
        use wasm_encoder::Instruction::*;
        let [su0, su1, sv0, sv1, sp0, sp1, sp2, sp3, smid] = *scratch;
        f.instruction(&LocalGet(u)); f.instruction(&I64Const(0xffffffff)); f.instruction(&I64And); f.instruction(&LocalSet(su0));
        f.instruction(&LocalGet(u)); f.instruction(&I64Const(32)); f.instruction(&I64ShrU); f.instruction(&LocalSet(su1));
        f.instruction(&LocalGet(v)); f.instruction(&I64Const(0xffffffff)); f.instruction(&I64And); f.instruction(&LocalSet(sv0));
        f.instruction(&LocalGet(v)); f.instruction(&I64Const(32)); f.instruction(&I64ShrU); f.instruction(&LocalSet(sv1));
        f.instruction(&LocalGet(su0)); f.instruction(&LocalGet(sv0)); f.instruction(&I64Mul); f.instruction(&LocalSet(sp0));
        f.instruction(&LocalGet(su0)); f.instruction(&LocalGet(sv1)); f.instruction(&I64Mul); f.instruction(&LocalSet(sp1));
        f.instruction(&LocalGet(su1)); f.instruction(&LocalGet(sv0)); f.instruction(&I64Mul); f.instruction(&LocalSet(sp2));
        f.instruction(&LocalGet(su1)); f.instruction(&LocalGet(sv1)); f.instruction(&I64Mul); f.instruction(&LocalSet(sp3));
        // smid = (sp0>>32) + (sp1 & 0xffffffff) + (sp2 & 0xffffffff)
        f.instruction(&LocalGet(sp0)); f.instruction(&I64Const(32)); f.instruction(&I64ShrU);
        f.instruction(&LocalGet(sp1)); f.instruction(&I64Const(0xffffffff)); f.instruction(&I64And);
        f.instruction(&I64Add);
        f.instruction(&LocalGet(sp2)); f.instruction(&I64Const(0xffffffff)); f.instruction(&I64And);
        f.instruction(&I64Add);
        f.instruction(&LocalSet(smid));
        // lo = (sp0 & 0xffffffff) | (smid << 32)
        f.instruction(&LocalGet(sp0)); f.instruction(&I64Const(0xffffffff)); f.instruction(&I64And);
        f.instruction(&LocalGet(smid)); f.instruction(&I64Const(32)); f.instruction(&I64Shl);
        f.instruction(&I64Or);
        // hi = sp3 + (sp1>>32) + (sp2>>32) + (smid>>32)
        f.instruction(&LocalGet(sp3));
        f.instruction(&LocalGet(sp1)); f.instruction(&I64Const(32)); f.instruction(&I64ShrU); f.instruction(&I64Add);
        f.instruction(&LocalGet(sp2)); f.instruction(&I64Const(32)); f.instruction(&I64ShrU); f.instruction(&I64Add);
        f.instruction(&LocalGet(smid)); f.instruction(&I64Const(32)); f.instruction(&I64ShrU); f.instruction(&I64Add);
        f.instruction(&I64Xor);
        f.instruction(&LocalSet(out));
    }

    /// __str_hash(str: i32) -> i64：FNV-1a 64 位内容哈希。
    fn build_rt_str_hash() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // param 0=str; locals 1=len(i32), 2=i(i32), 3=h(i64)
        let mut f = wasm_encoder::Function::new(vec![(2, ValType::I32), (1, ValType::I64)]);
        // len = load(str, 0)
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(1));
        // h = FNV offset basis
        f.instruction(&I64Const(0xcbf29ce484222325u64 as i64));
        f.instruction(&LocalSet(3));
        // i = 0
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(2));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            // if i >= len break
            f.instruction(&LocalGet(2));
            f.instruction(&LocalGet(1));
            f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            // b = load8_u(str + 4 + i)
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(4));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32Add);
            f.instruction(&I32Load8U(mem(0, 0)));
            f.instruction(&I64ExtendI32U);
            // h ^= b
            f.instruction(&LocalGet(3));
            f.instruction(&I64Xor);
            f.instruction(&LocalSet(3));
            // h *= FNV prime
            f.instruction(&LocalGet(3));
            f.instruction(&I64Const(0x100000001b3u64 as i64));
            f.instruction(&I64Mul);
            f.instruction(&LocalSet(3));
            // i++
            f.instruction(&LocalGet(2));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(2));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(3));
        f.instruction(&End);
        f
    }

    /// __hashmap_put_str(map: i32, key: i32, val: i64): 按字符串内容哈希插入/更新。
    fn build_rt_hashmap_put_str(
        &self,
        str_hash_idx: u32,
        str_eq_idx: u32,
        grow_idx: u32,
    ) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params 0=map,1=key,2=val; locals 3=cap,4=buckets,5=hash,6=idx,7=addr (i32); 8=h(i64)
        // w69d 追加 i32 局部 9..14 供插入序键表使用。
        let mut f = wasm_encoder::Function::new(vec![
            (5, ValType::I32), (1, ValType::I64), (6, ValType::I32),
        ]);
        // w59b：插入前按需扩容（负载因子 ≥ 0.75 时桶数翻倍并按内容哈希 rehash）。
        f.instruction(&LocalGet(0));
        f.instruction(&Call(grow_idx));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalSet(3)); // cap
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalSet(4)); // buckets
        // h = __str_hash(key)
        f.instruction(&LocalGet(1));
        f.instruction(&Call(str_hash_idx));
        f.instruction(&LocalSet(8));
        // hash = (h ^ (h>>32)) & 0x7fffffff
        f.instruction(&LocalGet(8));
        f.instruction(&LocalGet(8));
        f.instruction(&I64Const(32));
        f.instruction(&I64ShrU);
        f.instruction(&I64Xor);
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(0x7fffffff));
        f.instruction(&I32And);
        f.instruction(&LocalSet(5));
        // idx = hash % cap
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(3));
        f.instruction(&I32RemU);
        f.instruction(&LocalSet(6));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            // addr = buckets + idx*20
            f.instruction(&LocalGet(4));
            f.instruction(&LocalGet(6));
            f.instruction(&I32Const(20));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(7));
            // if !occupied → insert
            f.instruction(&LocalGet(7));
            f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&I32Eqz);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&LocalGet(7));
                f.instruction(&I32Const(1));
                f.instruction(&I32Store(mem(0, 2))); // occupied=1
                f.instruction(&LocalGet(7));
                f.instruction(&LocalGet(1));
                f.instruction(&I64ExtendI32U);
                f.instruction(&I64Store(mem(4, 3))); // key ptr
                f.instruction(&LocalGet(7));
                f.instruction(&LocalGet(2));
                f.instruction(&I64Store(mem(12, 3))); // val
                // size++
                f.instruction(&LocalGet(0));
                f.instruction(&LocalGet(0));
                f.instruction(&I32Load(mem(0, 2)));
                f.instruction(&I32Const(1));
                f.instruction(&I32Add);
                f.instruction(&I32Store(mem(0, 2)));
                // w81d（D2）：仅新键插入时 modCount++（迭代中改已有键的值不失效）。
                f.instruction(&LocalGet(0));
                f.instruction(&LocalGet(0));
                f.instruction(&I32Load(mem(12, 2)));
                f.instruction(&I32Const(1));
                f.instruction(&I32Add);
                f.instruction(&I32Store(mem(12, 2)));
                // w69d：新键 → 记录插入序（键为 i32 指针）
                self.emit_hashmap_ord_append(&mut f, true);
                f.instruction(&Br(2)); // break
            }
            f.instruction(&End);
            // if __checked_str_eq(stored_key_ptr, key) → update
            f.instruction(&LocalGet(7));
            f.instruction(&I64Load(mem(4, 3)));
            f.instruction(&I32WrapI64);
            f.instruction(&LocalGet(1));
            f.instruction(&Call(str_eq_idx));
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&LocalGet(7));
                f.instruction(&LocalGet(2));
                f.instruction(&I64Store(mem(12, 3)));
                f.instruction(&Br(2));
            }
            f.instruction(&End);
            // idx = (idx+1)%cap
            f.instruction(&LocalGet(6));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(3));
            f.instruction(&I32RemU);
            f.instruction(&LocalSet(6));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// __hashmap_get_str / __hashmap_contains_str（is_contains 决定返回 i32/i64）。
    fn build_rt_hashmap_get_str(str_hash_idx: u32, str_eq_idx: u32, is_contains: bool) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let result_ty = if is_contains { ValType::I32 } else { ValType::I64 };
        // params 0=map,1=key; locals 2=cap,3=buckets,4=idx,5=addr,6=probes (i32); 7=h(i64)
        let mut f = wasm_encoder::Function::new(vec![(5, ValType::I32), (1, ValType::I64)]);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalSet(2));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalSet(3));
        // w154：cap == 0（未 put 过的空 map）时 hash % cap 除零——先返回 miss。
        f.instruction(&LocalGet(2));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        emit_zero(if is_contains { ValType::I32 } else { ValType::I64 }, &mut f);
        f.instruction(&Return);
        f.instruction(&End);

        // h = __str_hash(key)
        f.instruction(&LocalGet(1));
        f.instruction(&Call(str_hash_idx));
        f.instruction(&LocalSet(7));
        // idx = ((h ^ (h>>32)) & 0x7fffffff) % cap
        f.instruction(&LocalGet(7));
        f.instruction(&LocalGet(7));
        f.instruction(&I64Const(32));
        f.instruction(&I64ShrU);
        f.instruction(&I64Xor);
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(0x7fffffff));
        f.instruction(&I32And);
        f.instruction(&LocalGet(2));
        f.instruction(&I32RemU);
        f.instruction(&LocalSet(4));
        // probes = 0
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(6));
        f.instruction(&Block(wasm_encoder::BlockType::Result(result_ty)));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            // if probes >= cap → miss
            f.instruction(&LocalGet(6));
            f.instruction(&LocalGet(2));
            f.instruction(&I32GeU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                emit_zero(if is_contains { ValType::I32 } else { ValType::I64 }, &mut f);
                f.instruction(&Br(2));
            }
            f.instruction(&End);
            // addr = buckets + idx*20
            f.instruction(&LocalGet(3));
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(20));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(5));
            // if !occupied → miss
            f.instruction(&LocalGet(5));
            f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&I32Eqz);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                emit_zero(if is_contains { ValType::I32 } else { ValType::I64 }, &mut f);
                f.instruction(&Br(2));
            }
            f.instruction(&End);
            // if __checked_str_eq(stored_key_ptr, key) → hit
            f.instruction(&LocalGet(5));
            f.instruction(&I64Load(mem(4, 3)));
            f.instruction(&I32WrapI64);
            f.instruction(&LocalGet(1));
            f.instruction(&Call(str_eq_idx));
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                if is_contains {
                    f.instruction(&I32Const(1));
                } else {
                    f.instruction(&LocalGet(5));
                    f.instruction(&I64Load(mem(12, 3)));
                }
                f.instruction(&Br(2));
            }
            f.instruction(&End);
            // idx = (idx+1)%cap; probes++
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(2));
            f.instruction(&I32RemU);
            f.instruction(&LocalSet(4));
            f.instruction(&LocalGet(6));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(6));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&Unreachable);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    // ─── 函数 ──────────────────────────────────────────────────────────────

    /// 检查函数是否是 __ClassName_init，返回类名
    fn extract_init_class_name(func_name: &str) -> Option<String> {
        if func_name.starts_with("__") && func_name.ends_with("_init") && !func_name.ends_with("_init_body") {
            Some(func_name[2..func_name.len()-5].to_string())
        } else {
            None
        }
    }

    fn emit_function(&self, func: &CHIRFunction, codes: &mut CodeSection) {
        let param_count = func.params.len() as u32;
        let is_init = Self::extract_init_class_name(&func.name).is_some();

        // 优先使用 CHIR lowering 阶段记录的 local 类型（精确），
        // fallback 到 collect_locals_from_block（向后兼容）
        let mut locals_map: Vec<(u32, ValType)> = if !func.local_wasm_types.is_empty() {
            func.local_wasm_types.iter()
                .filter(|(&idx, _)| idx >= param_count)
                .map(|(&idx, &ty)| (idx, ty))
                .collect()
        } else {
            let mut out = Vec::new();
            collect_locals_from_block(&func.body, param_count, &mut out);
            out
        };
        locals_map.sort_by_key(|&(idx, _)| idx);
        locals_map.dedup_by_key(|l| l.0);

        // 构建当前函数所有 local（含参数）的类型表，供 emit_stmt 中 local.set 类型修正
        {
            let mut lt = self.current_local_types.borrow_mut();
            lt.clear();
            for (i, p) in func.params.iter().enumerate() {
                lt.insert(i as u32, p.wasm_ty);
            }
            for &(idx, ty) in &locals_map {
                lt.insert(idx, ty);
            }
            // 无 debug
        }

        // wasm_encoder 的 locals 格式：(count, ValType) 的 run-length
        let locals_for_encoder = run_length_encode_locals(&locals_map, param_count);
        let mut wasm_func = wasm_encoder::Function::new(locals_for_encoder);

        // w61a：函数序言压入调用栈帧（[name_ptr][caller_line]），用于未捕获
        // 异常的多帧栈。__exc_line 此刻仍是调用方写入的调用点行号。
        self.current_is_main.set(func.name == "main");
        self.current_return_ty.set(match func.return_ty {
            Type::Unit | Type::Nothing => None,
            _ => Some(func.return_wasm_ty),
        });
        // w124a：按函数声明级溢出策略设置当前上下文（Add/Sub/Mul 的 checked
        // 路径据此选择抛异常 / 饱和 / 回绕）。
        self.current_overflow_mode.set(func.overflow_mode);
        self.emit_frame_push(func, &mut wasm_func);

        // init 函数 prologue：分配对象，设 this local
        if let Some(class_name) = Self::extract_init_class_name(&func.name) {
            let obj_size = self.class_object_sizes.get(&class_name).copied().unwrap_or(16);
            let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
            // this local = param_count (第一个非参数 local，由 lowering 分配)
            let this_local = param_count;
            wasm_func.instruction(&Instruction::I32Const(obj_size as i32));
            wasm_func.instruction(&Instruction::Call(alloc_idx));
            wasm_func.instruction(&Instruction::LocalSet(this_local));
            // 如果有 vtable，在 offset 0 存储运行期类型 id（虚派发 / as-is 判型）
            if *self.class_has_vtable.get(&class_name).unwrap_or(&false) {
                let tid = self.class_type_ids.get(&class_name).copied().unwrap_or(0) as i32;
                wasm_func.instruction(&Instruction::LocalGet(this_local));
                wasm_func.instruction(&Instruction::I32Const(tid));
                wasm_func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
            }
        }

        // 全模块静态初始化：程序入口（main）启动时按**源码声明顺序**交错执行
        // 顶层绑定初始化（`__init_global_{声明序号}`）与类型的静态初始化单元
        // （`Type.__static_fields_init` 静态字段初始化器、w56a，随后
        // `Type.__static_init` 静态初始化块；6.1.2.2(24)）。w201a 前分两轮
        // （先全部类型静态初始化、再全部顶层绑定），使文本上先声明的顶层绑定
        // 被后声明类型的静态初始化覆盖（cjc 实测按声明序交错，如 a14_08 的
        // `var indicator` 与 `class Test` 的 static init）。
        if func.name == "main" {
            // 初始化单元 = (声明序号, 同类内子序, 名字, 函数索引)。类型内部
            // 静态字段初始化器（子序 0）先于 static init 块（子序 1），与书写
            // 顺序无关（cjc 实测）。顶层绑定与类型占不同的声明序号，可统一归并。
            let mut units: Vec<(usize, u8, String, u32)> = Vec::new();
            let mut covered: std::collections::HashSet<u32> = std::collections::HashSet::new();
            for (ord, name) in self.class_order.clone() {
                for (sub, suffix) in [
                    ".__static_fields_init",
                    ".__static_init",
                ]
                .iter()
                .enumerate()
                {
                    let key = format!("{}{}", name, suffix);
                    if let Some(&idx) = self.func_indices.get(&key) {
                        units.push((ord, sub as u8, key, idx));
                        covered.insert(idx);
                    }
                }
            }
            // 顶层绑定初始化单元：函数名 `__init_global_{全局声明序号}`。
            for (n, &i) in self.func_indices.iter() {
                if let Some(rest) = n.strip_prefix("__init_global_") {
                    if let Ok(ord) = rest.parse::<usize>() {
                        units.push((ord, 0, n.clone(), i));
                        covered.insert(i);
                    }
                }
            }
            // 声明序号表未覆盖的合成单元（如 `GlobalInitThrow{N}` 的顶层 throw、
            // extend 合成类）排在所有有序单元之后，按名稳定排序。
            for (sub, suffix) in [
                ".__static_fields_init",
                ".__static_init",
            ]
            .iter()
            .enumerate()
            {
                let mut si: Vec<(String, u32)> = self
                    .func_indices
                    .iter()
                    .filter(|(n, _)| n.ends_with(suffix))
                    .map(|(n, &i)| (n.clone(), i))
                    .filter(|(_, i)| !covered.contains(i))
                    .collect();
                si.sort();
                si.dedup_by_key(|(_, i)| *i);
                for (n, idx) in si {
                    if covered.insert(idx) {
                        units.push((usize::MAX, sub as u8, n, idx));
                    }
                }
            }
            units.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
            for (_, _, _, idx) in units {
                wasm_func.instruction(&Instruction::Call(idx));
            }
            // w58a：静态初始化（含 static init 块/静态字段初始化器）中抛出的
            // 异常应终止程序（6.1.2.2(24)）。这些初始化以普通函数形式调用，
            // 未捕获异常会置位 __exc_flag 并返回；此处若检测到挂起异常则 trap。
            self.emit_pending_exc_trap(&mut wasm_func);
        }

        let has_result = !wasm_result_tys(&func.return_ty, func.return_wasm_ty).is_empty();

        if is_init {
            // init 函数：emit body，然后 epilogue 返回 this
            self.emit_block_void(&func.body, &mut wasm_func);
            let this_local = param_count;
            wasm_func.instruction(&Instruction::LocalGet(this_local));
            self.emit_frame_pop(&mut wasm_func);
            wasm_func.instruction(&Instruction::Return);
        } else if has_result {
            self.emit_block_with_ty(&func.body, func.return_wasm_ty, &mut wasm_func);
        } else {
            self.emit_block_void(&func.body, &mut wasm_func);
        }

        // w58a：main 正常结束时若仍有未处理异常挂起（例如被调函数抛出、而
        // 调用点未处于 try 中），按「未捕获即终止」trap（进程非零退出）。
        // 结果值若在栈上（has_result），本检查不触碰它，End 前仍可正常返回。
        if func.name == "main" && !is_init {
            self.emit_pending_exc_trap(&mut wasm_func);
            // w61a：正常结束前 flush stdout 缓冲。
            self.emit_out_flush_call(&mut wasm_func);
        }

        self.emit_frame_pop(&mut wasm_func);
        wasm_func.instruction(&Instruction::End);
        codes.function(&wasm_func);
    }

    /// w61a：调用 `__out_flush()`（若已注册）。
    fn emit_out_flush_call(&self, f: &mut wasm_encoder::Function) {
        if let Some(&fl) = self.func_indices.get(RT_OUT_FLUSH) {
            f.instruction(&Instruction::Call(fl));
        }
    }

    /// w61a：函数序言压帧 —— `d = __frame_depth; if d < CAP { buf[d*8]=name;
    /// buf[d*8+4]=__exc_line; __frame_depth = d+1 }`。
    fn emit_frame_push(&self, func: &CHIRFunction, f: &mut wasm_encoder::Function) {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let g = |n: &str| self.static_global_indices.get(n).map(|&(i, _)| i).unwrap_or(0);
        let depth = g("__frame_depth");
        let buf = g("__frame_buf");
        let line = g("__exc_line");
        let name_addr = self.frame_name_addrs.get(&func.name).copied().unwrap_or(0);
        // if (__frame_depth < CAP)
        f.instruction(&GlobalGet(depth));
        f.instruction(&I32Const((FRAME_CAP - 1) as i32));
        f.instruction(&I32LtU);
        f.instruction(&If(BlockType::Empty));
        // buf[depth*8+0] = name_addr
        f.instruction(&GlobalGet(buf));
        f.instruction(&GlobalGet(depth));
        f.instruction(&I32Const(8));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&I32Const(name_addr as i32));
        f.instruction(&I32Store(mem(0, 2)));
        // buf[depth*8+4] = __exc_line
        f.instruction(&GlobalGet(buf));
        f.instruction(&GlobalGet(depth));
        f.instruction(&I32Const(8));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&GlobalGet(line));
        f.instruction(&I32Store(mem(4, 2)));
        // __frame_depth = depth + 1
        f.instruction(&GlobalGet(depth));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&GlobalSet(depth));
        f.instruction(&End);
    }

    /// w61a：函数返回前退帧 —— `if (__frame_depth > 0) __frame_depth -= 1`。
    fn emit_frame_pop(&self, f: &mut wasm_encoder::Function) {
        use wasm_encoder::Instruction::*;
        let depth = self.static_global_indices.get("__frame_depth").map(|&(i, _)| i).unwrap_or(0);
        f.instruction(&GlobalGet(depth));
        f.instruction(&I32Const(0));
        f.instruction(&I32GtS);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&GlobalGet(depth));
        f.instruction(&I32Const(1));
        f.instruction(&I32Sub);
        f.instruction(&GlobalSet(depth));
        f.instruction(&End);
    }

    /// w58a：若全局异常标志非零则 trap（`if (__exc_flag != 0) unreachable`）。
    fn emit_pending_exc_trap(&self, func: &mut wasm_encoder::Function) {
        let exc_idx = self.static_global_indices.get("__exc_flag").map(|&(i, _)| i).unwrap_or(2);
        func.instruction(&Instruction::GlobalGet(exc_idx));
        func.instruction(&Instruction::If(BlockType::Empty));
        func.instruction(&Instruction::Unreachable);
        func.instruction(&Instruction::End);
    }

    fn emit_block(&self, block: &CHIRBlock, func: &mut wasm_encoder::Function) {
        for stmt in &block.stmts {
            self.emit_stmt_void(stmt, func);
        }
        if let Some(result) = &block.result {
            self.emit_expr(result, func);
        }
    }

    /// 判断 CHIRExpr 是否会在 WASM 栈上留下一个值
    /// 与 emit_expr 的实际行为保持一致，避免错误的 drop/local.set
    fn expr_produces_wasm_value_ctx(&self, expr: &CHIRExpr) -> bool {
        // w58b：非空 match 一律以「结果块」发射（emit_match 的 has_result 对
        // 非空分支取 Result），即使 AST 类型为 Unit 也会在栈上留下 i32；
        // emit_expr_void 的 Match 分支亦无条件 Drop。若沿用下方 Unit→false，
        // 嵌套 match 作为分支体时 emit_block_with_ty 会再补一个零，导致
        // 「values remaining on stack at end of block」。
        if matches!(&expr.kind, CHIRExprKind::Match { arms, .. } if !arms.is_empty()) {
            return true;
        }
        // w166a：纯计算类表达式（Binary/Cast/FieldGet/Load/Local/Global 等）
        // 的 emit_expr 无论静态类型标注如何都会在栈上留一个值——典型如无显式
        // 返回标注的函数调用参与运算时 ty 被推断为 Unit，但 wasm_ty 仍为具体
        // 值类型并在 emit_expr 中产值。此前这里先按 ty=Unit 返回 false，调用方
        // 在 emit_expr 之后再补零，形成「values remaining on stack at end of
        // block / function」的非法 wasm。判定须与 emit_expr 实际行为一致，
        // 故先于 Unit 早退处理这些「恒定产出」的表达式种类（Match 已单独处理）。
        if Self::expr_kind_always_produces_value(&expr.kind)
            && !matches!(expr.kind, CHIRExprKind::Match { .. })
        {
            return true;
        }
        // w166a：调用是否在栈上产值，以被调函数的实际 CHIR 签名
        // （func_void_map ← CHIRFunction.return_ty）为准。CHIR 调用表达式自身
        // 的 ty 可能因类型推断表未收录「无显式返回标注」的函数而降为 Unit，
        // 而函数实际返回 Float64 等值类型。若沿用 ty=Unit 早退为 false，
        // emit_expr 已发出的调用结果会残留在栈上（macro/a07 簇）。
        match &expr.kind {
            CHIRExprKind::Call { func_idx, .. } => {
                if let Some(&is_void) = self.func_void_map.get(func_idx) {
                    return !is_void;
                }
            }
            CHIRExprKind::MethodCall { func_idx: Some(idx), .. } => {
                if let Some(&is_void) = self.func_void_map.get(idx) {
                    return !is_void;
                }
            }
            _ => {}
        }
        if matches!(expr.ty, Type::Unit | Type::Nothing) {
            return false;
        }
        match &expr.kind {
            // If 表达式：检查 then 分支的 result 是否真正产出值
            CHIRExprKind::If { then_block, .. } => {
                if let Some(result) = &then_block.result {
                    self.expr_produces_wasm_value_ctx(result)
                } else {
                    then_block.stmts.iter().any(|s| matches!(s, CHIRStmt::Return(_)))
                }
            }
            // Block：检查 result 是否真正产出值
            CHIRExprKind::Block(block) => {
                if let Some(result) = &block.result {
                    self.expr_produces_wasm_value_ctx(result)
                } else {
                    false
                }
            }
            // Call：检查被调用函数的实际返回类型
            CHIRExprKind::Call { func_idx, .. } => {
                if let Some(&is_void) = self.func_void_map.get(func_idx) {
                    !is_void
                } else {
                    true
                }
            }
            CHIRExprKind::MethodCall { func_idx, .. } => {
                if let Some(idx) = func_idx {
                    if let Some(&is_void) = self.func_void_map.get(idx) {
                        return !is_void;
                    }
                }
                true
            }
            // Cast：emit_expr 总是产出值（void inner 时补零）
            CHIRExprKind::Cast { .. } => true,
            CHIRExprKind::Store { .. } => false,
            CHIRExprKind::FieldSet { .. } => false,
            CHIRExprKind::ArraySet { .. } => false,
            CHIRExprKind::Print { .. } => false,
            _ => true,
        }
    }

    /// 静态版本（不需要 self 的场景，兼容旧调用）
    fn expr_produces_wasm_value(expr: &CHIRExpr) -> bool {
        // w58b：非空 match 总是留下 i32（见 expr_produces_wasm_value_ctx 说明）。
        if matches!(&expr.kind, CHIRExprKind::Match { arms, .. } if !arms.is_empty()) {
            return true;
        }
        if matches!(expr.ty, Type::Unit | Type::Nothing) {
            return false;
        }
        match &expr.kind {
            CHIRExprKind::If { then_block, .. } => {
                then_block.result.is_some()
                    || then_block.stmts.iter().any(|s| matches!(s, CHIRStmt::Return(_)))
            }
            CHIRExprKind::Block(block) => block.result.is_some(),
            CHIRExprKind::MethodCall { .. } => {
                !matches!(expr.ty, Type::Unit | Type::Nothing)
            }
            CHIRExprKind::Print { .. } => false,
            CHIRExprKind::Store { .. } => false,
            CHIRExprKind::FieldSet { .. } => false,
            CHIRExprKind::ArraySet { .. } => false,
            _ => true,
        }
    }

    /// 检查表达式类型是否总是在 WASM 栈上产生值（不依赖 ty 字段）
    /// 仅包含纯计算类表达式，不包含 Call/MethodCall（它们可能是 void）
    fn expr_kind_always_produces_value(kind: &CHIRExprKind) -> bool {
        matches!(kind,
            CHIRExprKind::Integer(_) | CHIRExprKind::Float(_) | CHIRExprKind::Float32(_)
            | CHIRExprKind::Bool(_) | CHIRExprKind::String(_) | CHIRExprKind::Rune(_)
            | CHIRExprKind::Local(_) | CHIRExprKind::Global(_)
            | CHIRExprKind::Binary { .. } | CHIRExprKind::Unary { .. }
            | CHIRExprKind::Cast { .. }
            | CHIRExprKind::FieldGet { .. } | CHIRExprKind::ArrayGet { .. }
            | CHIRExprKind::TupleGet { .. } | CHIRExprKind::TupleNew { .. }
            | CHIRExprKind::StructNew { .. } | CHIRExprKind::ArrayLiteral { .. }
            | CHIRExprKind::ArrayNew { .. }
            | CHIRExprKind::Match { .. }
            | CHIRExprKind::Load { .. }
            | CHIRExprKind::BuiltinAbs { .. } | CHIRExprKind::BuiltinCompareTo { .. }
            | CHIRExprKind::BuiltinStringIsEmpty { .. }
            | CHIRExprKind::MathUnary { .. } | CHIRExprKind::MathBinary { .. }
            // w76c（D10）：CallIndirect 不再无条件视为产出值——闭包可返回 Unit
            //（如 `(Int64)->Unit` 的 λ），此时间接调用签名无结果，若在此补 Drop
            // 会得到「drop on empty stack」的非法 wasm。是否产出值改由
            // expr_produces_wasm_value_ctx 依据 CallIndirect 的 ty 字段判定。
        )
    }

    /// 获取表达式实际产出的 WASM 类型。
    /// 对于指针/对象类型（Array, Struct, String 等），实际 WASM 类型始终是 I32，
    /// 即使 CHIR lowering 错误地标记为 I64。
    fn actual_wasm_ty(expr: &CHIRExpr) -> ValType {
        if matches!(expr.ty, Type::Unit | Type::Nothing) {
            return expr.wasm_ty;
        }
        // 对于指针/对象类型，使用 ty.to_wasm() 而非 wasm_ty
        match &expr.ty {
            Type::Array(_) | Type::Tuple(_) | Type::Struct(..)
            | Type::String | Type::Range | Type::Option(_)
            | Type::Result(_, _) | Type::Slice(_) | Type::Map(_, _)
            | Type::Function { .. } | Type::TypeParam(_)
            | Type::This | Type::Qualified(_) => ValType::I32,
            _ => expr.wasm_ty,
        }
    }

    /// void 上下文的块 emit（Unit If 分支），对产生的 result 主动 Drop
    fn emit_block_void(&self, block: &CHIRBlock, func: &mut wasm_encoder::Function) {
        for stmt in &block.stmts {
            self.emit_stmt_void(stmt, func);
        }
        if let Some(result) = &block.result {
            self.emit_expr_void(result, func);
        }
    }

    /// 带期望返回类型的块 emit（用于 If 分支，确保类型一致）
    fn emit_block_with_ty(&self, block: &CHIRBlock, expected_ty: ValType, func: &mut wasm_encoder::Function) {
        for stmt in &block.stmts {
            self.emit_stmt_void(stmt, func);
        }
        if let Some(result) = &block.result {
            if !self.expr_produces_wasm_value_ctx(result) {
                self.emit_expr(result, func);
                emit_zero(expected_ty, func);
            } else {
                self.emit_expr(result, func);
                if result.wasm_ty != expected_ty {
                    self.emit_cast(result.wasm_ty, expected_ty, func);
                }
            }
        } else {
            emit_zero(expected_ty, func);
        }
    }

    // ─── 表达式 ────────────────────────────────────────────────────────────

    /// w31a：判断 AST 类型是否为整数（用于 checked 模式溢出检查）。
    fn is_integer_ty(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Int8 | Type::Int16 | Type::Int32 | Type::Int64 | Type::IntNative
                | Type::UInt8 | Type::UInt16 | Type::UInt32 | Type::UInt64
                | Type::UIntNative | Type::Rune
        )
    }

    /// w69c：无符号整数类型（右移需逻辑移位）。
    fn is_unsigned_int_ty(ty: &Type) -> bool {
        matches!(
            ty,
            Type::UInt8 | Type::UInt16 | Type::UInt32 | Type::UInt64
                | Type::UIntNative | Type::Rune
        )
    }

    /// w31a：整数算术对应的检查助手名。
    fn checked_arith_helper(op: &BinOp, unsigned: bool, ty: ValType) -> &'static str {
        let i32w = matches!(ty, ValType::I32);
        match (op, unsigned, i32w) {
            (BinOp::Add, false, true) => RT_CHK_ADD_I32,
            (BinOp::Sub, false, true) => RT_CHK_SUB_I32,
            (BinOp::Mul, false, true) => RT_CHK_MUL_I32,
            (BinOp::Add, false, false) => RT_CHK_ADD_I64,
            (BinOp::Sub, false, false) => RT_CHK_SUB_I64,
            (BinOp::Mul, false, false) => RT_CHK_MUL_I64,
            (BinOp::Add, true, true) => RT_CHK_ADDU_I32,
            (BinOp::Sub, true, true) => RT_CHK_SUBU_I32,
            (BinOp::Mul, true, true) => RT_CHK_MULU_I32,
            (BinOp::Add, true, false) => RT_CHK_ADDU_I64,
            (BinOp::Sub, true, false) => RT_CHK_SUBU_I64,
            _ => RT_CHK_MULU_I64,
        }
    }

    /// w124a：`@OverflowSaturating` 下整数加/减/乘对应的饱和助手名。
    fn saturating_arith_helper(op: &BinOp, unsigned: bool, ty: ValType) -> &'static str {
        let i32w = matches!(ty, ValType::I32);
        match (op, unsigned, i32w) {
            (BinOp::Add, false, true) => RT_SAT_ADD_I32_S,
            (BinOp::Sub, false, true) => RT_SAT_SUB_I32_S,
            (BinOp::Mul, false, true) => RT_SAT_MUL_I32_S,
            (BinOp::Add, false, false) => RT_SAT_ADD_I64_S,
            (BinOp::Sub, false, false) => RT_SAT_SUB_I64_S,
            (BinOp::Mul, false, false) => RT_SAT_MUL_I64_S,
            (BinOp::Add, true, true) => RT_SAT_ADD_I32_U,
            (BinOp::Sub, true, true) => RT_SAT_SUB_I32_U,
            (BinOp::Mul, true, true) => RT_SAT_MUL_I32_U,
            (BinOp::Add, true, false) => RT_SAT_ADD_I64_U,
            (BinOp::Sub, true, false) => RT_SAT_SUB_I64_U,
            _ => RT_SAT_MUL_I64_U,
        }
    }

    fn emit_expr(&self, expr: &CHIRExpr, func: &mut wasm_encoder::Function) {
        match &expr.kind {
            CHIRExprKind::Integer(n) => {
                match expr.wasm_ty {
                    ValType::I32 => { func.instruction(&Instruction::I32Const(*n as i32)); }
                    ValType::I64 => { func.instruction(&Instruction::I64Const(*n)); }
                    _ => { func.instruction(&Instruction::I32Const(0)); }
                }
            }
            CHIRExprKind::Float(f) => { func.instruction(&Instruction::F64Const(*f)); }
            CHIRExprKind::Float32(f) => { func.instruction(&Instruction::F32Const(*f)); }
            CHIRExprKind::Bool(b) => {
                func.instruction(&Instruction::I32Const(if *b { 1 } else { 0 }));
            }
            CHIRExprKind::Rune(c) => {
                func.instruction(&Instruction::I32Const(*c as i32));
            }
            CHIRExprKind::String(s) => {
                // 字符串字面量：返回数据段中的内存地址
                let addr = self.string_addresses.get(s).copied().unwrap_or(0);
                func.instruction(&Instruction::I32Const(addr as i32));
            }

            CHIRExprKind::Local(idx) => {
                func.instruction(&Instruction::LocalGet(*idx));
                // If the actual WASM local type differs from expr.wasm_ty, cast
                if let Some(&actual_ty) = self.current_local_types.borrow().get(idx) {
                    if actual_ty != expr.wasm_ty {
                        self.emit_cast(actual_ty, expr.wasm_ty, func);
                    }
                }
            }
            CHIRExprKind::Global(name) => {
                if let Some(&(idx, gty)) = self.static_global_indices.get(name) {
                    // w56a：static 字段读 → 模块级 wasm 全局槽。
                    func.instruction(&Instruction::GlobalGet(idx));
                    if gty != expr.wasm_ty {
                        self.emit_cast(gty, expr.wasm_ty, func);
                    }
                } else {
                    // 全局变量简化：读堆指针占位
                    func.instruction(&Instruction::GlobalGet(0));
                    // GlobalGet(0) always produces I32; cast if expr expects I64
                    if expr.wasm_ty == ValType::I64 {
                        func.instruction(&Instruction::I64ExtendI32S);
                    }
                }
            }

            CHIRExprKind::Binary { op, left, right } => {
                // w209a：CHIR 的 `&&` / `||` 统一按短路求值发射。
                //
                // 用户源码里的 `&&`/`||` 在 lowering 阶段已经降为 `If`，但 lowering
                // 内部（容器判等、边界检查、assert 等辅助代码）仍有大量**手工构造**的
                // `CHIRExprKind::Binary { op: LogicalAnd | LogicalOr, .. }`。历史实现把它
                // 们直接发射成 `i32.and` / `i32.or`，两侧都会被求值：一旦右侧是对左侧
                // 守卫的解引用（典型「槽位非空 && 读取槽位」），空槽就会按指针解引用
                // （w208a 的 HashSet 越界）。这里在 CHIR 的唯一发射入口统一生成短路
                // 控制流，使任何构造点都不再可能退化为 eager 求值：
                //   a && b → if (a != 0) { (b != 0) as i32 } else { 0 }
                //   a || b → if (a != 0) { 1 }            else { (b != 0) as i32 }
                if matches!(op, BinOp::LogicalAnd | BinOp::LogicalOr) {
                    self.emit_logical_short_circuit(op, left, right, expr, func);
                    return;
                }
                // 确定操作所需的操作数类型：
                // - 算术/位操作：使用结果类型（expr.wasm_ty）
                // - 比较操作：使用操作数类型（left.wasm_ty），结果为 I32 (bool)
                let operand_ty = match op {
                    BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq
                    | BinOp::Gt | BinOp::GtEq => left.wasm_ty,
                    _ => expr.wasm_ty,
                };
                self.emit_expr(left, func);
                // 若操作数为 void（Unit/Nothing），补零值作为默认值
                if !self.expr_produces_wasm_value_ctx(left) {
                    emit_zero(operand_ty, func);
                } else if left.wasm_ty != operand_ty {
                    self.emit_cast(left.wasm_ty, operand_ty, func);
                }
                self.emit_expr(right, func);
                if !self.expr_produces_wasm_value_ctx(right) {
                    emit_zero(operand_ty, func);
                } else if right.wasm_ty != operand_ty {
                    self.emit_cast(right.wasm_ty, operand_ty, func);
                }
                // w31a：检查模式下整数加/减/乘改用溢出检查助手（溢出 trap）。
                // 仅对整数类型的 Add/Sub/Mul 生效；字符串/浮点运算保持原路径。
                let checked_arith = self.checked
                    && matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul)
                    && Self::is_integer_ty(&expr.ty)
                    && matches!(operand_ty, ValType::I32 | ValType::I64);
                if checked_arith {
                    let unsigned = matches!(
                        expr.ty,
                        Type::UInt8 | Type::UInt16 | Type::UInt32 | Type::UInt64
                            | Type::UIntNative | Type::Rune
                    );
                    // w124a：按当前函数的声明级溢出策略选择：
                    //   Normal     → checked 助手（溢出抛 OverflowException）
                    //   Wrapping   → 原生 wasm 运算（模 2^n 回绕）
                    //   Saturating → 饱和助手（钳制到类型 min/max）
                    match self.current_overflow_mode.get() {
                        crate::chir::lower_expr::OverflowMode::Wrapping => {
                            self.emit_binary_op(op, operand_ty, func);
                        }
                        crate::chir::lower_expr::OverflowMode::Saturating => {
                            let hname = Self::saturating_arith_helper(op, unsigned, operand_ty);
                            if let Some(&hidx) = self.func_indices.get(hname) {
                                func.instruction(&Instruction::Call(hidx));
                            } else {
                                self.emit_binary_op(op, operand_ty, func);
                            }
                        }
                        crate::chir::lower_expr::OverflowMode::Normal => {
                            let hname = Self::checked_arith_helper(op, unsigned, operand_ty);
                            if let Some(&hidx) = self.func_indices.get(hname) {
                                func.instruction(&Instruction::Call(hidx));
                            } else {
                                self.emit_binary_op(op, operand_ty, func);
                            }
                        }
                    }
                } else if matches!(op, BinOp::Shr)
                    && Self::is_unsigned_int_ty(&expr.ty)
                    && matches!(operand_ty, ValType::I32 | ValType::I64)
                {
                    // w69c：无符号整数右移必须逻辑右移（高位补 0）。此前统一发
                    // I32/I64ShrS（算术右移），UInt64 最高位为 1 时被符号扩展成全 1
                    // （`(1u64 << 63) >> 63` 得 18446744073709551615）。
                    if operand_ty == ValType::I64 {
                        func.instruction(&Instruction::I64ShrU);
                    } else {
                        func.instruction(&Instruction::I32ShrU);
                    }
                } else if matches!(op, BinOp::Div | BinOp::Mod)
                    && Self::is_unsigned_int_ty(&expr.ty)
                    && matches!(operand_ty, ValType::I32 | ValType::I64)
                {
                    // w84a（D-U64-1）：无符号整数的除法/取模必须用 div_u/rem_u。
                    // 此前统一发 div_s/rem_s，UInt64.Max（i64 位模式 -1）做
                    // `/`、`%` 得 0 / -1（打印回 18446744073709551615）。
                    let is_div = matches!(op, BinOp::Div);
                    if operand_ty == ValType::I64 {
                        func.instruction(if is_div { &Instruction::I64DivU } else { &Instruction::I64RemU });
                    } else {
                        func.instruction(if is_div { &Instruction::I32DivU } else { &Instruction::I32RemU });
                    }
                } else if matches!(op, BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq)
                    && (Self::is_unsigned_int_ty(&left.ty) || Self::is_unsigned_int_ty(&right.ty))
                    && matches!(operand_ty, ValType::I32 | ValType::I64)
                {
                    // w86a：无符号整数有序比较必须用 lt_u/le_u/gt_u/ge_u。此前统一发
                    // *_s，最高位置位时（如 UInt64.Max > 5）按有符号数比较得反值。
                    // 仅当任一操作数为无符号整数时启用；结果仍为 I32 布尔。
                    if operand_ty == ValType::I64 {
                        func.instruction(match op {
                            BinOp::Lt => &Instruction::I64LtU,
                            BinOp::LtEq => &Instruction::I64LeU,
                            BinOp::Gt => &Instruction::I64GtU,
                            _ => &Instruction::I64GeU,
                        });
                    } else {
                        func.instruction(match op {
                            BinOp::Lt => &Instruction::I32LtU,
                            BinOp::LtEq => &Instruction::I32LeU,
                            BinOp::Gt => &Instruction::I32GtU,
                            _ => &Instruction::I32GeU,
                        });
                    }
                } else {
                    self.emit_binary_op(op, operand_ty, func);
                }
                // Binary op result type: comparisons/logical produce I32, arithmetic produces operand_ty
                let result_ty = match op {
                    BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq
                    | BinOp::Gt | BinOp::GtEq
                    | BinOp::LogicalAnd | BinOp::LogicalOr => ValType::I32,
                    _ => operand_ty,
                };
                if result_ty != expr.wasm_ty {
                    self.emit_cast(result_ty, expr.wasm_ty, func);
                }
            }
            CHIRExprKind::Unary { op, expr: inner } => {
                if matches!(op, UnaryOp::Neg) {
                    // Neg: 需要 0 在栈底，inner 在栈顶，然后 sub
                    match expr.wasm_ty {
                        ValType::F64 => {
                            self.emit_expr(inner, func);
                            func.instruction(&Instruction::F64Neg);
                        }
                        ValType::F32 => {
                            self.emit_expr(inner, func);
                            func.instruction(&Instruction::F32Neg);
                        }
                        ValType::I64 => {
                            func.instruction(&Instruction::I64Const(0));
                            self.emit_expr(inner, func);
                            if !self.expr_produces_wasm_value_ctx(inner) { emit_zero(ValType::I64, func); }
                            func.instruction(&Instruction::I64Sub);
                        }
                        _ => {
                            func.instruction(&Instruction::I32Const(0));
                            self.emit_expr(inner, func);
                            if !self.expr_produces_wasm_value_ctx(inner) { emit_zero(ValType::I32, func); }
                            func.instruction(&Instruction::I32Sub);
                        }
                    }
                } else {
                    self.emit_expr(inner, func);
                    if !self.expr_produces_wasm_value_ctx(inner) {
                        emit_zero(ValType::I32, func);
                    } else if matches!(op, UnaryOp::Not) && inner.wasm_ty == ValType::I64 {
                        func.instruction(&Instruction::I32WrapI64);
                    }
                    self.emit_unary_op(op, expr.wasm_ty, func);
                }
            }

            CHIRExprKind::Call { func_idx, args } => {
                let expected_param_tys = self.func_param_types.get(func_idx);
                // Only emit as many args as the function expects (truncate excess)
                let emit_count = if let Some(pts) = expected_param_tys {
                    args.len().min(pts.len())
                } else {
                    args.len()
                };
                for (i, arg) in args.iter().take(emit_count).enumerate() {
                    self.emit_expr(arg, func);
                    let produces = self.expr_produces_wasm_value_ctx(arg);
                    let arg_ty = if !produces {
                        let target = expected_param_tys
                            .and_then(|pts| pts.get(i).copied())
                            .unwrap_or(arg.wasm_ty);
                        emit_zero(target, func);
                        target
                    } else {
                        arg.wasm_ty
                    };
                    if let Some(expected_ty) = expected_param_tys.and_then(|pts| pts.get(i).copied()) {
                        if arg_ty != expected_ty {
                            self.emit_cast(arg_ty, expected_ty, func);
                        }
                    }
                }
                // 补齐缺失的参数（重载解析 arity 不匹配时）
                if let Some(pts) = expected_param_tys {
                    for i in emit_count..pts.len() {
                        emit_zero(pts[i], func);
                    }
                }
                func.instruction(&Instruction::Call(*func_idx));
            }

            CHIRExprKind::MethodCall { func_idx, vtable_offset: _, receiver, args } => {
                self.emit_expr(receiver, func);
                let expected_param_tys = func_idx.and_then(|idx| self.func_param_types.get(&idx));
                // Coerce receiver to expected param 0 type
                let recv_ty = if !self.expr_produces_wasm_value_ctx(receiver) {
                    let target = expected_param_tys.and_then(|pts| pts.get(0).copied()).unwrap_or(receiver.wasm_ty);
                    emit_zero(target, func);
                    target
                } else {
                    receiver.wasm_ty
                };
                if let Some(expected_ty) = expected_param_tys.and_then(|pts| pts.get(0).copied()) {
                    if recv_ty != expected_ty {
                        self.emit_cast(recv_ty, expected_ty, func);
                    }
                }
                for (i, arg) in args.iter().enumerate() {
                    let param_i = i + 1; // skip receiver (param 0 = this)
                    self.emit_expr(arg, func);
                    let arg_ty = if !self.expr_produces_wasm_value_ctx(arg) {
                        let target = expected_param_tys
                            .and_then(|pts| pts.get(param_i).copied())
                            .unwrap_or(arg.wasm_ty);
                        emit_zero(target, func);
                        target
                    } else {
                        arg.wasm_ty
                    };
                    if let Some(expected_ty) = expected_param_tys.and_then(|pts| pts.get(param_i).copied()) {
                        if arg_ty != expected_ty {
                            self.emit_cast(arg_ty, expected_ty, func);
                        }
                    }
                }
                // 补齐缺失的参数（receiver 已占 param 0，args 从 param 1 开始）
                if let Some(pts) = expected_param_tys {
                    for i in (args.len() + 1)..pts.len() {
                        emit_zero(pts[i], func);
                    }
                }
                if let Some(idx) = func_idx {
                    func.instruction(&Instruction::Call(*idx));
                }
            }

            CHIRExprKind::CallIndirect { type_idx: _, args, callee } => {
                for arg in args {
                    self.emit_expr(arg, func);
                    if !self.expr_produces_wasm_value_ctx(arg) {
                        emit_zero(arg.wasm_ty, func);
                    }
                }
                self.emit_expr(callee, func);
                if !self.expr_produces_wasm_value_ctx(callee) {
                    emit_zero(ValType::I32, func);
                } else if callee.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                // Build type from actual arg types
                let wasm_params: Vec<ValType> = args.iter().map(|a| a.wasm_ty).collect();
                let wasm_results = if matches!(expr.ty, Type::Unit | Type::Nothing) {
                    vec![]
                } else {
                    vec![expr.wasm_ty]
                };
                let type_idx = self.find_or_create_func_type_idx(&wasm_params, &wasm_results);
                func.instruction(&Instruction::CallIndirect {
                    type_index: type_idx,
                    table_index: 0,
                });
            }

            CHIRExprKind::Cast { expr: inner, from_ty: _, to_ty } => {
                if matches!(inner.ty, Type::Unit | Type::Nothing) {
                    emit_zero(*to_ty, func);
                } else if !self.expr_produces_wasm_value_ctx(inner) {
                    // 内部表达式有副作用但不产生值（如 void Call）
                    self.emit_expr(inner, func);
                    emit_zero(*to_ty, func);
                } else {
                    self.emit_expr(inner, func);
                    // w166a：转换源宽度以内部表达式「实际发射」的 wasm 类型为准。
                    // CHIR 优化（内联/常量折叠）可能把 inner 换成另一种栈类型
                    // （如 i32 call 被内联为 i64 字面量），而 Cast.from_ty 仍是
                    // 优化前的静态类型；沿用 from_ty 会生成 i64.extend_i32_s
                    // 作用于 i64 的非法序列（「type mismatch: expected i32,
                    // found i64」）。
                    let actual_from = inner.wasm_ty;
                    if actual_from != *to_ty {
                        self.emit_cast(actual_from, *to_ty, func);
                    }
                }
            }

            CHIRExprKind::If { cond, then_block, else_block } => {
                self.emit_expr(cond, func);
                if !self.expr_produces_wasm_value_ctx(cond) {
                    func.instruction(&Instruction::I32Const(0));
                } else if cond.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                // 使用 expr_produces_wasm_value_ctx 统一判断，与 stmt 层一致
                let block_type = if self.expr_produces_wasm_value_ctx(expr) {
                    BlockType::Result(expr.wasm_ty)
                } else {
                    BlockType::Empty
                };
                func.instruction(&Instruction::If(block_type));
                // if 指令创建新的 WASM 标签层级，break 深度 +1
                let prev_depth = self.loop_break_depth.get();
                if prev_depth > 0 {
                    self.loop_break_depth.set(prev_depth + 1);
                }
                if matches!(block_type, BlockType::Empty) {
                    // Unit If：分支不得产生值；用 emit_block_void 确保栈干净
                    self.emit_block_void(then_block, func);
                } else {
                    // 有期望类型的 If，用 emit_block_with_ty 确保分支结果类型一致
                    self.emit_block_with_ty(then_block, expr.wasm_ty, func);
                }
                if let Some(else_blk) = else_block {
                    func.instruction(&Instruction::Else);
                    if matches!(block_type, BlockType::Empty) {
                        self.emit_block_void(else_blk, func);
                    } else {
                        self.emit_block_with_ty(else_blk, expr.wasm_ty, func);
                    }
                } else if !matches!(block_type, BlockType::Empty) {
                    // 有返回类型但缺少 else 分支：补零值，保持栈平衡
                    func.instruction(&Instruction::Else);
                    emit_zero(expr.wasm_ty, func);
                }
                func.instruction(&Instruction::End);
                // 退出 if 块，恢复 break 深度
                self.loop_break_depth.set(prev_depth);
            }

            CHIRExprKind::Block(block) => {
                if matches!(expr.ty, Type::Unit | Type::Nothing) {
                    self.emit_block_void(block, func);
                } else {
                    self.emit_block_with_ty(block, expr.wasm_ty, func);
                }
            }

            CHIRExprKind::FieldGet { object, field_offset, .. } => {
                self.emit_expr(object, func);
                if !self.expr_produces_wasm_value_ctx(object) {
                    emit_zero(ValType::I32, func);
                } else if object.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                func.instruction(&Instruction::I32Const(*field_offset as i32));
                func.instruction(&Instruction::I32Add);
                emit_load(expr.wasm_ty, func);
            }

            CHIRExprKind::ArrayGet { array, index } => {
                // w31a：检查模式下数组读经越界检查助手（越界 → trap）。
                let chk_name = match expr.wasm_ty {
                    ValType::I32 => Some(RT_CHK_ARR_GET_I32),
                    ValType::I64 => Some(RT_CHK_ARR_GET_I64),
                    ValType::F64 => Some(RT_CHK_ARR_GET_F64),
                    _ => None,
                };
                if self.checked {
                    if let Some(hname) = chk_name {
                        if let Some(&hidx) = self.func_indices.get(hname) {
                            self.emit_expr(array, func);
                            if !self.expr_produces_wasm_value_ctx(array) {
                                emit_zero(ValType::I32, func);
                            } else if array.wasm_ty == ValType::I64 {
                                func.instruction(&Instruction::I32WrapI64);
                            }
                            self.emit_expr(index, func);
                            if !self.expr_produces_wasm_value_ctx(index) {
                                emit_zero(ValType::I32, func);
                            } else if index.wasm_ty == ValType::I64 {
                                func.instruction(&Instruction::I32WrapI64);
                            }
                            func.instruction(&Instruction::Call(hidx));
                            return;
                        }
                    }
                }
                let arr_save = self.expr_scratch_enter();
                func.instruction(&Instruction::I32Const(arr_save));
                self.emit_expr(array, func);
                if !self.expr_produces_wasm_value_ctx(array) {
                    emit_zero(ValType::I32, func);
                } else if array.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                // w66b：数据基址（普通数组 +4；视图 +4 存共享数据指针）。
                func.instruction(&Instruction::I32Const(arr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Const(i32::MIN));
                func.instruction(&Instruction::I32And);
                func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                func.instruction(&Instruction::I32Const(arr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Load(MemArg { offset: 4, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::Else);
                func.instruction(&Instruction::I32Const(arr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Const(4));
                func.instruction(&Instruction::I32Add);
                func.instruction(&Instruction::End);
                self.emit_expr(index, func);
                if !self.expr_produces_wasm_value_ctx(index) {
                    emit_zero(ValType::I32, func);
                } else if index.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                let elem_size = wasm_ty_bytes(expr.wasm_ty) as i32;
                func.instruction(&Instruction::I32Const(elem_size));
                func.instruction(&Instruction::I32Mul);
                func.instruction(&Instruction::I32Add);
                emit_load(expr.wasm_ty, func);
                self.expr_scratch_exit();
            }

            CHIRExprKind::TupleNew { elements } => {
                let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
                let elem_count = elements.len();
                let total_size = (elem_count * 8) as i32;
                // 按嵌套深度取独立暂存槽：元素可能是嵌套元组/数组字面量
                let tuple_save = self.expr_scratch_enter();
                func.instruction(&Instruction::I32Const(tuple_save));
                func.instruction(&Instruction::I32Const(total_size));
                func.instruction(&Instruction::Call(alloc_idx));
                func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                for (i, elem) in elements.iter().enumerate() {
                    func.instruction(&Instruction::I32Const(tuple_save));
                    func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                    func.instruction(&Instruction::I32Const((i * 8) as i32));
                    func.instruction(&Instruction::I32Add);
                    self.emit_expr(elem, func);
                    // Store as 8-byte slot (TupleGet 固定以 8 字节步长读取)
                    match elem.wasm_ty {
                        ValType::I32 => {
                            func.instruction(&Instruction::I64ExtendI32S);
                            func.instruction(&Instruction::I64Store(MemArg { offset: 0, align: 3, memory_index: 0 }));
                        }
                        ValType::F32 => {
                            // Float32 元素按 4 字节存入槽首（读侧 F32Load 取同一地址）
                            func.instruction(&Instruction::F32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                        }
                        ValType::F64 => {
                            func.instruction(&Instruction::F64Store(MemArg { offset: 0, align: 3, memory_index: 0 }));
                        }
                        _ => {
                            func.instruction(&Instruction::I64Store(MemArg { offset: 0, align: 3, memory_index: 0 }));
                        }
                    }
                }
                func.instruction(&Instruction::I32Const(tuple_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                self.expr_scratch_exit();
            }

            CHIRExprKind::TupleGet { tuple, index } => {
                self.emit_expr(tuple, func);
                if !self.expr_produces_wasm_value_ctx(tuple) {
                    emit_zero(ValType::I32, func);
                } else if tuple.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                func.instruction(&Instruction::I32Const((*index * 8) as i32));
                func.instruction(&Instruction::I32Add);
                emit_load(expr.wasm_ty, func);
            }

            CHIRExprKind::Print { arg, newline, fd } => {
                // w58a：若已有未处理异常挂起（__exc_flag != 0），跳过本次输出。
                // 跨函数调用中抛出的异常会让表达式求值以默认值继续，但不应把该
                // 占位值打印出来（如 `println(risky(-1))`：risky 抛出后不打印）。
                let exc_idx = self.static_global_indices.get("__exc_flag").map(|&(i, _)| i).unwrap_or(2);
                if let Some(arg_expr) = arg {
                    // 若参数是 Nop（如未实现的字符串插值），跳过输出（但仍输出换行）
                    let is_nop = matches!(&arg_expr.kind, CHIRExprKind::Nop);
                    if is_nop {
                        if *newline {
                            if let Some(&idx) = self.func_indices.get(RT_PRINTLN_EMPTY) {
                                func.instruction(&Instruction::Call(idx));
                            }
                        }
                    } else if self.expr_produces_wasm_value_ctx(arg_expr) {
                        // w58a：先求值参数（跨函数调用可能置位异常标志并返回占位值），
                        // 暂存到 scratch 内存槽；再以「无挂起异常」为条件从槽中取回并
                        // 输出——异常挂起时整段跳过（不打印占位值）。
                        // 注意：参数值必须在 if 块内部取回（块自包含），不能依赖跨越
                        // if 边界的栈上值（wasm 块必须栈平衡）。
                        let slot = self.expr_scratch_enter();
                        func.instruction(&Instruction::I32Const(slot));
                        self.emit_expr(arg_expr, func);
                        emit_store(arg_expr.wasm_ty, func);
                        func.instruction(&Instruction::GlobalGet(exc_idx));
                        func.instruction(&Instruction::I32Eqz);
                        func.instruction(&Instruction::If(BlockType::Empty));
                        func.instruction(&Instruction::I32Const(slot));
                        emit_load(arg_expr.wasm_ty, func);
                        // 根据参数类型选择运行时助手函数
                        let rt_name = match (&arg_expr.ty, arg_expr.wasm_ty) {
                            (Type::Bool, _) => {
                                if *newline { RT_PRINTLN_BOOL } else { RT_PRINT_BOOL }
                            }
                            (Type::String, _) => {
                                // w59b：fd=2（eprint/eprintln）走 stderr 助手。
                                if *fd == 2 {
                                    if *newline { RT_EPRINTLN_STR } else { RT_EPRINT_STR }
                                } else if *newline { RT_PRINTLN_STR } else { RT_PRINT_STR }
                            }
                            // w54c: 无符号窄整型按零扩展打印（cjc：UInt32.Max = 4294967295）
                            (Type::UInt8, _) | (Type::UInt16, _) | (Type::UInt32, _) => {
                                func.instruction(&Instruction::I64ExtendI32U);
                                if *newline { RT_PRINTLN_I64 } else { RT_PRINT_I64 }
                            }
                            // w54c: UInt64/UIntNative 按无符号打印（cjc：18446744073709551615）
                            (Type::UInt64, _) | (Type::UIntNative, _) => {
                                if let Some(&idx) = self.func_indices.get(RT_U64_TO_STR) {
                                    func.instruction(&Instruction::Call(idx));
                                    if *newline { RT_PRINTLN_STR } else { RT_PRINT_STR }
                                } else if *newline {
                                    RT_PRINTLN_I64
                                } else {
                                    RT_PRINT_I64
                                }
                            }
                            (_, ValType::I64) => {
                                // w76c（D9）：fd=2（异常栈/ eprintln）整型须写 stderr：
                                // 先转字符串再走 __rt_eprint*_str。
                                if *fd == 2 {
                                    if let Some(&sidx) = self.func_indices.get(RT_I64_TO_STR) {
                                        func.instruction(&Instruction::Call(sidx));
                                    }
                                    if *newline { RT_EPRINTLN_STR } else { RT_EPRINT_STR }
                                } else if *newline { RT_PRINTLN_I64 } else { RT_PRINT_I64 }
                            }
                            (_, ValType::F64) => {
                                // Float64：转换为 cjc 风格的定点字符串（6 位小数）后按字符串输出
                                if let Some(&idx) = self.func_indices.get(RT_F64_TO_STR) {
                                    func.instruction(&Instruction::Call(idx));
                                    if *newline { RT_PRINTLN_STR } else { RT_PRINT_STR }
                                } else {
                                    // 运行时助手缺失时退化为整数（截断取整）
                                    func.instruction(&Instruction::I64TruncF64S);
                                    if *newline { RT_PRINTLN_I64 } else { RT_PRINT_I64 }
                                }
                            }
                            (_, ValType::F32) => {
                                // Float32：先提升到 f64，再转换为定点字符串
                                func.instruction(&Instruction::F64PromoteF32);
                                if let Some(&idx) = self.func_indices.get(RT_F64_TO_STR) {
                                    func.instruction(&Instruction::Call(idx));
                                    if *newline { RT_PRINTLN_STR } else { RT_PRINT_STR }
                                } else {
                                    func.instruction(&Instruction::I64TruncF64S);
                                    if *newline { RT_PRINTLN_I64 } else { RT_PRINT_I64 }
                                }
                            }
                            _ => {
                                // I32 整型：扩展到 I64 后使用 i64 版本
                                func.instruction(&Instruction::I64ExtendI32S);
                                // w76c（D9）：fd=2 走 stderr（先转字符串）。
                                if *fd == 2 {
                                    if let Some(&sidx) = self.func_indices.get(RT_I64_TO_STR) {
                                        func.instruction(&Instruction::Call(sidx));
                                    }
                                    if *newline { RT_EPRINTLN_STR } else { RT_EPRINT_STR }
                                } else if *newline { RT_PRINTLN_I64 } else { RT_PRINT_I64 }
                            }
                        };
                        if let Some(&idx) = self.func_indices.get(rt_name) {
                            func.instruction(&Instruction::Call(idx));
                        }
                        func.instruction(&Instruction::End);
                        self.expr_scratch_exit();
                    } else {
                        // 参数不产生栈值（Unit）：仅求值其副作用，不输出。
                        self.emit_expr(arg_expr, func);
                    }
                } else if *newline {
                    // 空 println：仅输出换行符
                    if let Some(&idx) = self.func_indices.get(RT_PRINTLN_EMPTY) {
                        func.instruction(&Instruction::Call(idx));
                    }
                }
                // Print 是 Unit 类型，不产生 WASM 栈值
            }

            CHIRExprKind::MathUnary { op, arg } => {
                self.emit_expr(arg, func);
                match op.as_str() {
                    "sqrt" => { func.instruction(&Instruction::F64Sqrt); }
                    "floor" => { func.instruction(&Instruction::F64Floor); }
                    "ceil" => { func.instruction(&Instruction::F64Ceil); }
                    "trunc" => { func.instruction(&Instruction::F64Trunc); }
                    "nearest" => { func.instruction(&Instruction::F64Nearest); }
                    // w54c: cjc 的 round 为银行家舍入（half-to-even），与 f64.nearest 等价
                    "round" => { func.instruction(&Instruction::F64Nearest); }
                    "abs" => { func.instruction(&Instruction::F64Abs); }
                    "sin" | "cos" | "tan" | "exp" | "log" => {
                        let idx = self.func_indices[op.as_str()];
                        func.instruction(&Instruction::Call(idx));
                    }
                    _ => {}
                }
            }
            CHIRExprKind::MathBinary { op, left, right } => {
                match op.as_str() {
                    "pow" => {
                        let idx = self.func_indices["pow"];
                        self.emit_expr(left, func);
                        self.emit_expr(right, func);
                        func.instruction(&Instruction::Call(idx));
                    }
                    // w85b（D10）：atan2(y, x) —— 运行时助手做象限选择 + 反正切。
                    "atan2" => {
                        let idx = self.func_indices[RT_MATH_ATAN2];
                        self.emit_expr(left, func);
                        self.emit_expr(right, func);
                        func.instruction(&Instruction::Call(idx));
                    }
                    _ => {
                        self.emit_expr(left, func);
                        self.emit_expr(right, func);
                        func.instruction(&Instruction::F64Add);
                    }
                }
            }

            CHIRExprKind::BuiltinAbs { val, tmp_local } => {
                // abs(x): local.set tmp; if (tmp < 0) { -tmp } else { tmp }
                self.emit_expr(val, func);
                func.instruction(&Instruction::LocalSet(*tmp_local));
                func.instruction(&Instruction::LocalGet(*tmp_local));
                func.instruction(&Instruction::I64Const(0));
                func.instruction(&Instruction::I64LtS);
                func.instruction(&Instruction::If(BlockType::Result(ValType::I64)));
                func.instruction(&Instruction::I64Const(0));
                func.instruction(&Instruction::LocalGet(*tmp_local));
                func.instruction(&Instruction::I64Sub);
                func.instruction(&Instruction::Else);
                func.instruction(&Instruction::LocalGet(*tmp_local));
                func.instruction(&Instruction::End);
            }
            CHIRExprKind::BuiltinCompareTo { left, right } => {
                // compareTo: if left < right { -1 } elif left > right { 1 } else { 0 }
                self.emit_expr(left, func);
                self.emit_expr(right, func);
                func.instruction(&Instruction::I64LtS);
                func.instruction(&Instruction::If(BlockType::Result(ValType::I64)));
                func.instruction(&Instruction::I64Const(-1));
                func.instruction(&Instruction::Else);
                self.emit_expr(left, func);
                self.emit_expr(right, func);
                func.instruction(&Instruction::I64GtS);
                func.instruction(&Instruction::If(BlockType::Result(ValType::I64)));
                func.instruction(&Instruction::I64Const(1));
                func.instruction(&Instruction::Else);
                func.instruction(&Instruction::I64Const(0));
                func.instruction(&Instruction::End);
                func.instruction(&Instruction::End);
            }
            CHIRExprKind::BuiltinStringIsEmpty { val } => {
                // isEmpty: load string length (at offset 0) == 0
                self.emit_expr(val, func);
                func.instruction(&Instruction::I32Load(Self::mem(0, 2)));
                func.instruction(&Instruction::I32Eqz);
            }

            CHIRExprKind::Store { ptr, value, offset, align } => {
                self.emit_expr(ptr, func);
                if !self.expr_produces_wasm_value_ctx(ptr) {
                    emit_zero(ValType::I32, func);
                } else if ptr.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                if *offset > 0 {
                    func.instruction(&Instruction::I32Const(*offset as i32));
                    func.instruction(&Instruction::I32Add);
                }
                self.emit_expr(value, func);
                if !self.expr_produces_wasm_value_ctx(value) {
                    emit_zero(value.wasm_ty, func);
                }
                match value.wasm_ty {
                    ValType::I64 => func.instruction(&Instruction::I64Store(MemArg { offset: 0, align: *align, memory_index: 0 })),
                    ValType::F64 => func.instruction(&Instruction::F64Store(MemArg { offset: 0, align: *align, memory_index: 0 })),
                    ValType::F32 => func.instruction(&Instruction::F32Store(MemArg { offset: 0, align: *align, memory_index: 0 })),
                    _ => func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: *align, memory_index: 0 })),
                };
            }

            CHIRExprKind::Load { ptr, offset, align } => {
                self.emit_expr(ptr, func);
                if !self.expr_produces_wasm_value_ctx(ptr) {
                    emit_zero(ValType::I32, func);
                } else if ptr.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                if *offset > 0 {
                    func.instruction(&Instruction::I32Const(*offset as i32));
                    func.instruction(&Instruction::I32Add);
                }
                match expr.wasm_ty {
                    ValType::I64 => func.instruction(&Instruction::I64Load(MemArg { offset: 0, align: *align, memory_index: 0 })),
                    ValType::F64 => func.instruction(&Instruction::F64Load(MemArg { offset: 0, align: *align, memory_index: 0 })),
                    ValType::F32 => func.instruction(&Instruction::F32Load(MemArg { offset: 0, align: *align, memory_index: 0 })),
                    _ => func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: *align, memory_index: 0 })),
                };
            }

            CHIRExprKind::Nop => {
                if !matches!(expr.ty, Type::Unit | Type::Nothing) {
                    emit_zero(expr.wasm_ty, func);
                }
            }
            CHIRExprKind::Unreachable => {
                func.instruction(&Instruction::Unreachable);
            }
            CHIRExprKind::StructNew { struct_name, fields } => {
                let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
                // 计算对象大小
                let obj_size = self.class_object_sizes.get(struct_name).copied()
                    .unwrap_or_else(|| {
                        self.struct_field_offsets.get(struct_name).map_or(16, |fs| {
                            fs.values().map(|(off, ty)| off + ty.size()).max().unwrap_or(0)
                        })
                    });
                let obj_size = std::cmp::max(obj_size, 8);
                // 按嵌套深度取独立暂存槽：字段初始化表达式可能是嵌套字面量构造，
                // 其求值不得覆盖本层对象的指针暂存。
                let ptr_save = self.expr_scratch_enter();
                // alloc → 暂存到临时槽
                func.instruction(&Instruction::I32Const(ptr_save));
                func.instruction(&Instruction::I32Const(obj_size as i32));
                func.instruction(&Instruction::Call(alloc_idx));
                func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                // w56b：无 init 的类经由 StructNew 构造时，同样写入运行期类型 id
                // （继承类对象头部 offset 0），供虚派发 / as-is 判型。
                if *self.class_has_vtable.get(struct_name).unwrap_or(&false) {
                    let tid = self.class_type_ids.get(struct_name).copied().unwrap_or(0) as i32;
                    func.instruction(&Instruction::I32Const(ptr_save));
                    func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                    func.instruction(&Instruction::I32Const(tid));
                    func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                }
                // 写入每个字段
                for (fname, fexpr) in fields {
                    let (field_offset, field_ty) = if let Some(info) = self.class_field_offsets.get(struct_name)
                        .and_then(|m| m.get(fname)) {
                        info.clone()
                    } else if let Some(info) = self.struct_field_offsets.get(struct_name)
                        .and_then(|m| m.get(fname)) {
                        info.clone()
                    } else {
                        (0, Type::Int64)
                    };
                    // ptr + offset
                    func.instruction(&Instruction::I32Const(ptr_save));
                    func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                    if field_offset > 0 {
                        func.instruction(&Instruction::I32Const(field_offset as i32));
                        func.instruction(&Instruction::I32Add);
                    }
                    self.emit_expr(fexpr, func);
                    let field_wasm = field_ty.to_wasm();
                    if fexpr.wasm_ty != field_wasm {
                        self.emit_cast(fexpr.wasm_ty, field_wasm, func);
                    }
                    emit_store_by_type(&field_ty, func);
                }
                // 将指针推入栈作为结果
                func.instruction(&Instruction::I32Const(ptr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                self.expr_scratch_exit();
            }

            CHIRExprKind::Match { subject, arms } => {
                self.emit_match(subject, arms, expr.wasm_ty, func);
            }

            CHIRExprKind::ArrayLiteral { elements } => {
                let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
                let elem_count = elements.len();
                // 元素槽宽必须与 ArrayGet/ArraySet 的读写步长一致：二者均以
                // wasm_ty_bytes(元素 wasm 类型) 为步长。此前硬编码 8 字节槽会让
                // 类/指针/Int32/Float32/嵌套数组等 4 字节元素按 8 字节写入、却按
                // 4 字节读出，导致索引错位（如 [N(0), N(1)] 的 a[1].v 得到 0）。
                // 元素类型取字面量表达式的推断/期望数组类型 Array(elem)。
                let elem_ast_ty = match &expr.ty {
                    Type::Array(e) => (**e).clone(),
                    _ => Type::Int64,
                };
                let elem_wasm = match &elem_ast_ty {
                    Type::Unit | Type::Nothing => ValType::I32,
                    t => t.to_wasm(),
                };
                let elem_size = wasm_ty_bytes(elem_wasm);
                let total_size = std::cmp::max(4 + elem_count as u32 * elem_size, 8);
                // 按嵌套深度取独立暂存槽：元素本身可能是嵌套字面量，
                // 其求值不得覆盖本层数组指针（否则后续元素写到错误基址）。
                let arr_ptr_save = self.expr_scratch_enter();
                // alloc → save ptr
                func.instruction(&Instruction::I32Const(arr_ptr_save));
                func.instruction(&Instruction::I32Const(total_size as i32));
                func.instruction(&Instruction::Call(alloc_idx));
                func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                // store length at offset 0
                func.instruction(&Instruction::I32Const(arr_ptr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Const(elem_count as i32));
                func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                // store each element at offset 4 + i * elem_size
                for (i, elem) in elements.iter().enumerate() {
                    func.instruction(&Instruction::I32Const(arr_ptr_save));
                    func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                    let elem_offset = 4 + i as u32 * elem_size;
                    func.instruction(&Instruction::I32Const(elem_offset as i32));
                    func.instruction(&Instruction::I32Add);
                    self.emit_expr(elem, func);
                    if !self.expr_produces_wasm_value_ctx(elem) {
                        emit_zero(elem_wasm, func);
                    } else if elem.wasm_ty != elem_wasm {
                        // 元素值按元素类型归一化（如 Int64 字面量 → Int32 槽）
                        self.emit_cast(elem.wasm_ty, elem_wasm, func);
                    }
                    emit_store(elem_wasm, func);
                }
                // push array pointer as result
                func.instruction(&Instruction::I32Const(arr_ptr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                self.expr_scratch_exit();
            }

            CHIRExprKind::FieldSet { object, field_offset, value } => {
                self.emit_expr(object, func);
                if object.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                if *field_offset > 0 {
                    func.instruction(&Instruction::I32Const(*field_offset as i32));
                    func.instruction(&Instruction::I32Add);
                }
                self.emit_expr(value, func);
                if !self.expr_produces_wasm_value_ctx(value) {
                    emit_zero(value.wasm_ty, func);
                }
                emit_store(value.wasm_ty, func);
                // FieldSet is Unit — no value produced
            }

            CHIRExprKind::ArraySet { array, index, value } => {
                // w31a：检查模式下数组写经越界检查助手（越界 → trap）。
                let chk_name = match value.wasm_ty {
                    ValType::I32 => Some(RT_CHK_ARR_SET_I32),
                    ValType::I64 => Some(RT_CHK_ARR_SET_I64),
                    ValType::F64 => Some(RT_CHK_ARR_SET_F64),
                    _ => None,
                };
                if self.checked {
                    if let Some(hname) = chk_name {
                        if let Some(&hidx) = self.func_indices.get(hname) {
                            self.emit_expr(array, func);
                            if !self.expr_produces_wasm_value_ctx(array) {
                                emit_zero(ValType::I32, func);
                            } else if array.wasm_ty == ValType::I64 {
                                func.instruction(&Instruction::I32WrapI64);
                            }
                            self.emit_expr(index, func);
                            if !self.expr_produces_wasm_value_ctx(index) {
                                emit_zero(ValType::I32, func);
                            } else if index.wasm_ty == ValType::I64 {
                                func.instruction(&Instruction::I32WrapI64);
                            }
                            self.emit_expr(value, func);
                            if !self.expr_produces_wasm_value_ctx(value) {
                                emit_zero(value.wasm_ty, func);
                            }
                            func.instruction(&Instruction::Call(hidx));
                            return;
                        }
                    }
                }
                let arr_save = self.expr_scratch_enter();
                func.instruction(&Instruction::I32Const(arr_save));
                self.emit_expr(array, func);
                if array.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                // w66b：数据基址（普通数组 +4；视图 +4 存共享数据指针）。
                func.instruction(&Instruction::I32Const(arr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Const(i32::MIN));
                func.instruction(&Instruction::I32And);
                func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                func.instruction(&Instruction::I32Const(arr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Load(MemArg { offset: 4, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::Else);
                func.instruction(&Instruction::I32Const(arr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Const(4));
                func.instruction(&Instruction::I32Add);
                func.instruction(&Instruction::End);
                self.emit_expr(index, func);
                if index.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                // w85a(D14)：写侧步长/宽度必须与读侧（ArrayGet 按数组静态元素类型
                // 取 wasm_ty_bytes(elem)）一致。此前按 value.wasm_ty 取步长，把 Int64
                // 值写入 Array<UInt8>/Array<Int32>（4 字节槽）时按 8 字节跨步，导致
                // `arr[i]=v` 越界清零相邻字节 / 中间索引丢写。目标数组静态类型为
                // Array(elem) 时以 elem 为准，否则（如内置辅助以 Int32 指针局部承载
                // 数组）回退 value 类型，保持既有行为。
                let elem_wasm = match &array.ty {
                    Type::Array(e) => match &**e {
                        Type::Unit | Type::Nothing => ValType::I32,
                        t => t.to_wasm(),
                    },
                    _ => value.wasm_ty,
                };
                let elem_size = wasm_ty_bytes(elem_wasm) as i32;
                func.instruction(&Instruction::I32Const(elem_size));
                func.instruction(&Instruction::I32Mul);
                func.instruction(&Instruction::I32Add);
                self.emit_expr(value, func);
                if !self.expr_produces_wasm_value_ctx(value) {
                    emit_zero(elem_wasm, func);
                } else if value.wasm_ty != elem_wasm {
                    self.emit_cast(value.wasm_ty, elem_wasm, func);
                }
                emit_store(elem_wasm, func);
                self.expr_scratch_exit();
                // ArraySet is Unit — no value produced
            }

            CHIRExprKind::ArrayNew { len, init: _ } => {
                let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
                const ARR_PTR_SAVE: i32 = 48;
                // alloc: 4 (length header) + len * 8
                func.instruction(&Instruction::I32Const(ARR_PTR_SAVE));
                self.emit_expr(len, func);
                if len.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                func.instruction(&Instruction::I32Const(8));
                func.instruction(&Instruction::I32Mul);
                func.instruction(&Instruction::I32Const(4));
                func.instruction(&Instruction::I32Add);
                func.instruction(&Instruction::Call(alloc_idx));
                func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                // store length at offset 0
                func.instruction(&Instruction::I32Const(ARR_PTR_SAVE));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                self.emit_expr(len, func);
                if len.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                // push array pointer
                func.instruction(&Instruction::I32Const(ARR_PTR_SAVE));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
            }

            // 未实现的表达式：推入零值占位
            _ => { emit_zero(expr.wasm_ty, func); }
        }
    }

    /// w76a（D1）：语句/void 上下文是否需要 Drop 表达式结果。
    ///
    /// `expr_kind_always_produces_value` 把 CallIndirect 列为“总是产生值”，但当其
    /// 静态类型为 Unit/Nothing（函数值形参无返回值，如 `(T) -> Unit`）时，
    /// call_indirect 的签名已被生成为无结果（见 collect/emit 的 `results`），
    /// 再 Drop 会得到 `type mismatch in drop, expected [any] but got []` —— 整模块
    /// 不可 validate。此处对 Unit 型 CallIndirect 不 Drop；其余 kind 维持既有判定。
    fn expr_result_needs_drop(&self, expr: &CHIRExpr) -> bool {
        if matches!(expr.ty, Type::Unit | Type::Nothing)
            && matches!(expr.kind, CHIRExprKind::CallIndirect { .. })
        {
            return false;
        }
        self.expr_produces_wasm_value_ctx(expr)
            || Self::expr_kind_always_produces_value(&expr.kind)
    }

    /// void 上下文表达式 emit：结果会被丢弃，If 始终用 Empty block type
    fn emit_expr_void(&self, expr: &CHIRExpr, func: &mut wasm_encoder::Function) {
        match &expr.kind {
            CHIRExprKind::If { cond, then_block, else_block } => {
                self.emit_expr(cond, func);
                if !self.expr_produces_wasm_value_ctx(cond) {
                    func.instruction(&Instruction::I32Const(0));
                } else if cond.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                // void 上下文：始终用 Empty，分支不得产出值
                func.instruction(&Instruction::If(BlockType::Empty));
                let prev_depth = self.loop_break_depth.get();
                if prev_depth > 0 { self.loop_break_depth.set(prev_depth + 1); }
                self.emit_block_void(then_block, func);
                if let Some(else_blk) = else_block {
                    func.instruction(&Instruction::Else);
                    self.emit_block_void(else_blk, func);
                }
                func.instruction(&Instruction::End);
                self.loop_break_depth.set(prev_depth);
            }
            CHIRExprKind::Block(block) => {
                self.emit_block_void(block, func);
            }
            CHIRExprKind::Match { subject, arms } => {
                // void 上下文的 match：emit subject store，然后 emit 每个 arm body 为 void
                // 简化处理：emit_expr 产生值后 Drop
                self.emit_expr(expr, func);
                func.instruction(&Instruction::Drop);
            }
            _ => {
                self.emit_expr(expr, func);
                // expr_produces_wasm_value_ctx 对 Unit 类型返回 false，
                // 但某些表达式（Binary、Match 等）总是产生 WASM 值
                if self.expr_result_needs_drop(expr) {
                    func.instruction(&Instruction::Drop);
                }
            }
        }
    }

    /// void 上下文语句 emit：所有表达式结果都被丢弃
    fn emit_stmt_void(&self, stmt: &CHIRStmt, func: &mut wasm_encoder::Function) {
        match stmt {
            CHIRStmt::Expr(expr) => {
                self.emit_expr_void(expr, func);
            }
            _ => {
                self.emit_stmt(stmt, func);
            }
        }
    }

    // ─── 语句 ──────────────────────────────────────────────────────────────

    fn emit_stmt(&self, stmt: &CHIRStmt, func: &mut wasm_encoder::Function) {
        match stmt {
            CHIRStmt::Let { local_idx, value } => {
                self.emit_expr(value, func);
                let produces = self.expr_produces_wasm_value_ctx(value);
                let val_ty = if !produces {
                    let local_ty = self.current_local_types.borrow().get(local_idx).copied()
                        .unwrap_or(value.wasm_ty);
                    emit_zero(local_ty, func);
                    local_ty
                } else {
                    value.wasm_ty
                };
                let local_ty_opt = self.current_local_types.borrow().get(local_idx).copied();
                if let Some(local_ty) = local_ty_opt {
                    if val_ty != local_ty {
                        self.emit_cast(val_ty, local_ty, func);
                    }
                }
                func.instruction(&Instruction::LocalSet(*local_idx));
            }

            CHIRStmt::Assign { target, value } => {
                self.emit_assign(target, value, func);
            }

            CHIRStmt::Expr(expr) => {
                self.emit_expr(expr, func);
                if self.expr_result_needs_drop(expr) {
                    func.instruction(&Instruction::Drop);
                }
            }

            CHIRStmt::Return(expr_opt) => {
                if let Some(expr) = expr_opt {
                    self.emit_expr(expr, func);
                } else if let Some(ret_ty) = self.current_return_ty.get() {
                    // w166a：非 void 函数中的裸 `return`（如 spawn 体内 `return`）
                    // 须补零值，否则 Return 指令栈类型不匹配（非法 wasm）。
                    emit_zero(ret_ty, func);
                }
                if self.current_is_main.get() {
                    self.emit_out_flush_call(func);
                }
                self.emit_frame_pop(func);
                func.instruction(&Instruction::Return);
            }

            CHIRStmt::Break => {
                // 使用当前 break 深度：直接在 loop body 内为 1，每嵌套一层 if/block +1。
                // 不能把深度钳制到 2：match 分支体位于层层嵌套的 if 中，钳制会让
                // `break` 变成 br 到内层 loop（等价 continue），从而造成死循环。
                let depth = self.loop_break_depth.get();
                // 目标 block 常是带结果类型的 if 块（分支需要栈上值），补零满足校验。
                if depth >= 2 {
                    func.instruction(&Instruction::I32Const(0));
                }
                func.instruction(&Instruction::Br(if depth > 0 { depth } else { 1 }));
            }
            CHIRStmt::Continue => {
                // continue 目标是 loop 标签，比 break 的 block 标签浅 1 级
                let depth = self.loop_break_depth.get();
                func.instruction(&Instruction::Br(if depth > 1 { depth - 1 } else { 0 }));
            }

            CHIRStmt::While { cond, body } => {
                // block { loop { break_if(!cond); body; br 0 } }
                // break 直接在 loop body 内时深度为 1（退出 block）
                let prev_depth = self.loop_break_depth.get();
                self.loop_break_depth.set(1);
                func.instruction(&Instruction::Block(BlockType::Empty));
                func.instruction(&Instruction::Loop(BlockType::Empty));
                self.emit_expr(cond, func);
                // 条件可能是 void（Unit Call），需补零值（false）避免 i32.eqz 空栈错误
                if !self.expr_produces_wasm_value_ctx(cond) {
                    func.instruction(&Instruction::I32Const(0));
                } else if cond.wasm_ty == ValType::I64 {
                    // 条件可能是 I64，需先截断到 I32，再用 I32Eqz 实现 `!cond`
                    func.instruction(&Instruction::I32WrapI64);
                }
                func.instruction(&Instruction::I32Eqz);
                func.instruction(&Instruction::BrIf(1));
                self.emit_block_void(body, func);
                func.instruction(&Instruction::Br(0));
                func.instruction(&Instruction::End); // loop
                func.instruction(&Instruction::End); // block
                self.loop_break_depth.set(prev_depth);
            }

            CHIRStmt::Loop { body } => {
                let prev_depth = self.loop_break_depth.get();
                self.loop_break_depth.set(1);
                func.instruction(&Instruction::Block(BlockType::Empty));
                func.instruction(&Instruction::Loop(BlockType::Empty));
                self.emit_block_void(body, func);
                func.instruction(&Instruction::Br(0));
                func.instruction(&Instruction::End); // loop
                func.instruction(&Instruction::End); // block
                self.loop_break_depth.set(prev_depth);
            }
        }
    }

    fn emit_assign(&self, target: &CHIRLValue, value: &CHIRExpr, func: &mut wasm_encoder::Function) {
        match target {
            CHIRLValue::Local(idx) => {
                self.emit_expr(value, func);
                let val_ty = if !self.expr_produces_wasm_value_ctx(value) {
                    let local_ty = self.current_local_types.borrow().get(idx).copied()
                        .unwrap_or(value.wasm_ty);
                    emit_zero(local_ty, func);
                    local_ty
                } else {
                    value.wasm_ty
                };
                if let Some(&local_ty) = self.current_local_types.borrow().get(idx) {
                    if val_ty != local_ty {
                        self.emit_cast(val_ty, local_ty, func);
                    }
                }
                func.instruction(&Instruction::LocalSet(*idx));
            }
            CHIRLValue::Field { object, offset } => {
                self.emit_expr(object, func);
                if !self.expr_produces_wasm_value_ctx(object) {
                    emit_zero(ValType::I32, func);
                } else if object.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                func.instruction(&Instruction::I32Const(*offset as i32));
                func.instruction(&Instruction::I32Add);
                self.emit_expr(value, func);
                if !self.expr_produces_wasm_value_ctx(value) {
                    emit_zero(value.wasm_ty, func);
                }
                emit_store(value.wasm_ty, func);
            }
            CHIRLValue::Global(name) => {
                // w56a：静态字段写 → 模块级 wasm 全局槽。
                let val_ty = value.wasm_ty;
                self.emit_expr(value, func);
                if !self.expr_produces_wasm_value_ctx(value) {
                    emit_zero(val_ty, func);
                }
                if let Some(&(idx, gty)) = self.static_global_indices.get(name) {
                    if val_ty != gty {
                        self.emit_cast(val_ty, gty, func);
                    }
                    func.instruction(&Instruction::GlobalSet(idx));
                } else if self.expr_produces_wasm_value_ctx(value) {
                    func.instruction(&Instruction::Drop);
                }
            }
            CHIRLValue::Index { array, index } => {
                // w66b：视图切片写入需按 len 最高位选择数据基址（+4 内联 / +4 指针）。
                let lv_arr_save = self.expr_scratch_enter();
                func.instruction(&Instruction::I32Const(lv_arr_save));
                self.emit_expr(array, func);
                if !self.expr_produces_wasm_value_ctx(array) {
                    emit_zero(ValType::I32, func);
                } else if array.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Const(lv_arr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Const(i32::MIN));
                func.instruction(&Instruction::I32And);
                func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                func.instruction(&Instruction::I32Const(lv_arr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Load(MemArg { offset: 4, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::Else);
                func.instruction(&Instruction::I32Const(lv_arr_save));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Const(4));
                func.instruction(&Instruction::I32Add);
                func.instruction(&Instruction::End);
                self.emit_expr(index, func);
                if !self.expr_produces_wasm_value_ctx(index) {
                    emit_zero(ValType::I32, func);
                } else if index.wasm_ty == ValType::I64 {
                    func.instruction(&Instruction::I32WrapI64);
                }
                // w85a(D14)：写侧步长/宽度必须与读侧（ArrayGet 按数组静态元素类型
                // 取 wasm_ty_bytes(elem)）一致。此前按 value.wasm_ty 取步长，把 Int64
                // 值写入 Array<UInt8>/Array<Int32>（4 字节槽）时按 8 字节跨步，导致
                // `arr[i]=v` 越界清零相邻字节 / 中间索引丢写。目标数组静态类型为
                // Array(elem) 时以 elem 为准，否则（如内置辅助以 Int32 指针局部承载
                // 数组）回退 value 类型，保持既有行为。
                let elem_wasm = match &array.ty {
                    Type::Array(e) => match &**e {
                        Type::Unit | Type::Nothing => ValType::I32,
                        t => t.to_wasm(),
                    },
                    _ => value.wasm_ty,
                };
                let elem_size = wasm_ty_bytes(elem_wasm) as i32;
                func.instruction(&Instruction::I32Const(elem_size));
                func.instruction(&Instruction::I32Mul);
                func.instruction(&Instruction::I32Add);
                self.emit_expr(value, func);
                if !self.expr_produces_wasm_value_ctx(value) {
                    emit_zero(elem_wasm, func);
                } else if value.wasm_ty != elem_wasm {
                    self.emit_cast(value.wasm_ty, elem_wasm, func);
                }
                emit_store(elem_wasm, func);
                self.expr_scratch_exit();
            }
            CHIRLValue::Slice { array, start, end } => {
                // 切片赋值：值为数组/Slice 时按元素拷贝；标量时仅求值（填充语义暂略）
                if matches!(value.ty, Type::Array(_) | Type::Slice(_)) {
                    // dest = array + 4 + start * 8
                    self.emit_expr(array, func);
                    if array.wasm_ty == ValType::I64 {
                        func.instruction(&Instruction::I32WrapI64);
                    }
                    func.instruction(&Instruction::I32Const(4));
                    func.instruction(&Instruction::I32Add);
                    self.emit_expr(start, func);
                    if start.wasm_ty == ValType::I64 {
                        func.instruction(&Instruction::I32WrapI64);
                    }
                    func.instruction(&Instruction::I32Const(8));
                    func.instruction(&Instruction::I32Mul);
                    func.instruction(&Instruction::I32Add);
                    // src = value + 4（跳过长度字段）
                    self.emit_expr(value, func);
                    if value.wasm_ty == ValType::I64 {
                        func.instruction(&Instruction::I32WrapI64);
                    }
                    func.instruction(&Instruction::I32Const(4));
                    func.instruction(&Instruction::I32Add);
                    // len = (end - start) * 8
                    self.emit_expr(end, func);
                    if end.wasm_ty == ValType::I64 {
                        func.instruction(&Instruction::I32WrapI64);
                    }
                    self.emit_expr(start, func);
                    if start.wasm_ty == ValType::I64 {
                        func.instruction(&Instruction::I32WrapI64);
                    }
                    func.instruction(&Instruction::I32Sub);
                    func.instruction(&Instruction::I32Const(8));
                    func.instruction(&Instruction::I32Mul);
                    func.instruction(&Instruction::MemoryCopy {
                        src_mem: 0,
                        dst_mem: 0,
                    });
                } else {
                    self.emit_expr(value, func);
                    if self.expr_produces_wasm_value_ctx(value) {
                        func.instruction(&Instruction::Drop);
                    }
                }
            }
        }
    }

    // ─── Match ──────────────────────────────────────────────────────────────

    /// 在正确的 break 深度下 emit 一个 match 分支体。
    ///
    /// match 的 if-else 链是逐层嵌套的：第 i 个 arm 的条件位于 i 层外层 else 内，
    /// 其 body 若带自身 if 则再深一层（i+1）。`break`/`continue` 依赖
    /// `loop_break_depth` 计算 br 目标，因此必须按 arm 序号和是否有自身 if 精确设置。
    fn emit_match_arm_body(
        &self,
        body: &CHIRBlock,
        result_ty: ValType,
        base_depth: u32,
        arm_index: usize,
        has_own_if: bool,
        func: &mut wasm_encoder::Function,
    ) {
        let prev = self.loop_break_depth.get();
        if base_depth > 0 {
            let extra = arm_index as u32 + if has_own_if { 1 } else { 0 };
            self.loop_break_depth.set(base_depth + extra);
        }
        self.emit_block_with_ty(body, result_ty, func);
        self.loop_break_depth.set(prev);
    }

    fn emit_match(
        &self,
        subject: &CHIRExpr,
        arms: &[crate::chir::CHIRMatchArm],
        result_ty: ValType,
        func: &mut wasm_encoder::Function,
    ) {
        use crate::chir::{CHIRPattern, CHIRLiteral};

        // 暂存 subject 到 mem[60] (IO buffer 保留区)
        const MATCH_SAVE: i32 = 60;
        func.instruction(&Instruction::I32Const(MATCH_SAVE));
        self.emit_expr(subject, func);
        // w166a：无主体 match（`match { case ... }`）的 subject 是空 Unit 块，
        // emit_expr 不产值；此处若不补零，随后的 i32.store 只有地址一个操作数，
        // 生成「expected i32 but nothing on stack」的非法 wasm（happens_before
        // 测试簇全部踩中）。按 subject 的 wasm 宽度补零，保持栈平衡。
        if !self.expr_produces_wasm_value_ctx(subject) {
            emit_zero(subject.wasm_ty, func);
        }
        match subject.wasm_ty {
            ValType::I64 => func.instruction(&Instruction::I64Store(MemArg { offset: 0, align: 3, memory_index: 0 })),
            // w148a：浮点选择子按各自宽度存槽（此前 F32/F64 落 I32Store，
            // 生成非法 wasm）。
            ValType::F32 => func.instruction(&Instruction::F32Store(MemArg { offset: 0, align: 2, memory_index: 0 })),
            ValType::F64 => func.instruction(&Instruction::F64Store(MemArg { offset: 0, align: 3, memory_index: 0 })),
            _ => func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 })),
        };

        // 生成 if-else 链
        let has_result = result_ty != ValType::I32 || !arms.is_empty();
        let block_ty = if has_result {
            BlockType::Result(result_ty)
        } else {
            BlockType::Empty
        };

        // 生成 if-else 链
        let arm_count = arms.len();
        // match 入口处的 break 深度。每个 arm 的 body 位于「i 个外层 else + 自身 if」
        // 中（无自身 if 的 arm 为 i 个），因此每个 arm 的 break 深度必须按 arm 序号
        // 单独设置；对整个 match 统一 +1 会让靠后的 arm 得到过浅的深度。
        let match_base_depth = self.loop_break_depth.get();
        for (i, arm) in arms.iter().enumerate() {
            let is_last = i == arm_count - 1;
            match &arm.pattern {
                CHIRPattern::Wildcard | CHIRPattern::Binding(_) => {
                    if let CHIRPattern::Binding(local_idx) = &arm.pattern {
                        func.instruction(&Instruction::I32Const(MATCH_SAVE));
                        let loaded_ty = match subject.wasm_ty {
                            ValType::I64 => { func.instruction(&Instruction::I64Load(MemArg { offset: 0, align: 3, memory_index: 0 })); ValType::I64 }
                            // w148a：浮点选择子的通配/绑定臂按宽度取回。
                            ValType::F32 => { func.instruction(&Instruction::F32Load(MemArg { offset: 0, align: 2, memory_index: 0 })); ValType::F32 }
                            ValType::F64 => { func.instruction(&Instruction::F64Load(MemArg { offset: 0, align: 3, memory_index: 0 })); ValType::F64 }
                            _ => { func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 })); ValType::I32 }
                        };
                        if let Some(&local_ty) = self.current_local_types.borrow().get(local_idx) {
                            if loaded_ty != local_ty {
                                self.emit_cast(loaded_ty, local_ty, func);
                            }
                        }
                        func.instruction(&Instruction::LocalSet(*local_idx));
                    }
                    if let Some(guard_expr) = &arm.guard {
                        self.emit_expr(guard_expr, func);
                        if !self.expr_produces_wasm_value_ctx(guard_expr) {
                            func.instruction(&Instruction::I32Const(0));
                        } else if guard_expr.wasm_ty == ValType::I64 {
                            func.instruction(&Instruction::I32WrapI64);
                        }
                        func.instruction(&Instruction::If(block_ty));
                        self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, true, func);
                        func.instruction(&Instruction::Else);
                        if is_last {
                            emit_zero(result_ty, func);
                        }
                    } else {
                        // Wildcard with no guard: always matches, emit body and stop
                        self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, false, func);
                        // Close all if-blocks opened by previous arms
                        for prev_arm in arms[..i].iter() {
                            let needs_end = match &prev_arm.pattern {
                                CHIRPattern::Wildcard => prev_arm.guard.is_some(),
                                CHIRPattern::Binding(_) => prev_arm.guard.is_some(),
                                CHIRPattern::Struct { fields } => {
                                    use crate::chir::StructPatternField;
                                    let has_lit = fields.iter().any(|f| matches!(f,
                                        StructPatternField::Literal { .. } | StructPatternField::NestedLiteral { .. }
                                    ));
                                    has_lit || prev_arm.guard.is_some()
                                }
                                _ => true,
                            };
                            if needs_end {
                                func.instruction(&Instruction::End);
                            }
                        }
                        return; // no subsequent arms can match
                    }
                }
                CHIRPattern::Literal(lit) => {
                    // subject == literal ?
                    func.instruction(&Instruction::I32Const(MATCH_SAVE));
                    if let CHIRLiteral::String(s) = lit {
                        // w71b(D9)：String 常量模式按内容比较（此前落入 I32Const(0) 恒不匹配）。
                        // subject 为 String 指针 `[len][bytes]`，与 intern 后的字面量地址
                        // 一起交给 __checked_str_eq 做逐字节比较。
                        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                        let addr = self.string_addresses.get(s).copied().unwrap_or(0);
                        func.instruction(&Instruction::I32Const(addr as i32));
                        if let Some(&eq_idx) = self.func_indices.get("__checked_str_eq") {
                            func.instruction(&Instruction::Call(eq_idx));
                        } else {
                            func.instruction(&Instruction::I32Eq);
                        }
                    } else {
                    match subject.wasm_ty {
                        ValType::I64 => {
                            func.instruction(&Instruction::I64Load(MemArg { offset: 0, align: 3, memory_index: 0 }));
                            match lit {
                                CHIRLiteral::Integer(n) => func.instruction(&Instruction::I64Const(*n)),
                                CHIRLiteral::Bool(b) => func.instruction(&Instruction::I64Const(if *b { 1 } else { 0 })),
                                _ => func.instruction(&Instruction::I64Const(0)),
                            };
                            func.instruction(&Instruction::I64Eq);
                        }
                        // w148a：浮点选择子的常量模式按 F32/F64 比较。
                        ValType::F32 => {
                            func.instruction(&Instruction::F32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                            match lit {
                                CHIRLiteral::Float(f) => func.instruction(&Instruction::F32Const(*f as f32)),
                                _ => func.instruction(&Instruction::F32Const(0.0)),
                            };
                            func.instruction(&Instruction::F32Eq);
                        }
                        ValType::F64 => {
                            func.instruction(&Instruction::F64Load(MemArg { offset: 0, align: 3, memory_index: 0 }));
                            match lit {
                                CHIRLiteral::Float(f) => func.instruction(&Instruction::F64Const(*f)),
                                _ => func.instruction(&Instruction::F64Const(0.0)),
                            };
                            func.instruction(&Instruction::F64Eq);
                        }
                        _ => {
                            func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                            match lit {
                                CHIRLiteral::Integer(n) => func.instruction(&Instruction::I32Const(*n as i32)),
                                CHIRLiteral::Bool(b) => func.instruction(&Instruction::I32Const(if *b { 1 } else { 0 })),
                                _ => func.instruction(&Instruction::I32Const(0)),
                            };
                            func.instruction(&Instruction::I32Eq);
                        }
                    };
                    }
                    // w97b(NFB2)：字面量臂此前从不发射 arm.guard——`case 0 | 2 where cond`
                    // 恒走命中分支。字面量命中后短路求值守卫（仅命中时求值，与枚举
                    // 变体/类型测试臂一致），结果与命中条件按逻辑与合并。
                    if let Some(guard_expr) = &arm.guard {
                        func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                        self.emit_guard_cond(guard_expr, func);
                        func.instruction(&Instruction::Else);
                        func.instruction(&Instruction::I32Const(0));
                        func.instruction(&Instruction::End);
                    }
                    func.instruction(&Instruction::If(block_ty));
                    self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, true, func);
                    func.instruction(&Instruction::Else);
                    if is_last {
                        emit_zero(result_ty, func);
                    }
                }
                CHIRPattern::Variant { discriminant, payload_binds, enum_has_payload, nested_checks, payload_lit_checks } => {
                    // v65：外层 tag 判别 → then 分支内再做内层 tag 判别/载荷绑定/守卫，
                    // 整条判定链产出一个 i32 条件供最终 if 使用（失败落到后续分支）。
                    if *enum_has_payload {
                        // 枚举含关联值：subject 是指针，discriminant 在 offset 0
                        func.instruction(&Instruction::I32Const(MATCH_SAVE));
                        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                    } else {
                        // 简单枚举：subject 直接是 discriminant
                        func.instruction(&Instruction::I32Const(MATCH_SAVE));
                        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                    }
                    func.instruction(&Instruction::I32Const(*discriminant));
                    func.instruction(&Instruction::I32Eq);
                    // 外层命中后才允许走指针链/读载荷，避免在错配 tag 上解引用垃圾指针。
                    func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                    self.emit_variant_inner_cond(nested_checks, payload_binds, payload_lit_checks, arm.guard.as_ref(), 0, func);
                    func.instruction(&Instruction::Else);
                    func.instruction(&Instruction::I32Const(0));
                    func.instruction(&Instruction::End);
                    func.instruction(&Instruction::If(block_ty));
                    self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, true, func);
                    func.instruction(&Instruction::Else);
                    if is_last {
                        emit_zero(result_ty, func);
                    }
                }
                CHIRPattern::TypeTest { binding, binding_wasm_ty, test } => {
                    // v65（D3）：subject 为 Any 盒 `[tag@0][payload@4]`。
                    // w67b（D4）：subject 亦可直接是类/接口对象指针（subject_is_box=false）。
                    // 先无条件绑定（Any 盒读盒内载荷 / 直接类取对象指针），再按
                    // tag/RTTI 判别并叠加守卫。
                    let subject_is_box = match test {
                        crate::chir::CHIRAnyTest::Tag(_) => true,
                        crate::chir::CHIRAnyTest::Class { subject_is_box, .. } => *subject_is_box,
                        crate::chir::CHIRAnyTest::Enum { subject_is_box, .. } => *subject_is_box,
                        crate::chir::CHIRAnyTest::IfaceKind { subject_is_box, .. } => *subject_is_box,
                    };
                    if let Some(local_idx) = binding {
                        func.instruction(&Instruction::I32Const(MATCH_SAVE));
                        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                        if subject_is_box {
                            func.instruction(&Instruction::I32Const(4));
                            func.instruction(&Instruction::I32Add);
                            emit_load(*binding_wasm_ty, func);
                        } else if *binding_wasm_ty != ValType::I32 {
                            // 直接对象指针（I32）；目标局部类型不同则转换。
                            self.emit_cast(ValType::I32, *binding_wasm_ty, func);
                        }
                        func.instruction(&Instruction::LocalSet(*local_idx));
                    }
                    match test {
                        crate::chir::CHIRAnyTest::Tag(tag) => {
                            func.instruction(&Instruction::I32Const(MATCH_SAVE));
                            func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                            func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                            func.instruction(&Instruction::I32Const(*tag));
                            func.instruction(&Instruction::I32Eq);
                            if let Some(guard_expr) = &arm.guard {
                                // 仅在 tag 命中后求守卫（守卫可能解引用绑定值）。
                                func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                                self.emit_guard_cond(guard_expr, func);
                                func.instruction(&Instruction::Else);
                                func.instruction(&Instruction::I32Const(0));
                                func.instruction(&Instruction::End);
                            }
                        }
                        crate::chir::CHIRAnyTest::Class { accepted_ids, subject_is_box } => {
                            if *subject_is_box {
                                // box tag == ANY_TAG_OBJECT ?
                                func.instruction(&Instruction::I32Const(MATCH_SAVE));
                                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                func.instruction(&Instruction::I32Const(crate::chir::ANY_TAG_OBJECT));
                                func.instruction(&Instruction::I32Eq);
                                func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                                // 对象指针 = 盒载荷；RTTI tag 在 obj+0。
                                // accepted_ids 的或链：rtti tag == id（每次重读 rtti，避免额外局部）
                                if accepted_ids.is_empty() {
                                    func.instruction(&Instruction::I32Const(0));
                                } else {
                                    for (k, id) in accepted_ids.iter().enumerate() {
                                        func.instruction(&Instruction::I32Const(MATCH_SAVE));
                                        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                        func.instruction(&Instruction::I32Load(MemArg { offset: 4, align: 2, memory_index: 0 }));
                                        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                        func.instruction(&Instruction::I32Const(*id));
                                        func.instruction(&Instruction::I32Eq);
                                        if k > 0 { func.instruction(&Instruction::I32Or); }
                                    }
                                }
                                // 类匹配成功再求守卫（守卫可能解引用绑定对象）
                                if let Some(guard_expr) = &arm.guard {
                                    func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                                    self.emit_guard_cond(guard_expr, func);
                                    func.instruction(&Instruction::Else);
                                    func.instruction(&Instruction::I32Const(0));
                                    func.instruction(&Instruction::End);
                                }
                                func.instruction(&Instruction::Else);
                                func.instruction(&Instruction::I32Const(0));
                                func.instruction(&Instruction::End);
                            } else {
                                // w67b（D4）：选择子即对象指针；读 obj+0 的 type-id，
                                // 命中 ⇔ type-id ∈ 目标类型祖先链（accepted_ids）。
                                if accepted_ids.is_empty() {
                                    func.instruction(&Instruction::I32Const(0));
                                } else {
                                    for (k, id) in accepted_ids.iter().enumerate() {
                                        func.instruction(&Instruction::I32Const(MATCH_SAVE));
                                        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                        func.instruction(&Instruction::I32Const(*id));
                                        func.instruction(&Instruction::I32Eq);
                                        if k > 0 { func.instruction(&Instruction::I32Or); }
                                    }
                                }
                                if let Some(guard_expr) = &arm.guard {
                                    func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                                    self.emit_guard_cond(guard_expr, func);
                                    func.instruction(&Instruction::Else);
                                    func.instruction(&Instruction::I32Const(0));
                                    func.instruction(&Instruction::End);
                                }
                            }
                        }
                        // w108b：枚举类型模式判别（`case x: E`）。
                        crate::chir::CHIRAnyTest::Enum { span, has_payload, subject_is_box } => {
                            // base = 枚举值：Any 盒取载荷 @4；直接选择子取 MATCH_SAVE。
                            let emit_base = |f: &mut wasm_encoder::Function| {
                                f.instruction(&Instruction::I32Const(MATCH_SAVE));
                                f.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                if *subject_is_box {
                                    f.instruction(&Instruction::I32Const(4));
                                    f.instruction(&Instruction::I32Add);
                                    f.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                }
                            };
                            if *has_payload {
                                // 指针形态：base >= ENUM_DISC_LIMIT（排除内联判别值）
                                // 且 head@0 < span。
                                emit_base(func);
                                func.instruction(&Instruction::I32Const(
                                    crate::chir::lower_expr::ENUM_DISC_LIMIT as i32,
                                ));
                                func.instruction(&Instruction::I32GeS);
                                emit_base(func);
                                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                func.instruction(&Instruction::I32Const(*span as i32));
                                func.instruction(&Instruction::I32LtS);
                                func.instruction(&Instruction::I32And);
                            } else {
                                // 内联判别值形态：value < span。
                                emit_base(func);
                                func.instruction(&Instruction::I32Const(*span as i32));
                                func.instruction(&Instruction::I32LtS);
                            }
                            if let Some(guard_expr) = &arm.guard {
                                func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                                self.emit_guard_cond(guard_expr, func);
                                func.instruction(&Instruction::Else);
                                func.instruction(&Instruction::I32Const(0));
                                func.instruction(&Instruction::End);
                            }
                        }
                        // w158c：std 容器接口运行期判别。
                        // kind != 0 ? (kind & mask) != 0 : (base != 0 && rtti ∈ ids)
                        crate::chir::CHIRAnyTest::IfaceKind { mask, subject_is_box, rtti_ids } => {
                            let kind_idx = self.func_indices.get("__iface_kind").copied();
                            let emit_base = |f: &mut wasm_encoder::Function| {
                                f.instruction(&Instruction::I32Const(MATCH_SAVE));
                                f.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                if *subject_is_box {
                                    f.instruction(&Instruction::I32Const(4));
                                    f.instruction(&Instruction::I32Add);
                                    f.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                }
                            };
                            let emit_kind = |f: &mut wasm_encoder::Function| {
                                emit_base(f);
                                if let Some(idx) = kind_idx {
                                    f.instruction(&Instruction::Call(idx));
                                } else {
                                    f.instruction(&Instruction::I32Const(0));
                                }
                            };
                            let emit_inner = |f: &mut wasm_encoder::Function| {
                                emit_kind(f);
                                f.instruction(&Instruction::I32Const(0));
                                f.instruction(&Instruction::I32Ne);
                                f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                                emit_kind(f);
                                f.instruction(&Instruction::I32Const(*mask));
                                f.instruction(&Instruction::I32And);
                                f.instruction(&Instruction::I32Const(0));
                                f.instruction(&Instruction::I32Ne);
                                f.instruction(&Instruction::Else);
                                if rtti_ids.is_empty() {
                                    f.instruction(&Instruction::I32Const(0));
                                } else {
                                    emit_base(f);
                                    f.instruction(&Instruction::I32Const(0));
                                    f.instruction(&Instruction::I32Ne);
                                    for (k, id) in rtti_ids.iter().enumerate() {
                                        emit_base(f);
                                        f.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                        f.instruction(&Instruction::I32Const(*id));
                                        f.instruction(&Instruction::I32Eq);
                                        if k > 0 {
                                            f.instruction(&Instruction::I32Or);
                                        }
                                    }
                                    f.instruction(&Instruction::I32And);
                                }
                                f.instruction(&Instruction::End);
                            };
                            if *subject_is_box {
                                // box tag == ANY_TAG_OBJECT ?
                                func.instruction(&Instruction::I32Const(MATCH_SAVE));
                                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                func.instruction(&Instruction::I32Const(crate::chir::ANY_TAG_OBJECT));
                                func.instruction(&Instruction::I32Eq);
                                func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                                emit_inner(func);
                                func.instruction(&Instruction::Else);
                                func.instruction(&Instruction::I32Const(0));
                                func.instruction(&Instruction::End);
                            } else {
                                emit_inner(func);
                            }
                            if let Some(guard_expr) = &arm.guard {
                                func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                                self.emit_guard_cond(guard_expr, func);
                                func.instruction(&Instruction::Else);
                                func.instruction(&Instruction::I32Const(0));
                                func.instruction(&Instruction::End);
                            }
                        }
                    }
                    func.instruction(&Instruction::If(block_ty));
                    self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, true, func);
                    func.instruction(&Instruction::Else);
                    if is_last {
                        emit_zero(result_ty, func);
                    }
                }
                CHIRPattern::Tuple { elements } => {
                    use crate::chir::CHIRTuplePatElem;
                    let has_literal = elements.iter().any(|e| matches!(e,
                        CHIRTuplePatElem::Literal { .. } | CHIRTuplePatElem::NestedLiteral { .. }
                        | CHIRTuplePatElem::VariantTag { .. } | CHIRTuplePatElem::StringLiteral { .. }
                        | CHIRTuplePatElem::FloatLiteral { .. }));
                    // w62c：`case (a, b) where a == b` —— 元组解构 pattern 的 where
                    // 守卫此前被整体忽略（命中即执行 body）。守卫求值依赖绑定后的
                    // a/b 局部，故纳入 has_condition 走统一的 if-else 链。
                    let has_guard = arm.guard.is_some();
                    let has_condition = has_literal || has_guard;
                    // 先绑定元素（元组指针 + i*8）：读取只依赖 subject 指针，与字面量
                    // 条件无关；先绑定可让随后求值的 where 守卫看到 a/b 的值。
                    for e in elements {
                        match e {
                            CHIRTuplePatElem::Binding { index, local_idx, wasm_ty } => {
                                func.instruction(&Instruction::I32Const(MATCH_SAVE));
                                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                if *index > 0 {
                                    func.instruction(&Instruction::I32Const((*index * 8) as i32));
                                    func.instruction(&Instruction::I32Add);
                                }
                                emit_load(*wasm_ty, func);
                                func.instruction(&Instruction::LocalSet(*local_idx));
                            }
                            // w81c(D14)：嵌套元组内层元素绑定（先按路径取内层指针）。
                            CHIRTuplePatElem::NestedBinding { path, local_idx, wasm_ty } => {
                                emit_tuple_nested_value(path, *wasm_ty, func);
                                func.instruction(&Instruction::LocalSet(*local_idx));
                            }
                            // w89a(D5/D6)：枚举变体载荷绑定——按路径取元素槽内的枚举
                            // 对象指针，再读 ptr+4 的载荷（单值载荷）。
                            // w91b(NF3)：多关联值变体（载荷为元组指针）时 payload_elem
                            // 给元组分量下标：ptr+4 取元组指针，再读 elem*8 处分量。
                            CHIRTuplePatElem::VariantPayload { path, local_idx, wasm_ty, payload_elem } => {
                                emit_tuple_path_i32(path, func);
                                if let Some(j) = payload_elem {
                                    func.instruction(&Instruction::I32Load(MemArg { offset: 4, align: 2, memory_index: 0 }));
                                    if *j > 0 {
                                        func.instruction(&Instruction::I32Const((*j * 8) as i32));
                                        func.instruction(&Instruction::I32Add);
                                    }
                                    emit_load(*wasm_ty, func);
                                } else {
                                    emit_load_offset(*wasm_ty, 4, func);
                                }
                                func.instruction(&Instruction::LocalSet(*local_idx));
                            }
                            _ => {}
                        }
                    }
                    if has_condition {
                        let mut ci = 0;
                        for e in elements {
                            if let CHIRTuplePatElem::Literal { index, value, wasm_ty } = e {
                                func.instruction(&Instruction::I32Const(MATCH_SAVE));
                                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                if *index > 0 {
                                    func.instruction(&Instruction::I32Const((*index * 8) as i32));
                                    func.instruction(&Instruction::I32Add);
                                }
                                emit_load(*wasm_ty, func);
                                match wasm_ty {
                                    ValType::I64 => {
                                        func.instruction(&Instruction::I64Const(*value));
                                        func.instruction(&Instruction::I64Eq);
                                    }
                                    _ => {
                                        func.instruction(&Instruction::I32Const(*value as i32));
                                        func.instruction(&Instruction::I32Eq);
                                    }
                                }
                                if ci > 0 { func.instruction(&Instruction::I32And); }
                                ci += 1;
                            } else if let CHIRTuplePatElem::NestedLiteral { path, value, wasm_ty } = e {
                                // w81c(D14)：嵌套元组内层常量检查。
                                emit_tuple_nested_value(path, *wasm_ty, func);
                                match wasm_ty {
                                    ValType::I64 => {
                                        func.instruction(&Instruction::I64Const(*value));
                                        func.instruction(&Instruction::I64Eq);
                                    }
                                    _ => {
                                        func.instruction(&Instruction::I32Const(*value as i32));
                                        func.instruction(&Instruction::I32Eq);
                                    }
                                }
                                if ci > 0 { func.instruction(&Instruction::I32And); }
                                ci += 1;
                            } else if let CHIRTuplePatElem::VariantTag { path, discriminant, has_payload } = e {
                                // w89a(D5/D6)：元组元素枚举变体判别。
                                // 含载荷枚举槽内为对象指针，读 ptr+0 的 tag；否则槽内
                                // 直接是判别值。
                                emit_tuple_path_i32(path, func);
                                if *has_payload {
                                    func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                }
                                func.instruction(&Instruction::I32Const(*discriminant));
                                func.instruction(&Instruction::I32Eq);
                                if ci > 0 { func.instruction(&Instruction::I32And); }
                                ci += 1;
                            } else if let CHIRTuplePatElem::FloatLiteral { path, value, wasm_ty } = e {
                                // w148a：元组元素浮点常量：按元素静态类型（F32/F64）
                                // 读取槽值并与常量比较。
                                emit_tuple_nested_value(path, *wasm_ty, func);
                                match wasm_ty {
                                    ValType::F32 => {
                                        func.instruction(&Instruction::F32Const(*value as f32));
                                        func.instruction(&Instruction::F32Eq);
                                    }
                                    _ => {
                                        func.instruction(&Instruction::F64Const(*value));
                                        func.instruction(&Instruction::F64Eq);
                                    }
                                }
                                if ci > 0 { func.instruction(&Instruction::I32And); }
                                ci += 1;
                            } else if let CHIRTuplePatElem::StringLiteral { path, value } = e {
                                // w148a：元组元素字符串常量（`case ("abc", _)`）按内容
                                // 比较：取槽内字符串指针，与 intern 后的字面量地址交给
                                // __checked_str_eq 逐字节比较。
                                emit_tuple_nested_value(path, ValType::I32, func);
                                let addr = self.string_addresses.get(value).copied().unwrap_or(0);
                                func.instruction(&Instruction::I32Const(addr as i32));
                                if let Some(&eq_idx) = self.func_indices.get("__checked_str_eq") {
                                    func.instruction(&Instruction::Call(eq_idx));
                                } else {
                                    func.instruction(&Instruction::I32Eq);
                                }
                                if ci > 0 { func.instruction(&Instruction::I32And); }
                                ci += 1;
                            }
                        }
                        if let Some(guard_expr) = &arm.guard {
                            self.emit_expr(guard_expr, func);
                            if !self.expr_produces_wasm_value_ctx(guard_expr) {
                                func.instruction(&Instruction::I32Const(0));
                            } else if guard_expr.wasm_ty == ValType::I64 {
                                func.instruction(&Instruction::I32WrapI64);
                            }
                            if ci > 0 { func.instruction(&Instruction::I32And); }
                        }
                        func.instruction(&Instruction::If(block_ty));
                        self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, true, func);
                        func.instruction(&Instruction::Else);
                        if is_last {
                            emit_zero(result_ty, func);
                        }
                    } else {
                        self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, false, func);
                        // 无条件的元组模式（全绑定/通配）：不再尝试后续分支
                        for prev_arm in arms[..i].iter() {
                            let needs_end = match &prev_arm.pattern {
                                CHIRPattern::Wildcard => prev_arm.guard.is_some(),
                                CHIRPattern::Binding(_) => prev_arm.guard.is_some(),
                                CHIRPattern::Struct { fields } => {
                                    use crate::chir::StructPatternField;
                                    let has_lit = fields.iter().any(|f| matches!(f,
                                        StructPatternField::Literal { .. } | StructPatternField::NestedLiteral { .. }
                                    ));
                                    has_lit || prev_arm.guard.is_some()
                                }
                                CHIRPattern::Tuple { elements } => {
                                    use crate::chir::CHIRTuplePatElem;
                                    elements.iter().any(|e| matches!(e,
                                        CHIRTuplePatElem::Literal { .. } | CHIRTuplePatElem::NestedLiteral { .. }
                                        | CHIRTuplePatElem::VariantTag { .. } | CHIRTuplePatElem::StringLiteral { .. }
                                        | CHIRTuplePatElem::FloatLiteral { .. }))
                                        || prev_arm.guard.is_some()
                                }
                                _ => true,
                            };
                            if needs_end {
                                func.instruction(&Instruction::End);
                            }
                        }
                        return;
                    }
                }
                CHIRPattern::Struct { fields } => {
                    use crate::chir::StructPatternField;
                    let has_condition = fields.iter().any(|f| matches!(f,
                        StructPatternField::Literal { .. } | StructPatternField::NestedLiteral { .. }
                    ));
                    if !has_condition {
                        // All bindings — bind fields first
                        for f in fields {
                            Self::emit_struct_field_load(f, MATCH_SAVE, func);
                        }
                        if let Some(guard_expr) = &arm.guard {
                            self.emit_expr(guard_expr, func);
                            if !self.expr_produces_wasm_value_ctx(guard_expr) {
                                func.instruction(&Instruction::I32Const(0));
                            } else if guard_expr.wasm_ty == ValType::I64 {
                                func.instruction(&Instruction::I32WrapI64);
                            }
                            func.instruction(&Instruction::If(block_ty));
                            self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, true, func);
                            func.instruction(&Instruction::Else);
                            if is_last {
                                emit_zero(result_ty, func);
                            }
                        } else {
                            self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, false, func);
                        }
                    } else {
                        // Emit condition: AND of all literal field checks
                        let mut ci = 0;
                        for f in fields {
                            match f {
                                StructPatternField::Literal { offset, value, wasm_ty } => {
                                    func.instruction(&Instruction::I32Const(MATCH_SAVE));
                                    func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                    if *offset > 0 {
                                        func.instruction(&Instruction::I32Const(*offset as i32));
                                        func.instruction(&Instruction::I32Add);
                                    }
                                    Self::emit_load_and_compare(*wasm_ty, *value, func);
                                    if ci > 0 { func.instruction(&Instruction::I32And); }
                                    ci += 1;
                                }
                                StructPatternField::NestedLiteral { outer_offset, inner_offset, value, wasm_ty } => {
                                    // Load pointer at outer_offset, then compare value at inner_offset
                                    func.instruction(&Instruction::I32Const(MATCH_SAVE));
                                    func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                    if *outer_offset > 0 {
                                        func.instruction(&Instruction::I32Const(*outer_offset as i32));
                                        func.instruction(&Instruction::I32Add);
                                    }
                                    func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                                    if *inner_offset > 0 {
                                        func.instruction(&Instruction::I32Const(*inner_offset as i32));
                                        func.instruction(&Instruction::I32Add);
                                    }
                                    Self::emit_load_and_compare(*wasm_ty, *value, func);
                                    if ci > 0 { func.instruction(&Instruction::I32And); }
                                    ci += 1;
                                }
                                _ => {}
                            }
                        }
                        func.instruction(&Instruction::If(block_ty));
                        for f in fields {
                            Self::emit_struct_field_load(f, MATCH_SAVE, func);
                        }
                        self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, true, func);
                        func.instruction(&Instruction::Else);
                        if is_last {
                            emit_zero(result_ty, func);
                        }
                    }
                }
                CHIRPattern::Range { start, end, inclusive } => {
                    // subject >= start && subject < end (or <=)
                    func.instruction(&Instruction::I32Const(MATCH_SAVE));
                    match subject.wasm_ty {
                        ValType::I64 => {
                            func.instruction(&Instruction::I64Load(MemArg { offset: 0, align: 3, memory_index: 0 }));
                            func.instruction(&Instruction::I64Const(*start));
                            func.instruction(&Instruction::I64GeS);
                            func.instruction(&Instruction::I32Const(MATCH_SAVE));
                            func.instruction(&Instruction::I64Load(MemArg { offset: 0, align: 3, memory_index: 0 }));
                            func.instruction(&Instruction::I64Const(*end));
                            if *inclusive {
                                func.instruction(&Instruction::I64LeS);
                            } else {
                                func.instruction(&Instruction::I64LtS);
                            }
                        }
                        _ => {
                            func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                            func.instruction(&Instruction::I32Const(*start as i32));
                            func.instruction(&Instruction::I32GeS);
                            func.instruction(&Instruction::I32Const(MATCH_SAVE));
                            func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                            func.instruction(&Instruction::I32Const(*end as i32));
                            if *inclusive {
                                func.instruction(&Instruction::I32LeS);
                            } else {
                                func.instruction(&Instruction::I32LtS);
                            }
                        }
                    };
                    func.instruction(&Instruction::I32And);
                    func.instruction(&Instruction::If(block_ty));
                    self.emit_match_arm_body(&arm.body, result_ty, match_base_depth, i, true, func);
                    func.instruction(&Instruction::Else);
                    if is_last {
                        emit_zero(result_ty, func);
                    }
                }
            }
        }
        // 关闭所有需要 End 的 if-else
        for arm in arms.iter() {
            let needs_end = match &arm.pattern {
                CHIRPattern::Wildcard => arm.guard.is_some(),
                CHIRPattern::Binding(_) => arm.guard.is_some(),
                CHIRPattern::Struct { fields } => {
                    use crate::chir::StructPatternField;
                    let has_lit = fields.iter().any(|f| matches!(f,
                        StructPatternField::Literal { .. } | StructPatternField::NestedLiteral { .. }
                    ));
                    has_lit || arm.guard.is_some()
                }
                _ => true,
            };
            if needs_end {
                func.instruction(&Instruction::End);
            }
        }
    }

    /// v65：emit 守卫表达式为 i32 布尔（false 时补 0；i64 结果按 i32 截断）。
    fn emit_guard_cond(
        &self,
        guard_expr: &CHIRExpr,
        func: &mut wasm_encoder::Function,
    ) {
        self.emit_expr(guard_expr, func);
        if !self.expr_produces_wasm_value_ctx(guard_expr) {
            func.instruction(&Instruction::I32Const(0));
        } else if guard_expr.wasm_ty == ValType::I64 {
            func.instruction(&Instruction::I32WrapI64);
        }
    }

    /// v65：emit 枚举载荷绑定（沿 `ptr_path` 指针链取出值并写入局部）。
    fn emit_payload_bind(
        &self,
        b: &crate::chir::PayloadBind,
        func: &mut wasm_encoder::Function,
    ) {
        const MATCH_SAVE: i32 = 60;
        func.instruction(&Instruction::I32Const(MATCH_SAVE));
        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
        for off in &b.ptr_path {
            func.instruction(&Instruction::I32Const(*off as i32));
            func.instruction(&Instruction::I32Add);
            func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
        }
        if b.value_off != 0 {
            func.instruction(&Instruction::I32Const(b.value_off as i32));
            func.instruction(&Instruction::I32Add);
        }
        emit_load(b.wasm_ty, func);
        func.instruction(&Instruction::LocalSet(b.local_idx));
    }

    /// v65：emit 嵌套枚举判别链 + 最深处的载荷绑定/守卫，结果为一个 i32 条件。
    ///
    /// `checks` 沿 subject 指针由浅到深排列（每个指针链是前一个的延伸）；
    /// 逐级用 `If(Result I32)` 短路，避免在 tag 错配时解引用无效指针。
    fn emit_variant_inner_cond(
        &self,
        checks: &[crate::chir::NestedTagCheck],
        binds: &[crate::chir::PayloadBind],
        lit_checks: &[crate::chir::PayloadLitCheck],
        guard: Option<&CHIRExpr>,
        idx: usize,
        func: &mut wasm_encoder::Function,
    ) {
        const MATCH_SAVE: i32 = 60;
        if idx < checks.len() {
            let c = &checks[idx];
            func.instruction(&Instruction::I32Const(MATCH_SAVE));
            func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
            for off in &c.ptr_path {
                func.instruction(&Instruction::I32Const(*off as i32));
                func.instruction(&Instruction::I32Add);
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
            }
            // w130c：含载荷枚举沿指针链解引用读对象 tag；纯无载荷枚举的槽值
            // 即内联 tag，跳过解引用直接比较（此前把 tag 当指针读，误命中）。
            if c.deref {
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
            }
            func.instruction(&Instruction::I32Const(c.discriminant));
            func.instruction(&Instruction::I32Eq);
            func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
            self.emit_variant_inner_cond(checks, binds, lit_checks, guard, idx + 1, func);
            func.instruction(&Instruction::Else);
            func.instruction(&Instruction::I32Const(0));
            func.instruction(&Instruction::End);
        } else {
            for b in binds {
                self.emit_payload_bind(b, func);
            }
            // w133a：载荷常量模式（`case Some('a')` / `case A('a')`）在 tag 判别
            // 通过后按整数比较；与守卫条件依次逻辑与。
            let mut have_cond = false;
            for c in lit_checks {
                self.emit_payload_lit_check(c, func);
                if have_cond {
                    func.instruction(&Instruction::I32And);
                }
                have_cond = true;
            }
            if let Some(g) = guard {
                self.emit_guard_cond(g, func);
                if have_cond {
                    func.instruction(&Instruction::I32And);
                }
            } else if !have_cond {
                func.instruction(&Instruction::I32Const(1));
            }
        }
    }

    /// w133a：emit 载荷常量比较（`ptr_path` 定位指针，末端 `value_off` 处按
    /// `wasm_ty` 读值并与常量相等比较），结果为一个 i32 条件。
    fn emit_payload_lit_check(
        &self,
        c: &crate::chir::PayloadLitCheck,
        func: &mut wasm_encoder::Function,
    ) {
        const MATCH_SAVE: i32 = 60;
        func.instruction(&Instruction::I32Const(MATCH_SAVE));
        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
        for off in &c.ptr_path {
            func.instruction(&Instruction::I32Const(*off as i32));
            func.instruction(&Instruction::I32Add);
            func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
        }
        if c.value_off != 0 {
            func.instruction(&Instruction::I32Const(c.value_off as i32));
            func.instruction(&Instruction::I32Add);
        }
        // w148a：字符串载荷常量：槽内存字符串指针，按内容与 intern 地址比较。
        if let Some(s) = &c.str_value {
            func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
            let addr = self.string_addresses.get(s).copied().unwrap_or(0);
            func.instruction(&Instruction::I32Const(addr as i32));
            if let Some(&eq_idx) = self.func_indices.get("__checked_str_eq") {
                func.instruction(&Instruction::Call(eq_idx));
            } else {
                func.instruction(&Instruction::I32Eq);
            }
            return;
        }
        match c.wasm_ty {
            ValType::I64 => {
                func.instruction(&Instruction::I64Load(MemArg { offset: 0, align: 3, memory_index: 0 }));
                func.instruction(&Instruction::I64Const(c.value));
                func.instruction(&Instruction::I64Eq);
            }
            // w148a：浮点载荷常量：`value` 存 f64 位模式，按 F32/F64 还原比较。
            ValType::F32 => {
                func.instruction(&Instruction::F32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::F32Const(f64::from_bits(c.value as u64) as f32));
                func.instruction(&Instruction::F32Eq);
            }
            ValType::F64 => {
                func.instruction(&Instruction::F64Load(MemArg { offset: 0, align: 3, memory_index: 0 }));
                func.instruction(&Instruction::F64Const(f64::from_bits(c.value as u64)));
                func.instruction(&Instruction::F64Eq);
            }
            _ => {
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Const(c.value as i32));
                func.instruction(&Instruction::I32Eq);
            }
        }
    }

    // ─── 运算符 ────────────────────────────────────────────────────────────

    fn emit_load_and_compare(wasm_ty: ValType, value: i64, func: &mut wasm_encoder::Function) {
        match wasm_ty {
            ValType::I64 => {
                func.instruction(&Instruction::I64Load(MemArg { offset: 0, align: 3, memory_index: 0 }));
                func.instruction(&Instruction::I64Const(value));
                func.instruction(&Instruction::I64Eq);
            }
            _ => {
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                func.instruction(&Instruction::I32Const(value as i32));
                func.instruction(&Instruction::I32Eq);
            }
        };
    }

    fn emit_struct_field_load(f: &crate::chir::StructPatternField, save_addr: i32, func: &mut wasm_encoder::Function) {
        use crate::chir::StructPatternField;
        match f {
            StructPatternField::Binding { offset, local_idx, wasm_ty } => {
                func.instruction(&Instruction::I32Const(save_addr));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                if *offset > 0 {
                    func.instruction(&Instruction::I32Const(*offset as i32));
                    func.instruction(&Instruction::I32Add);
                }
                match wasm_ty {
                    ValType::I64 => func.instruction(&Instruction::I64Load(MemArg { offset: 0, align: 3, memory_index: 0 })),
                    ValType::F64 => func.instruction(&Instruction::F64Load(MemArg { offset: 0, align: 3, memory_index: 0 })),
                    _ => func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 })),
                };
                func.instruction(&Instruction::LocalSet(*local_idx));
            }
            StructPatternField::NestedBinding { outer_offset, inner_offset, local_idx, wasm_ty } => {
                func.instruction(&Instruction::I32Const(save_addr));
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                if *outer_offset > 0 {
                    func.instruction(&Instruction::I32Const(*outer_offset as i32));
                    func.instruction(&Instruction::I32Add);
                }
                func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
                if *inner_offset > 0 {
                    func.instruction(&Instruction::I32Const(*inner_offset as i32));
                    func.instruction(&Instruction::I32Add);
                }
                match wasm_ty {
                    ValType::I64 => func.instruction(&Instruction::I64Load(MemArg { offset: 0, align: 3, memory_index: 0 })),
                    ValType::F64 => func.instruction(&Instruction::F64Load(MemArg { offset: 0, align: 3, memory_index: 0 })),
                    _ => func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 })),
                };
                func.instruction(&Instruction::LocalSet(*local_idx));
            }
            _ => {} // Literal fields are only used in conditions, not bindings
        }
    }

    /// w209a：把 CHIR 的 `LogicalAnd` / `LogicalOr` 发射为短路控制流。
    ///
    /// 这是 CHIR 逻辑运算的**唯一**发射路径（`emit_expr` 的 `Binary` 分支在
    /// 进入通用二元运算前先分流到这里）。左侧为假时 `&&` 不求值右侧、左侧为真
    /// 时 `||` 不求值右侧；两侧都按布尔归一为 0/1，避免把非 0/1 的 i32 值按
    /// 位运算解释。`emit_expr_void` 走同一条路径，只是最后丢弃结果。
    fn emit_logical_short_circuit(
        &self,
        op: &BinOp,
        left: &CHIRExpr,
        right: &CHIRExpr,
        expr: &CHIRExpr,
        func: &mut wasm_encoder::Function,
    ) {
        debug_assert!(matches!(op, BinOp::LogicalAnd | BinOp::LogicalOr));
        // 左侧求值并归一为 0/1（非零 → 1）。
        self.emit_expr(left, func);
        if !self.expr_produces_wasm_value_ctx(left) {
            emit_zero(ValType::I32, func);
        } else if left.wasm_ty != ValType::I32 {
            self.emit_cast(left.wasm_ty, ValType::I32, func);
        }
        func.instruction(&Instruction::I32Eqz);
        func.instruction(&Instruction::I32Eqz);
        func.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        // if 指令新增一层标签，分支内 break/continue 的深度 +1（与 If 表达式一致）。
        let prev_depth = self.loop_break_depth.get();
        if prev_depth > 0 {
            self.loop_break_depth.set(prev_depth + 1);
        }
        // 在当前（then）分支发射右侧并归一为 0/1。
        let emit_right = |this: &Self, func: &mut wasm_encoder::Function| {
            this.emit_expr(right, func);
            if !this.expr_produces_wasm_value_ctx(right) {
                emit_zero(ValType::I32, func);
            } else if right.wasm_ty != ValType::I32 {
                this.emit_cast(right.wasm_ty, ValType::I32, func);
            }
            func.instruction(&Instruction::I32Eqz);
            func.instruction(&Instruction::I32Eqz);
        };
        match op {
            BinOp::LogicalAnd => {
                // 左侧为真：结果为右侧的布尔值；左侧为假：false，右侧不求值。
                emit_right(self, func);
                func.instruction(&Instruction::Else);
                func.instruction(&Instruction::I32Const(0));
            }
            _ => {
                // 左侧为真：true，右侧不求值；左侧为假：结果为右侧的布尔值。
                func.instruction(&Instruction::I32Const(1));
                func.instruction(&Instruction::Else);
                emit_right(self, func);
            }
        }
        func.instruction(&Instruction::End);
        self.loop_break_depth.set(prev_depth);
        if expr.wasm_ty != ValType::I32 {
            self.emit_cast(ValType::I32, expr.wasm_ty, func);
        }
    }

    fn emit_binary_op(&self, op: &BinOp, ty: ValType, func: &mut wasm_encoder::Function) {
        match (op, ty) {
            (BinOp::Add,   ValType::I32) => { func.instruction(&Instruction::I32Add); }
            (BinOp::Sub,   ValType::I32) => { func.instruction(&Instruction::I32Sub); }
            (BinOp::Mul,   ValType::I32) => { func.instruction(&Instruction::I32Mul); }
            (BinOp::Div,   ValType::I32) => { func.instruction(&Instruction::I32DivS); }
            (BinOp::Mod,   ValType::I32) => { func.instruction(&Instruction::I32RemS); }
            (BinOp::BitAnd,ValType::I32) => { func.instruction(&Instruction::I32And); }
            (BinOp::BitOr, ValType::I32) => { func.instruction(&Instruction::I32Or); }
            (BinOp::BitXor,ValType::I32) => { func.instruction(&Instruction::I32Xor); }
            (BinOp::Shl,   ValType::I32) => { func.instruction(&Instruction::I32Shl); }
            (BinOp::Shr,   ValType::I32) => { func.instruction(&Instruction::I32ShrS); }
            (BinOp::Eq,    ValType::I32) => { func.instruction(&Instruction::I32Eq); }
            (BinOp::NotEq, ValType::I32) => { func.instruction(&Instruction::I32Ne); }
            (BinOp::Lt,    ValType::I32) => { func.instruction(&Instruction::I32LtS); }
            (BinOp::LtEq,  ValType::I32) => { func.instruction(&Instruction::I32LeS); }
            (BinOp::Gt,    ValType::I32) => { func.instruction(&Instruction::I32GtS); }
            (BinOp::GtEq,  ValType::I32) => { func.instruction(&Instruction::I32GeS); }

            (BinOp::Add,   ValType::I64) => { func.instruction(&Instruction::I64Add); }
            (BinOp::Sub,   ValType::I64) => { func.instruction(&Instruction::I64Sub); }
            (BinOp::Mul,   ValType::I64) => { func.instruction(&Instruction::I64Mul); }
            (BinOp::Div,   ValType::I64) => { func.instruction(&Instruction::I64DivS); }
            (BinOp::Mod,   ValType::I64) => { func.instruction(&Instruction::I64RemS); }
            (BinOp::BitAnd,ValType::I64) => { func.instruction(&Instruction::I64And); }
            (BinOp::BitOr, ValType::I64) => { func.instruction(&Instruction::I64Or); }
            (BinOp::BitXor,ValType::I64) => { func.instruction(&Instruction::I64Xor); }
            (BinOp::Shl,   ValType::I64) => { func.instruction(&Instruction::I64Shl); }
            (BinOp::Shr,   ValType::I64) => { func.instruction(&Instruction::I64ShrS); }
            (BinOp::Eq,    ValType::I64) => { func.instruction(&Instruction::I64Eq); }
            (BinOp::NotEq, ValType::I64) => { func.instruction(&Instruction::I64Ne); }
            (BinOp::Lt,    ValType::I64) => { func.instruction(&Instruction::I64LtS); }
            (BinOp::LtEq,  ValType::I64) => { func.instruction(&Instruction::I64LeS); }
            (BinOp::Gt,    ValType::I64) => { func.instruction(&Instruction::I64GtS); }
            (BinOp::GtEq,  ValType::I64) => { func.instruction(&Instruction::I64GeS); }

            (BinOp::Add,   ValType::F64) => { func.instruction(&Instruction::F64Add); }
            (BinOp::Sub,   ValType::F64) => { func.instruction(&Instruction::F64Sub); }
            (BinOp::Mul,   ValType::F64) => { func.instruction(&Instruction::F64Mul); }
            (BinOp::Div,   ValType::F64) => { func.instruction(&Instruction::F64Div); }
            (BinOp::Eq,    ValType::F64) => { func.instruction(&Instruction::F64Eq); }
            (BinOp::NotEq, ValType::F64) => { func.instruction(&Instruction::F64Ne); }
            (BinOp::Lt,    ValType::F64) => { func.instruction(&Instruction::F64Lt); }
            (BinOp::LtEq,  ValType::F64) => { func.instruction(&Instruction::F64Le); }
            (BinOp::Gt,    ValType::F64) => { func.instruction(&Instruction::F64Gt); }
            (BinOp::GtEq,  ValType::F64) => { func.instruction(&Instruction::F64Ge); }

            (BinOp::Add,   ValType::F32) => { func.instruction(&Instruction::F32Add); }
            (BinOp::Sub,   ValType::F32) => { func.instruction(&Instruction::F32Sub); }
            (BinOp::Mul,   ValType::F32) => { func.instruction(&Instruction::F32Mul); }
            (BinOp::Div,   ValType::F32) => { func.instruction(&Instruction::F32Div); }
            // w104b：f32 比较（Float16/Float32 共用）。此前缺失该组，比较两个
            // f32 时不发射指令，操作数残留栈上（"expected i32, found f32"）。
            (BinOp::Eq,    ValType::F32) => { func.instruction(&Instruction::F32Eq); }
            (BinOp::NotEq, ValType::F32) => { func.instruction(&Instruction::F32Ne); }
            (BinOp::Lt,    ValType::F32) => { func.instruction(&Instruction::F32Lt); }
            (BinOp::LtEq,  ValType::F32) => { func.instruction(&Instruction::F32Le); }
            (BinOp::Gt,    ValType::F32) => { func.instruction(&Instruction::F32Gt); }
            (BinOp::GtEq,  ValType::F32) => { func.instruction(&Instruction::F32Ge); }

            // w209a：逻辑 And/Or **不再**有按位实现。它们统一由
            // `emit_expr` 的短路路径（`emit_logical_short_circuit`）发射；
            // 若日后有调用点绕过该分流而直接落到这里，说明引入了不短路的
            // 求值路径，直接 panic 暴露，避免静默退化为 `i32.and`/`i32.or`
            // （w208a：空槽解引用的根因）。
            (BinOp::LogicalAnd, _) | (BinOp::LogicalOr, _) => {
                unreachable!("logical and/or must be emitted via emit_logical_short_circuit");
            }

            _ => {}
        }
    }

    fn emit_unary_op(&self, op: &UnaryOp, ty: ValType, func: &mut wasm_encoder::Function) {
        match (op, ty) {
            (UnaryOp::Not, _) => { func.instruction(&Instruction::I32Eqz); }
            (UnaryOp::Neg, ValType::I32) => {
                func.instruction(&Instruction::I32Const(0));
                // swap: we need 0 - x, but x is already on stack
                // so push 0 first would require putting x second
                // easier: i32.const(0) then i32.sub (wrong order)
                // correct: use i32.const(-1) xor + i32.const(1) add = bitwise neg+1
                func.instruction(&Instruction::I32Sub);
            }
            (UnaryOp::Neg, ValType::I64) => {
                func.instruction(&Instruction::I64Const(0));
                func.instruction(&Instruction::I64Sub);
            }
            (UnaryOp::Neg, ValType::F64) => { func.instruction(&Instruction::F64Neg); }
            (UnaryOp::Neg, ValType::F32) => { func.instruction(&Instruction::F32Neg); }
            (UnaryOp::BitNot, ValType::I32) => {
                func.instruction(&Instruction::I32Const(-1));
                func.instruction(&Instruction::I32Xor);
            }
            (UnaryOp::BitNot, ValType::I64) => {
                func.instruction(&Instruction::I64Const(-1));
                func.instruction(&Instruction::I64Xor);
            }
            _ => {}
        }
    }

    fn emit_cast(&self, from: ValType, to: ValType, func: &mut wasm_encoder::Function) {
        match (from, to) {
            (ValType::I64, ValType::I32) => { func.instruction(&Instruction::I32WrapI64); }
            (ValType::I32, ValType::I64) => { func.instruction(&Instruction::I64ExtendI32S); }
            (ValType::I64, ValType::F64) => { func.instruction(&Instruction::F64ConvertI64S); }
            (ValType::I32, ValType::F64) => { func.instruction(&Instruction::F64ConvertI32S); }
            (ValType::I64, ValType::F32) => { func.instruction(&Instruction::F32ConvertI64S); }
            (ValType::I32, ValType::F32) => { func.instruction(&Instruction::F32ConvertI32S); }
            (ValType::F64, ValType::I64) => { func.instruction(&Instruction::I64TruncF64S); }
            (ValType::F64, ValType::I32) => { func.instruction(&Instruction::I32TruncF64S); }
            (ValType::F32, ValType::I64) => { func.instruction(&Instruction::I64TruncF32S); }
            (ValType::F32, ValType::I32) => { func.instruction(&Instruction::I32TruncF32S); }
            (ValType::F32, ValType::F64) => { func.instruction(&Instruction::F64PromoteF32); }
            (ValType::F64, ValType::F32) => { func.instruction(&Instruction::F32DemoteF64); }
            _ => {} // 相同类型不需要指令
        }
    }

    // ── w54a: Array API 运行时助手 ─────────────────────────────────────────
    // 数组布局: [len: i32][elem0][elem1]...（元素地址 = arr + 4 + i * elem_size）

    /// __arr_index_of(arr: i32, needle: i64, elem_size: i32, kind: i32) -> i32
    ///
    /// 线性查找，返回 Option<Int64> 盒指针（tag 在偏移 0，值 i64 在偏移 4）：
    /// 命中 → Some(第一个匹配下标)，未命中 → None。
    /// kind: 0 = i64 槽、1 = i32 槽、2 = String（按内容比较）。
    fn build_rt_arr_index_of(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        let str_eq_idx = self.func_indices[RT_CHK_STR_EQ];
        // 参数 0..3；局部 4=len, 5=i, 6=addr, 7=found, 8=box
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32),
        ]);
        // len = i32.load(arr)
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        // w68b（项 2）：视图头 len|0x80000000，屏蔽最高位。
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&LocalSet(4));
        // i = 0
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(5));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        // if i >= len → break
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(4));
        f.instruction(&I32GeU);
        f.instruction(&BrIf(1));
        // addr = 数据基址 + i * elem_size（w68b 项 2：视图数据基址在 *(arr+4)）
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(2));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalSet(6));
        // found = 按 kind 分派比较
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(1));
        f.instruction(&I32LeS);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        {
            f.instruction(&LocalGet(3));
            f.instruction(&I32Eqz);
            f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
            {
                // kind == 0: i64 槽
                f.instruction(&LocalGet(6));
                f.instruction(&I64Load(mem(0, 3)));
                f.instruction(&LocalGet(1));
                f.instruction(&I64Eq);
            }
            f.instruction(&Else);
            {
                // kind == 1: i32 槽
                f.instruction(&LocalGet(6));
                f.instruction(&I32Load(mem(0, 2)));
                f.instruction(&LocalGet(1));
                f.instruction(&I32WrapI64);
                f.instruction(&I32Eq);
            }
            f.instruction(&End);
        }
        f.instruction(&Else);
        {
            // kind == 2: String 按内容比较
            f.instruction(&LocalGet(6));
            f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&LocalGet(1));
            f.instruction(&I32WrapI64);
            f.instruction(&Call(str_eq_idx));
        }
        f.instruction(&End);
        f.instruction(&LocalSet(7));
        // if found → Some(i)
        f.instruction(&LocalGet(7));
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&I32Const(12));
            f.instruction(&Call(alloc_idx));
            f.instruction(&LocalSet(8));
            f.instruction(&LocalGet(8));
            f.instruction(&I32Const(1));
            f.instruction(&I32Store(mem(0, 2)));
            f.instruction(&LocalGet(8));
            f.instruction(&LocalGet(5));
            f.instruction(&I64ExtendI32U);
            f.instruction(&I64Store(mem(4, 3)));
            f.instruction(&LocalGet(8));
            f.instruction(&Return);
        }
        f.instruction(&End);
        // i++
        f.instruction(&LocalGet(5));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(5));
        f.instruction(&Br(0));
        f.instruction(&End); // loop
        f.instruction(&End); // block
        // None
        f.instruction(&I32Const(4));
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(8));
        f.instruction(&LocalGet(8));
        f.instruction(&I32Const(0));
        f.instruction(&I32Store(mem(0, 2)));
        f.instruction(&LocalGet(8));
        f.instruction(&End);
        f
    }

    /// __arr_index_of_f(arr: i32, needle: f64, elem_size: i32, is_f32: i32) -> i32
    ///
    /// 浮点元素查找（Float64 / Float32），返回 Option<Int64> 盒指针。
    /// 用浮点相等比较（+0.0 == -0.0、NaN != NaN 与 cjc 的 == 语义一致）。
    fn build_rt_arr_index_of_f(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        // 参数 0..3；局部 4=len, 5=i, 6=addr, 7=found, 8=box
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
            (1, ValType::I32), (1, ValType::I32),
        ]);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        // w68b（项 2）：视图头 len|0x80000000，屏蔽最高位。
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(5));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(4));
        f.instruction(&I32GeU);
        f.instruction(&BrIf(1));
        // addr = 数据基址 + i * elem_size（w68b 项 2：视图数据基址在 *(arr+4)）
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(2));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalSet(6));
        // is_f32 ?
        f.instruction(&LocalGet(3));
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        {
            f.instruction(&LocalGet(6));
            f.instruction(&F32Load(mem(0, 2)));
            f.instruction(&LocalGet(1));
            f.instruction(&F32DemoteF64);
            f.instruction(&F32Eq);
        }
        f.instruction(&Else);
        {
            f.instruction(&LocalGet(6));
            f.instruction(&F64Load(mem(0, 3)));
            f.instruction(&LocalGet(1));
            f.instruction(&F64Eq);
        }
        f.instruction(&End);
        f.instruction(&LocalSet(7));
        f.instruction(&LocalGet(7));
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&I32Const(12));
            f.instruction(&Call(alloc_idx));
            f.instruction(&LocalSet(8));
            f.instruction(&LocalGet(8));
            f.instruction(&I32Const(1));
            f.instruction(&I32Store(mem(0, 2)));
            f.instruction(&LocalGet(8));
            f.instruction(&LocalGet(5));
            f.instruction(&I64ExtendI32U);
            f.instruction(&I64Store(mem(4, 3)));
            f.instruction(&LocalGet(8));
            f.instruction(&Return);
        }
        f.instruction(&End);
        f.instruction(&LocalGet(5));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(5));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&I32Const(4));
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(8));
        f.instruction(&LocalGet(8));
        f.instruction(&I32Const(0));
        f.instruction(&I32Store(mem(0, 2)));
        f.instruction(&LocalGet(8));
        f.instruction(&End);
        f
    }

    /// __arr_slice(arr: i32, start: i64, len: i64, elem_size: i32) -> i32
    ///
    /// w66b：返回**视图**——共享 arr 的数据区（cjc 切片语义：`a[1..3]` 与
    /// `a.slice(s,n)` 的写回作用于原数组）。视图头 8 字节：
    /// `[0]=len | 0x80000000`（高位标记为视图），`[4]=数据基址`（= arr 的数据区
    /// 起始 + start*elem_size）。普通数组头仍是 `[len>=0][data@4..]`；数据访问
    /// 助手按 len 最高位区分两种布局。深拷贝由 `Array.clone` 独立完成。
    fn build_rt_arr_slice(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        // 参数 0..3；局部 4=base, 5=hdr
        let mut f = wasm_encoder::Function::new(vec![(2, ValType::I32)]);
        // base = (arr.len & MIN != 0) ? load(arr+4) : arr+4
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalSet(4));
        // hdr = alloc(8)
        f.instruction(&I32Const(8));
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(5));
        // store len|MIN at hdr+0
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(2));
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32Or);
        f.instruction(&I32Store(mem(0, 2)));
        // store base + start*elem_size at hdr+4
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(1));
        f.instruction(&I32WrapI64);
        f.instruction(&LocalGet(3));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&I32Store(mem(4, 2)));
        f.instruction(&LocalGet(5));
        f.instruction(&End);
        f
    }

    /// __arr_concat(a: i32, b: i32, elem_size: i32) -> i32
    ///
    /// 返回新数组 = a 的元素后接 b 的元素。
    fn build_rt_arr_concat(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        // 参数 0..2；局部 3=alen, 4=blen, 5=dst
        let mut f = wasm_encoder::Function::new(vec![
            (1, ValType::I32), (1, ValType::I32), (1, ValType::I32),
        ]);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        // w68b（项 2）：视图头 len|0x80000000，屏蔽最高位。
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&LocalSet(3));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&LocalSet(4));
        // dst = alloc(4 + (alen + blen) * elem_size)
        f.instruction(&I32Const(4));
        f.instruction(&LocalGet(3));
        f.instruction(&LocalGet(4));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(2));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(5));
        // 写长度
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(3));
        f.instruction(&LocalGet(4));
        f.instruction(&I32Add);
        f.instruction(&I32Store(mem(0, 2)));
        // copy a: dst+4 ← a 数据基址, alen*elem_size
        f.instruction(&LocalGet(5));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        // w68b（项 2）：a 若为视图，数据基址 = *(a+4)；普通数组 = a+4。
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalGet(3));
        f.instruction(&LocalGet(2));
        f.instruction(&I32Mul);
        f.instruction(&MemoryCopy { src_mem: 0, dst_mem: 0 });
        // copy b: dst+4+alen*elem_size ← b 数据基址, blen*elem_size
        f.instruction(&LocalGet(5));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(3));
        f.instruction(&LocalGet(2));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(1));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(2));
        f.instruction(&I32Mul);
        f.instruction(&MemoryCopy { src_mem: 0, dst_mem: 0 });
        f.instruction(&LocalGet(5));
        f.instruction(&End);
        f
    }
    /// w67d：用调用方已构造好的消息指针（局部 `msg_local`）抛出异常。
    /// 与 `emit_raise_exc_full` 相同的前置守卫/状态写入，但消息来自局部而非
    /// 静态字面量或固定的数组下标格式。
    fn emit_raise_exc_msg_local(
        &self,
        f: &mut wasm_encoder::Function,
        exc_local: u32,
        msg_local: u32,
        type_name: &str,
        ret: Option<ValType>,
    ) {
        use wasm_encoder::Instruction::*;
        let exc_flag = self.static_global_indices.get("__exc_flag").map(|&(i, _)| i).unwrap_or(2);
        let exc_val = self.static_global_indices.get("__exc_val").map(|&(i, _)| i).unwrap_or(3);
        let exc_name = self.static_global_indices.get("__exc_name").map(|&(i, _)| i).unwrap_or(5);
        let exc_msg = self.static_global_indices.get("__exc_msg").map(|&(i, _)| i).unwrap_or(7);
        let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
        let tid = self
            .class_type_ids
            .get(type_name)
            .or_else(|| self.class_type_ids.get("Exception"))
            .copied()
            .unwrap_or(0) as i32;
        let name_addr = self.string_addresses.get(type_name).copied().unwrap_or(0) as i32;
        f.instruction(&GlobalGet(exc_flag));
        f.instruction(&I32Eqz);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&I32Const(8));
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(exc_local));
        // mem[p+0] = type_id（RTTI 头）
        f.instruction(&LocalGet(exc_local));
        f.instruction(&I32Const(tid));
        f.instruction(&I32Store(MemArg { offset: 0, align: 2, memory_index: 0 }));
        // mem[p+4] = 消息指针
        f.instruction(&LocalGet(exc_local));
        f.instruction(&LocalGet(msg_local));
        f.instruction(&I32Store(MemArg { offset: 4, align: 2, memory_index: 0 }));
        f.instruction(&LocalGet(exc_local));
        f.instruction(&GlobalSet(exc_val));
        f.instruction(&I32Const(name_addr));
        f.instruction(&GlobalSet(exc_name));
        f.instruction(&LocalGet(exc_local));
        f.instruction(&I32Load(MemArg { offset: 4, align: 2, memory_index: 0 }));
        f.instruction(&GlobalSet(exc_msg));
        f.instruction(&I32Const(1));
        f.instruction(&GlobalSet(exc_flag));
        let exc_line = self.static_global_indices.get("__exc_line").map(|&(i, _)| i).unwrap_or(5);
        let frame_line = self.static_global_indices.get("__exc_frame_line").map(|&(i, _)| i).unwrap_or(8);
        f.instruction(&GlobalGet(exc_line));
        f.instruction(&GlobalSet(frame_line));
        let snap_idx = self.func_indices.get(RT_EXC_SNAPSHOT).copied().unwrap_or(0);
        f.instruction(&Call(snap_idx));
        let stdg = self.static_global_indices.get("__exc_std_frames").map(|&(i, _)| i).unwrap_or(0);
        f.instruction(&I32Const(0));
        f.instruction(&GlobalSet(stdg));
        f.instruction(&End);
        match ret {
            Some(ValType::I64) => { f.instruction(&I64Const(0)); f.instruction(&Return); }
            Some(ValType::F64) => { f.instruction(&F64Const(0.0)); f.instruction(&Return); }
            Some(_) => { f.instruction(&I32Const(0)); f.instruction(&Return); }
            None => { f.instruction(&Return); }
        }
    }

    /// w135b：`__range_step_check(step: i64)`。
    ///
    /// Range 变量作为数组下标切片时，cjc 1.0.5 要求 step == 1，否则抛
    /// IllegalArgumentException("Illegal step N, step should be 1.")。
    /// 动态消息按 cjc 逐字拼接（N 为实际 step）。
    fn build_rt_range_step_check(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let i64s = self.func_indices.get(RT_I64_TO_STR).copied().unwrap_or(0);
        let concat = self.func_indices.get(RT_STR_CONCAT).copied().unwrap_or(0);
        let prefix = self
            .string_addresses
            .get("Illegal step ")
            .copied()
            .unwrap_or(0) as i32;
        let suffix = self
            .string_addresses
            .get(", step should be 1.")
            .copied()
            .unwrap_or(0) as i32;
        // params: 0 = step (i64); locals: 1 = msg (i32), 2 = exc (i32)
        let mut f = wasm_encoder::Function::new(vec![(2, ValType::I32)]);
        f.instruction(&LocalGet(0));
        f.instruction(&I64Const(1));
        f.instruction(&I64Ne);
        f.instruction(&If(BlockType::Empty));
        {
            // msg = "Illegal step " + str(step) + ", step should be 1."
            f.instruction(&I32Const(prefix));
            f.instruction(&LocalGet(0));
            f.instruction(&Call(i64s));
            f.instruction(&Call(concat));
            f.instruction(&I32Const(suffix));
            f.instruction(&Call(concat));
            f.instruction(&LocalSet(1));
            self.emit_raise_exc_msg_local(
                &mut f,
                2,
                1,
                "IllegalArgumentException",
                None,
            );
        }
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w143a：`__arr_copy_to_range(src, dst, src_start, dst_start, count, esize)`。
    ///
    /// cjc 1.0.5 `Array.copyTo(dst, srcStart, dstStart, count)` 实测语义：
    /// - `count < 0` → IllegalArgumentException("Negative copy length.")（优先于偏移检查）；
    /// - `count == 0` → 直接返回（不检查偏移/越界，`copyTo(dst, -1, -1, 0)` 合法）；
    /// - `count > 0` 且 `srcStart < 0 || dstStart < 0` → IndexOutOfBoundsException
    ///   ("Array negative index access.")；
    /// - `srcStart+count > src.size || dstStart+count > dst.size` → IOOB
    ///   ("Copy length out of bounds.")；
    /// - 数据搬运按 memmove 语义（WASM `memory.copy`），自拷贝/重叠安全。
    fn build_rt_arr_copy_to_range(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params: 0=src 1=dst 2=src_start 3=dst_start 4=count 5=esize
        // locals: 6=exc(i32) 7=slen(i64) 8=dlen(i64)
        let mut f = wasm_encoder::Function::new(vec![(1, ValType::I32), (2, ValType::I64)]);
        // count < 0 → IAE
        f.instruction(&LocalGet(4));
        f.instruction(&I64Const(0));
        f.instruction(&I64LtS);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc(&mut f, 6, "Negative copy length.", "IllegalArgumentException", None, false);
        f.instruction(&Return);
        f.instruction(&End);
        // count == 0 → 无操作
        f.instruction(&LocalGet(4));
        f.instruction(&I64Const(0));
        f.instruction(&I64Eq);
        f.instruction(&If(BlockType::Empty));
        f.instruction(&Return);
        f.instruction(&End);
        // src_start < 0 || dst_start < 0 → IOOB "Array negative index access."
        f.instruction(&LocalGet(2));
        f.instruction(&I64Const(0));
        f.instruction(&I64LtS);
        f.instruction(&LocalGet(3));
        f.instruction(&I64Const(0));
        f.instruction(&I64LtS);
        f.instruction(&I32Or);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc(&mut f, 6, "Array negative index access.", "IndexOutOfBoundsException", None, false);
        f.instruction(&Return);
        f.instruction(&End);
        // slen = (load(src) & MAX) as u32 → i64
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&I64ExtendI32U);
        f.instruction(&LocalSet(7));
        // dlen
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&I64ExtendI32U);
        f.instruction(&LocalSet(8));
        // 越界：src_start > slen || count > slen-src_start || dst_start > dlen || count > dlen-dst_start
        f.instruction(&LocalGet(2));
        f.instruction(&LocalGet(7));
        f.instruction(&I64GtS);
        f.instruction(&LocalGet(7));
        f.instruction(&LocalGet(2));
        f.instruction(&I64Sub);
        f.instruction(&LocalGet(4));
        f.instruction(&I64LtS);
        f.instruction(&I32Or);
        f.instruction(&LocalGet(3));
        f.instruction(&LocalGet(8));
        f.instruction(&I64GtS);
        f.instruction(&I32Or);
        f.instruction(&LocalGet(8));
        f.instruction(&LocalGet(3));
        f.instruction(&I64Sub);
        f.instruction(&LocalGet(4));
        f.instruction(&I64LtS);
        f.instruction(&I32Or);
        f.instruction(&If(BlockType::Empty));
        self.emit_raise_exc(&mut f, 6, "Copy length out of bounds.", "IndexOutOfBoundsException", None, false);
        f.instruction(&Return);
        f.instruction(&End);
        // memory.copy(dst_base + dst_start*esize, src_base + src_start*esize, count*esize)
        // dst 地址
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(1));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalGet(3));
        f.instruction(&I32WrapI64);
        f.instruction(&LocalGet(5));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        // src 地址
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalGet(2));
        f.instruction(&I32WrapI64);
        f.instruction(&LocalGet(5));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        // 长度
        f.instruction(&LocalGet(4));
        f.instruction(&I32WrapI64);
        f.instruction(&LocalGet(5));
        f.instruction(&I32Mul);
        f.instruction(&MemoryCopy { src_mem: 0, dst_mem: 0 });
        f.instruction(&End);
        f
    }

    /// w143a：`__arr_range_count(arr, start, end, step, inclusive) -> i64`。
    ///
    /// `Array.clone(Range)` 的边界核验 + 结果元素个数。cjc 1.0.5 实测：
    /// - step > 0：有效范围 `0 <= start <= end' <= size`（end' = end + inclusive），
    ///   n = ceil((end'-start)/step)（end' <= start 时为 0）；
    /// - step < 0：有效范围 `0 <= end' <= start <= size-1`（end' = end - inclusive），
    ///   n = ceil((start-end')/|step|)（start <= end' 时为 0）；
    /// - 越界统一抛 IOOB("The length of the array is N, and the range is out of bounds.")，
    ///   返回 0（守卫后调用方不再拷贝）。
    fn build_rt_arr_range_count(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let i64s = self.func_indices.get(RT_I64_TO_STR).copied().unwrap_or(0);
        let concat = self.func_indices.get(RT_STR_CONCAT).copied().unwrap_or(0);
        let prefix = self.string_addresses.get("The length of the array is ").copied().unwrap_or(0) as i32;
        let suffix = self.string_addresses.get(", and the range is out of bounds.").copied().unwrap_or(0) as i32;
        // params: 0=arr 1=start 2=end 3=step 4=inclusive → i64
        // locals: 5=size(i64) 6=boundary(i64) 7=num(i64) 8=den(i64) 9=n(i64) 10=tmp(i64) 11=msg(i32) 12=exc(i32)
        let mut f = wasm_encoder::Function::new(vec![
            (6, ValType::I64), (2, ValType::I32),
        ]);
        // size = (load(arr) & MAX) as u32 → i64
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&I64ExtendI32U);
        f.instruction(&LocalSet(5));
        // if step > 0 { 正步长分支 } else { 负步长分支 }
        f.instruction(&LocalGet(3));
        f.instruction(&I64Const(0));
        f.instruction(&I64GtS);
        f.instruction(&If(BlockType::Empty));
        {
            // boundary = end + inclusive
            f.instruction(&LocalGet(2));
            f.instruction(&LocalGet(4));
            f.instruction(&I64Add);
            f.instruction(&LocalSet(6));
            // bad = start<0 || start>boundary || boundary>size
            f.instruction(&LocalGet(1));
            f.instruction(&I64Const(0));
            f.instruction(&I64LtS);
            f.instruction(&LocalGet(1));
            f.instruction(&LocalGet(6));
            f.instruction(&I64GtS);
            f.instruction(&I32Or);
            f.instruction(&LocalGet(6));
            f.instruction(&LocalGet(5));
            f.instruction(&I64GtS);
            f.instruction(&I32Or);
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&I32Const(prefix));
                f.instruction(&LocalGet(5));
                f.instruction(&Call(i64s));
                f.instruction(&Call(concat));
                f.instruction(&I32Const(suffix));
                f.instruction(&Call(concat));
                f.instruction(&LocalSet(11));
                self.emit_raise_exc_msg_local(
                    &mut f, 12, 11, "IndexOutOfBoundsException", Some(ValType::I64),
                );
                f.instruction(&I64Const(0));
                f.instruction(&Return);
            }
            f.instruction(&End);
            // num = boundary > start ? boundary-start : 0
            f.instruction(&LocalGet(6));
            f.instruction(&LocalGet(1));
            f.instruction(&I64GtS);
            f.instruction(&If(BlockType::Result(ValType::I64)));
            f.instruction(&LocalGet(6));
            f.instruction(&LocalGet(1));
            f.instruction(&I64Sub);
            f.instruction(&Else);
            f.instruction(&I64Const(0));
            f.instruction(&End);
            f.instruction(&LocalSet(7));
            // den = step
            f.instruction(&LocalGet(3));
            f.instruction(&LocalSet(8));
            // n = num/den + (num%den != 0)
            f.instruction(&LocalGet(7));
            f.instruction(&LocalGet(8));
            f.instruction(&I64DivS);
            f.instruction(&LocalGet(7));
            f.instruction(&LocalGet(8));
            f.instruction(&I64RemS);
            f.instruction(&I64Const(0));
            f.instruction(&I64Ne);
            f.instruction(&I64ExtendI32U);
            f.instruction(&I64Add);
            f.instruction(&LocalSet(9));
            f.instruction(&LocalGet(9));
            f.instruction(&Return);
        }
        f.instruction(&Else);
        {
            // boundary = end - inclusive
            f.instruction(&LocalGet(2));
            f.instruction(&LocalGet(4));
            f.instruction(&I64Sub);
            f.instruction(&LocalSet(6));
            // bad = step==0 || start<0 || start>=size || boundary<0 || boundary>start
            f.instruction(&LocalGet(3));
            f.instruction(&I64Const(0));
            f.instruction(&I64Eq);
            f.instruction(&LocalGet(1));
            f.instruction(&I64Const(0));
            f.instruction(&I64LtS);
            f.instruction(&I32Or);
            f.instruction(&LocalGet(1));
            f.instruction(&LocalGet(5));
            f.instruction(&I64GeS);
            f.instruction(&I32Or);
            f.instruction(&LocalGet(6));
            f.instruction(&I64Const(0));
            f.instruction(&I64LtS);
            f.instruction(&I32Or);
            f.instruction(&LocalGet(6));
            f.instruction(&LocalGet(1));
            f.instruction(&I64GtS);
            f.instruction(&I32Or);
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&I32Const(prefix));
                f.instruction(&LocalGet(5));
                f.instruction(&Call(i64s));
                f.instruction(&Call(concat));
                f.instruction(&I32Const(suffix));
                f.instruction(&Call(concat));
                f.instruction(&LocalSet(11));
                self.emit_raise_exc_msg_local(
                    &mut f, 12, 11, "IndexOutOfBoundsException", Some(ValType::I64),
                );
                f.instruction(&I64Const(0));
                f.instruction(&Return);
            }
            f.instruction(&End);
            // num = start > boundary ? start-boundary : 0
            f.instruction(&LocalGet(1));
            f.instruction(&LocalGet(6));
            f.instruction(&I64GtS);
            f.instruction(&If(BlockType::Result(ValType::I64)));
            f.instruction(&LocalGet(1));
            f.instruction(&LocalGet(6));
            f.instruction(&I64Sub);
            f.instruction(&Else);
            f.instruction(&I64Const(0));
            f.instruction(&End);
            f.instruction(&LocalSet(7));
            // den = 0 - step
            f.instruction(&I64Const(0));
            f.instruction(&LocalGet(3));
            f.instruction(&I64Sub);
            f.instruction(&LocalSet(8));
            // n = num/den + (num%den != 0)
            f.instruction(&LocalGet(7));
            f.instruction(&LocalGet(8));
            f.instruction(&I64DivS);
            f.instruction(&LocalGet(7));
            f.instruction(&LocalGet(8));
            f.instruction(&I64RemS);
            f.instruction(&I64Const(0));
            f.instruction(&I64Ne);
            f.instruction(&I64ExtendI32U);
            f.instruction(&I64Add);
            f.instruction(&LocalSet(9));
            f.instruction(&LocalGet(9));
            f.instruction(&Return);
        }
        f.instruction(&End);
        f.instruction(&I64Const(0));
        f.instruction(&End);
        f
    }

    /// w67d：`__arr_slice_guard(arr: i32, start: i64, end_or_len: i64, mode: i32)`。
    /// mode=0（区间切片）：`0 <= start <= end <= size`；mode=1（`slice(start,len)`）：
    /// `start >= 0 && len >= 0 && start+len <= size`。越界时抛
    /// IndexOutOfBoundsException，消息逐字节对齐 cjc 1.0.5：
    /// - 区间：`The length of the array is {size}, and the range is out of bounds.`
    /// - 方法：`The size of Array is {size}, start is {start}, length is {len}.`
    fn build_rt_arr_slice_guard(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let i64s = self.func_indices.get(RT_I64_TO_STR).copied().unwrap_or(0);
        let concat = self.func_indices.get(RT_STR_CONCAT).copied().unwrap_or(0);
        let prefix_range = self
            .string_addresses
            .get("The length of the array is ")
            .copied()
            .unwrap_or(0) as i32;
        let suffix_range = self
            .string_addresses
            .get(", and the range is out of bounds.")
            .copied()
            .unwrap_or(0) as i32;
        let prefix_slice = self.string_addresses.get("The size of Array is ").copied().unwrap_or(0) as i32;
        let mid_start = self.string_addresses.get(", start is ").copied().unwrap_or(0) as i32;
        let mid_len = self.string_addresses.get(", length is ").copied().unwrap_or(0) as i32;
        let dot = self.string_addresses.get(".").copied().unwrap_or(0) as i32;
        // params 0=arr,1=start,2=end|len,3=mode; locals 4=i64 size,5=i32 msg,6=i32 exc
        let mut f = wasm_encoder::Function::new(vec![(1, ValType::I64), (2, ValType::I32)]);
        // size = (load(arr) & 0x7fffffff) as u32 → i64
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&I64ExtendI32U);
        f.instruction(&LocalSet(4));
        // bad = (start < 0) || (mode==0 ? (end < start || end > size)
        //                               : (len < 0 || start+len > size))
        f.instruction(&LocalGet(1));
        f.instruction(&I64Const(0));
        f.instruction(&I64LtS);
        f.instruction(&LocalGet(3));
        f.instruction(&I32Eqz);
        f.instruction(&If(BlockType::Result(ValType::I32)));
        {
            f.instruction(&LocalGet(2));
            f.instruction(&LocalGet(1));
            f.instruction(&I64LtS);
            f.instruction(&LocalGet(2));
            f.instruction(&LocalGet(4));
            f.instruction(&I64GtS);
            f.instruction(&I32Or);
        }
        f.instruction(&Else);
        {
            f.instruction(&LocalGet(2));
            f.instruction(&I64Const(0));
            f.instruction(&I64LtS);
            f.instruction(&LocalGet(1));
            f.instruction(&LocalGet(2));
            f.instruction(&I64Add);
            f.instruction(&LocalGet(4));
            f.instruction(&I64GtS);
            f.instruction(&I32Or);
        }
        f.instruction(&End);
        f.instruction(&I32Or);
        f.instruction(&If(BlockType::Empty));
        {
            // msg = mode==0 ? prefix_range : prefix_slice
            f.instruction(&LocalGet(3));
            f.instruction(&I32Eqz);
            f.instruction(&If(BlockType::Empty));
            f.instruction(&I32Const(prefix_range));
            f.instruction(&LocalSet(5));
            f.instruction(&Else);
            f.instruction(&I32Const(prefix_slice));
            f.instruction(&LocalSet(5));
            f.instruction(&End);
            // msg += str(size)
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(4));
            f.instruction(&Call(i64s));
            f.instruction(&Call(concat));
            f.instruction(&LocalSet(5));
            // mode 特定尾部
            f.instruction(&LocalGet(3));
            f.instruction(&I32Eqz);
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&LocalGet(5));
                f.instruction(&I32Const(suffix_range));
                f.instruction(&Call(concat));
                f.instruction(&LocalSet(5));
            }
            f.instruction(&Else);
            {
                f.instruction(&LocalGet(5));
                f.instruction(&I32Const(mid_start));
                f.instruction(&Call(concat));
                f.instruction(&LocalSet(5));
                f.instruction(&LocalGet(5));
                f.instruction(&LocalGet(1));
                f.instruction(&Call(i64s));
                f.instruction(&Call(concat));
                f.instruction(&LocalSet(5));
                f.instruction(&LocalGet(5));
                f.instruction(&I32Const(mid_len));
                f.instruction(&Call(concat));
                f.instruction(&LocalSet(5));
                f.instruction(&LocalGet(5));
                f.instruction(&LocalGet(2));
                f.instruction(&Call(i64s));
                f.instruction(&Call(concat));
                f.instruction(&LocalSet(5));
                f.instruction(&LocalGet(5));
                f.instruction(&I32Const(dot));
                f.instruction(&Call(concat));
                f.instruction(&LocalSet(5));
            }
            f.instruction(&End);
            self.emit_raise_exc_msg_local(&mut f, 6, 5, "IndexOutOfBoundsException", None);
        }
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w94a：HashSet 元素插入序表插入（set[16]=ord / set[20]=ocap / set[24]=ord len）。
    /// 表项为 8 字节元素槽（i64）。w99b（NFC4）：空闲槽栈（set[28] 指针 / set[32]
    /// 深度）+ 槽存活字节表（set[36] 指针，每槽 1 字节）实现「墓碑 + LIFO 复用」：
    /// 删除留下的槽按删除顺序压栈，重插时弹栈复用原槽，从而回到原插入序位置
    /// （对齐 cjc HashSet）。`key_is_i32` 为真时把 i32 键（String 元素指针）零扩展
    /// 为 i64 后存槽。
    ///
    /// `base` 为调用方预留的 8 个连续 i32 局部起始编号（base..=base+7）：
    /// 0=ord 1=len 2=cap 3=free 4=top 5=alive 6=tmp 7=idx。
    fn emit_hashset_ord_append(
        &self,
        f: &mut wasm_encoder::Function,
        key_is_i32: bool,
        base: u32,
    ) {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
        let (t_ord, t_len, t_cap, t_free, t_top, t_alive, t_tmp, t_idx) =
            (base, base + 1, base + 2, base + 3, base + 4, base + 5, base + 6, base + 7);
        // ord = set[16]
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(16, 2))); f.instruction(&LocalSet(t_ord));
        // if ord == 0 → 初始分配：ord 16 项、alive 16 字节、free 栈 16 项
        f.instruction(&LocalGet(t_ord)); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(128)); f.instruction(&Call(alloc_idx)); f.instruction(&LocalSet(t_ord));
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(t_ord)); f.instruction(&I32Store(mem(16, 2)));
        f.instruction(&I32Const(16)); f.instruction(&Call(alloc_idx)); f.instruction(&LocalSet(t_alive));
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(t_alive)); f.instruction(&I32Store(mem(36, 2)));
        f.instruction(&I32Const(64)); f.instruction(&Call(alloc_idx)); f.instruction(&LocalSet(t_free));
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(t_free)); f.instruction(&I32Store(mem(28, 2)));
        f.instruction(&LocalGet(0)); f.instruction(&I32Const(16)); f.instruction(&I32Store(mem(20, 2)));
        f.instruction(&LocalGet(0)); f.instruction(&I32Const(0)); f.instruction(&I32Store(mem(24, 2)));
        f.instruction(&LocalGet(0)); f.instruction(&I32Const(0)); f.instruction(&I32Store(mem(32, 2)));
        // 清零 alive[0..16)
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(t_idx));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(t_idx)); f.instruction(&I32Const(16)); f.instruction(&I32GeU);
        f.instruction(&BrIf(1));
        f.instruction(&LocalGet(t_alive)); f.instruction(&LocalGet(t_idx)); f.instruction(&I32Add);
        f.instruction(&I32Const(0)); f.instruction(&I32Store8(mem(0, 0)));
        f.instruction(&LocalGet(t_idx)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(t_idx));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        // len = set[24]; cap = set[20]; alive = set[36]; free = set[28]; top = set[32]
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(24, 2))); f.instruction(&LocalSet(t_len));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(20, 2))); f.instruction(&LocalSet(t_cap));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(36, 2))); f.instruction(&LocalSet(t_alive));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(28, 2))); f.instruction(&LocalSet(t_free));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(32, 2))); f.instruction(&LocalSet(t_top));
        // if len >= cap → 翻倍扩容
        f.instruction(&LocalGet(t_len)); f.instruction(&LocalGet(t_cap)); f.instruction(&I32GeU);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        // cap = cap * 2
        f.instruction(&LocalGet(t_cap)); f.instruction(&I32Const(2)); f.instruction(&I32Mul); f.instruction(&LocalSet(t_cap));
        // new ord = alloc(cap*8); memory.copy(new, ord, len*8)
        f.instruction(&LocalGet(t_cap)); f.instruction(&I32Const(8)); f.instruction(&I32Mul);
        f.instruction(&Call(alloc_idx)); f.instruction(&LocalSet(t_tmp));
        f.instruction(&LocalGet(t_tmp)); f.instruction(&LocalGet(t_ord));
        f.instruction(&LocalGet(t_len)); f.instruction(&I32Const(8)); f.instruction(&I32Mul);
        f.instruction(&MemoryCopy { src_mem: 0, dst_mem: 0 });
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(t_tmp)); f.instruction(&I32Store(mem(16, 2)));
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(t_cap)); f.instruction(&I32Store(mem(20, 2)));
        f.instruction(&LocalGet(t_tmp)); f.instruction(&LocalSet(t_ord));
        // new alive = alloc(cap); 清零后从旧 alive 拷贝 cap/2 字节
        f.instruction(&LocalGet(t_cap)); f.instruction(&Call(alloc_idx)); f.instruction(&LocalSet(t_tmp));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(t_idx));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(t_idx)); f.instruction(&LocalGet(t_cap)); f.instruction(&I32GeU);
        f.instruction(&BrIf(1));
        f.instruction(&LocalGet(t_tmp)); f.instruction(&LocalGet(t_idx)); f.instruction(&I32Add);
        f.instruction(&I32Const(0)); f.instruction(&I32Store8(mem(0, 0)));
        f.instruction(&LocalGet(t_idx)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(t_idx));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(t_tmp)); f.instruction(&LocalGet(t_alive));
        f.instruction(&LocalGet(t_cap)); f.instruction(&I32Const(1)); f.instruction(&I32ShrU);
        f.instruction(&MemoryCopy { src_mem: 0, dst_mem: 0 });
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(t_tmp)); f.instruction(&I32Store(mem(36, 2)));
        f.instruction(&LocalGet(t_tmp)); f.instruction(&LocalSet(t_alive));
        // new free = alloc(cap*4); memory.copy(new, free, top*4)
        f.instruction(&LocalGet(t_cap)); f.instruction(&I32Const(4)); f.instruction(&I32Mul);
        f.instruction(&Call(alloc_idx)); f.instruction(&LocalSet(t_tmp));
        f.instruction(&LocalGet(t_tmp)); f.instruction(&LocalGet(t_free));
        f.instruction(&LocalGet(t_top)); f.instruction(&I32Const(4)); f.instruction(&I32Mul);
        f.instruction(&MemoryCopy { src_mem: 0, dst_mem: 0 });
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(t_tmp)); f.instruction(&I32Store(mem(28, 2)));
        f.instruction(&LocalGet(t_tmp)); f.instruction(&LocalSet(t_free));
        f.instruction(&End);
        // 空闲槽栈非空 → LIFO 复用；否则追加到表尾
        f.instruction(&LocalGet(t_top)); f.instruction(&I32Const(0)); f.instruction(&I32GtU);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(t_top)); f.instruction(&I32Const(1)); f.instruction(&I32Sub); f.instruction(&LocalSet(t_top));
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(t_top)); f.instruction(&I32Store(mem(32, 2)));
        f.instruction(&LocalGet(t_free)); f.instruction(&LocalGet(t_top)); f.instruction(&I32Const(4)); f.instruction(&I32Mul);
        f.instruction(&I32Add); f.instruction(&I32Load(mem(0, 2))); f.instruction(&LocalSet(t_idx));
        f.instruction(&Else);
        f.instruction(&LocalGet(t_len)); f.instruction(&LocalSet(t_idx));
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(t_len));
        f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&I32Store(mem(24, 2)));
        f.instruction(&End);
        // ord[idx] = val
        f.instruction(&LocalGet(t_ord)); f.instruction(&LocalGet(t_idx));
        f.instruction(&I32Const(8)); f.instruction(&I32Mul); f.instruction(&I32Add);
        f.instruction(&LocalGet(1));
        if key_is_i32 {
            f.instruction(&I64ExtendI32U);
        }
        f.instruction(&I64Store(mem(0, 3)));
        // alive[idx] = 1
        f.instruction(&LocalGet(t_alive)); f.instruction(&LocalGet(t_idx)); f.instruction(&I32Add);
        f.instruction(&I32Const(1)); f.instruction(&I32Store8(mem(0, 0)));
    }

    /// w99b（NFC4）：HashSet 插入序表删除。在 [0, ord len) 中定位存活且与 key
    /// 相等的槽，置存活字节 0 并把槽号压入空闲栈（LIFO 复用）。约定 set=局部 0、
    /// key=局部 1；`base` 为 8 个连续 i32 临时局部（0=ord 1=len 2=i 3=alive
    /// 4=free 5=top 6=addr 7=tmp）。比较方式由 `cmp` 决定。
    fn emit_hashset_ord_remove(
        &self,
        f: &mut wasm_encoder::Function,
        key_is_i32: bool,
        cmp: HashsetOrdCmp,
        base: u32,
    ) {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let (t_ord, t_len, t_i, t_alive, t_free, t_top, t_addr, t_tmp) =
            (base, base + 1, base + 2, base + 3, base + 4, base + 5, base + 6, base + 7);
        // ord = set[16]；未分配则无线可删（Block 包裹使本助手保持统一控制流，
        // 避免在返回 i32 的调用方函数体中用无值 Return）。
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(16, 2))); f.instruction(&LocalSet(t_ord));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(t_ord)); f.instruction(&I32Eqz); f.instruction(&BrIf(0));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(24, 2))); f.instruction(&LocalSet(t_len));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(36, 2))); f.instruction(&LocalSet(t_alive));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(28, 2))); f.instruction(&LocalSet(t_free));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(32, 2))); f.instruction(&LocalSet(t_top));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(t_i));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(t_i)); f.instruction(&LocalGet(t_len)); f.instruction(&I32GeU);
        f.instruction(&BrIf(1));
        // if alive[i] != 0 且 eq(ord[i], key) → 删除
        f.instruction(&LocalGet(t_alive)); f.instruction(&LocalGet(t_i)); f.instruction(&I32Add);
        f.instruction(&I32Load8U(mem(0, 0)));
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(t_ord)); f.instruction(&LocalGet(t_i));
        f.instruction(&I32Const(8)); f.instruction(&I32Mul); f.instruction(&I32Add);
        f.instruction(&LocalSet(t_addr));
        // 比较：I64 直接比较；Str/Struct 把 ord[i] 指针与 key 比较
        f.instruction(&LocalGet(t_addr)); f.instruction(&I64Load(mem(0, 3)));
        match cmp {
            HashsetOrdCmp::I64 => {
                f.instruction(&LocalGet(1));
                f.instruction(&I64Eq);
            }
            HashsetOrdCmp::Str(str_eq_idx) => {
                f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(1));
                if key_is_i32 {
                    // key 已是 i32 指针
                } else {
                    f.instruction(&I32WrapI64);
                }
                f.instruction(&Call(str_eq_idx));
            }
            HashsetOrdCmp::Struct { eq_ty, eq_local } => {
                f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(1));
                if key_is_i32 {
                } else {
                    f.instruction(&I32WrapI64);
                }
                f.instruction(&LocalGet(eq_local));
                f.instruction(&CallIndirect { type_index: eq_ty, table_index: 0 });
            }
        }
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            // alive[i] = 0
            f.instruction(&LocalGet(t_alive)); f.instruction(&LocalGet(t_i)); f.instruction(&I32Add);
            f.instruction(&I32Const(0)); f.instruction(&I32Store8(mem(0, 0)));
            // free[top] = i; top++
            f.instruction(&LocalGet(t_free)); f.instruction(&LocalGet(t_top));
            f.instruction(&I32Const(4)); f.instruction(&I32Mul); f.instruction(&I32Add);
            f.instruction(&LocalGet(t_i)); f.instruction(&I32Store(mem(0, 2)));
            f.instruction(&LocalGet(t_top)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
            f.instruction(&LocalSet(t_top));
            f.instruction(&LocalGet(0)); f.instruction(&LocalGet(t_top)); f.instruction(&I32Store(mem(32, 2)));
            f.instruction(&Br(3));
        }
        f.instruction(&End);
        f.instruction(&End);
        // i++
        f.instruction(&LocalGet(t_i)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(t_i));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
    }

    /// w67d：`__hashset_add_struct(set: i32, val: i64, hash: i64, eq_fn: i32) -> i32`。
    ///
    /// HashSet 桶布局 `[val:i64 @0][occupied:i32 @8]`（stride 12），头部
    /// `[size@0][cap@4][buckets@8][modCount@12]`。先按负载因子扩容（自己的复制式
    /// grow，仅搬运占用项，不改哈希位置——查找用全表扫描，位置无关），再全表
    /// 用元素 `operator ==` 判定重复，未重复则按 hash 探测插入。返回 1=已插入，
    /// 0=已存在。
    fn build_rt_hashset_add_struct(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
        let eq_ty = self.find_or_create_func_type_idx(&[ValType::I32, ValType::I32], &[ValType::I32]);
        // locals 4..18（均为 i32）：
        // 4=cap 5=buckets 6=i 7=entry 8=idx/target 9=size 10=newcap 11=newbuckets
        // 12=j 13=old_buckets；14..18 供 w94a 插入序表追加使用。
        // w99b（NFC4）：扩展至 14..21 供空闲槽 LIFO 复用的插入助手使用。
        // w147b：params 追加 4=hash_fn。为保持既有局部号（4..21）不变，原局部 4
        // 改由可写形参槽 4 承载；hash_fn 先拷到 22；23（i64）= 桶内存键哈希。
        let hash_ty = self.find_or_create_func_type_idx(&[ValType::I32], &[ValType::I64]);
        let mut f = wasm_encoder::Function::new(vec![
            (17, ValType::I32), (1, ValType::I32), (1, ValType::I64),
        ]);
        f.instruction(&LocalGet(4)); f.instruction(&LocalSet(22));
        // cap / size
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalSet(4));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(9));
        // if (size + 1) * 4 >= cap * 3 → grow
        f.instruction(&LocalGet(9));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&I32Const(4));
        f.instruction(&I32Mul);
        f.instruction(&LocalGet(4));
        f.instruction(&I32Const(3));
        f.instruction(&I32Mul);
        f.instruction(&I32GeU);
        f.instruction(&If(BlockType::Empty));
        {
            // newcap = cap * 2
            f.instruction(&LocalGet(4));
            f.instruction(&I32Const(2));
            f.instruction(&I32Mul);
            f.instruction(&LocalSet(10));
            // newbuckets = alloc(newcap * 12)
            f.instruction(&LocalGet(10));
            f.instruction(&I32Const(12));
            f.instruction(&I32Mul);
            f.instruction(&Call(alloc_idx));
            f.instruction(&LocalSet(11));
            // 清零 newcap*12 字节
            f.instruction(&I32Const(0));
            f.instruction(&LocalSet(6));
            f.instruction(&Block(BlockType::Empty));
            f.instruction(&Loop(BlockType::Empty));
            f.instruction(&LocalGet(6));
            f.instruction(&LocalGet(10));
            f.instruction(&I32Const(12));
            f.instruction(&I32Mul);
            f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(11));
            f.instruction(&LocalGet(6));
            f.instruction(&I32Add);
            f.instruction(&I32Const(0));
            f.instruction(&I32Store8(mem(0, 0)));
            f.instruction(&LocalGet(6));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(6));
            f.instruction(&Br(0));
            f.instruction(&End);
            f.instruction(&End);
            // old_buckets
            f.instruction(&LocalGet(0));
            f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&LocalSet(13));
            // j = 0
            f.instruction(&I32Const(0));
            f.instruction(&LocalSet(12));
            // i = 0
            f.instruction(&I32Const(0));
            f.instruction(&LocalSet(6));
            f.instruction(&Block(BlockType::Empty));
            f.instruction(&Loop(BlockType::Empty));
            {
                // if i >= cap → break
                f.instruction(&LocalGet(6));
                f.instruction(&LocalGet(4));
                f.instruction(&I32GeU);
                f.instruction(&BrIf(1));
                // entry = old + i*12
                f.instruction(&LocalGet(13));
                f.instruction(&LocalGet(6));
                f.instruction(&I32Const(12));
                f.instruction(&I32Mul);
                f.instruction(&I32Add);
                f.instruction(&LocalSet(7));
                // if occupied → copy to newbuckets[j]
                f.instruction(&LocalGet(7));
                f.instruction(&I32Load(mem(8, 2)));
                f.instruction(&If(BlockType::Empty));
                {
                    f.instruction(&LocalGet(11));
                    f.instruction(&LocalGet(12));
                    f.instruction(&I32Const(12));
                    f.instruction(&I32Mul);
                    f.instruction(&I32Add);
                    f.instruction(&LocalSet(8));
                    f.instruction(&LocalGet(8));
                    f.instruction(&LocalGet(7));
                    f.instruction(&I64Load(mem(0, 3)));
                    f.instruction(&I64Store(mem(0, 3)));
                    f.instruction(&LocalGet(8));
                    f.instruction(&I32Const(1));
                    f.instruction(&I32Store(mem(8, 2)));
                    f.instruction(&LocalGet(12));
                    f.instruction(&I32Const(1));
                    f.instruction(&I32Add);
                    f.instruction(&LocalSet(12));
                }
                f.instruction(&End);
                // i++
                f.instruction(&LocalGet(6));
                f.instruction(&I32Const(1));
                f.instruction(&I32Add);
                f.instruction(&LocalSet(6));
                f.instruction(&Br(0));
            }
            f.instruction(&End);
            f.instruction(&End);
            // 写回 cap / buckets
            f.instruction(&LocalGet(0));
            f.instruction(&LocalGet(10));
            f.instruction(&I32Store(mem(4, 2)));
            f.instruction(&LocalGet(0));
            f.instruction(&LocalGet(11));
            f.instruction(&I32Store(mem(8, 2)));
        }
        f.instruction(&End);
        // 刷新 cap / buckets
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalSet(4));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalSet(5));
        // 全表扫描：eq(entry_val, val) → 已存在，返回 0
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(6));
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            f.instruction(&LocalGet(6));
            f.instruction(&LocalGet(4));
            f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(6));
            f.instruction(&I32Const(12));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(7));
            f.instruction(&LocalGet(7));
            f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&If(BlockType::Empty));
            {
                // w147b：stored_hash = hash_fn(entry val)；相等才派发 operator ==
                // （cjc：== 为真但 hashCode 不同的键视为不同入口，继续探测插入）。
                f.instruction(&LocalGet(7));
                f.instruction(&I64Load(mem(0, 3)));
                f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(22));
                f.instruction(&CallIndirect { type_index: hash_ty, table_index: 0 });
                f.instruction(&LocalSet(23));
                f.instruction(&LocalGet(23));
                f.instruction(&LocalGet(2));
                f.instruction(&I64Eq);
                f.instruction(&If(BlockType::Empty));
                {
                    f.instruction(&LocalGet(7));
                    f.instruction(&I64Load(mem(0, 3)));
                    f.instruction(&I32WrapI64);
                    f.instruction(&LocalGet(1));
                    f.instruction(&I32WrapI64);
                    f.instruction(&LocalGet(3));
                    f.instruction(&CallIndirect { type_index: eq_ty, table_index: 0 });
                    f.instruction(&If(BlockType::Empty));
                    f.instruction(&I32Const(0));
                    f.instruction(&Return);
                    f.instruction(&End);
                }
                f.instruction(&End);
            }
            f.instruction(&End);
            f.instruction(&LocalGet(6));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(6));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        // 插入：idx = (hash & 0x7fffffff) % cap，线性探测首个空槽
        f.instruction(&LocalGet(2));
        f.instruction(&I32WrapI64);
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&LocalGet(4));
        f.instruction(&I32RemU);
        f.instruction(&LocalSet(8));
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(8));
            f.instruction(&I32Const(12));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(7));
            f.instruction(&LocalGet(7));
            f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&I32Eqz);
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&LocalGet(7));
                f.instruction(&LocalGet(1));
                f.instruction(&I64Store(mem(0, 3)));
                f.instruction(&LocalGet(7));
                f.instruction(&I32Const(1));
                f.instruction(&I32Store(mem(8, 2)));
                f.instruction(&LocalGet(0));
                f.instruction(&LocalGet(0));
                f.instruction(&I32Load(mem(0, 2)));
                f.instruction(&I32Const(1));
                f.instruction(&I32Add);
                f.instruction(&I32Store(mem(0, 2)));
                // w94a：新元素追加到插入序表（cjc 迭代顺序）
                self.emit_hashset_ord_append(&mut f, false, 14);
                f.instruction(&I32Const(1));
                f.instruction(&Return);
            }
            f.instruction(&End);
            f.instruction(&LocalGet(8));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(4));
            f.instruction(&I32RemU);
            f.instruction(&LocalSet(8));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&I32Const(0));
        f.instruction(&End);
        f
    }

    /// w67d：`__hashset_contains_struct(set, val, eq_fn) -> i32`（remove=false）/
    /// `__hashset_remove_struct(set, val, eq_fn) -> i32`（remove=true）——
    /// 全表扫描按元素 `operator ==` 匹配；remove 时清占用位并递减 size。
    fn build_rt_hashset_find_struct(&self, remove: bool) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let eq_ty = self.find_or_create_func_type_idx(&[ValType::I32, ValType::I32], &[ValType::I32]);
        // params 0=set,1=val,2=eq; locals 3=cap,4=buckets,5=i,6=entry
        // w99b（NFC4）：7..14 供插入序表删除助手使用。
        let mut f = wasm_encoder::Function::new(vec![(12, ValType::I32)]);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalSet(3));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(5));
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            f.instruction(&LocalGet(5));
            f.instruction(&LocalGet(3));
            f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(4));
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(12));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(6));
            f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&LocalGet(6));
                f.instruction(&I64Load(mem(0, 3)));
                f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(1));
                f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(2));
                f.instruction(&CallIndirect { type_index: eq_ty, table_index: 0 });
                f.instruction(&If(BlockType::Empty));
                {
                    if remove {
                        f.instruction(&LocalGet(6));
                        f.instruction(&I32Const(0));
                        f.instruction(&I32Store(mem(8, 2)));
                        f.instruction(&LocalGet(0));
                        f.instruction(&LocalGet(0));
                        f.instruction(&I32Load(mem(0, 2)));
                        f.instruction(&I32Const(1));
                        f.instruction(&I32Sub);
                        f.instruction(&I32Store(mem(0, 2)));
                        // w99b（NFC4）：从插入序表移除该键并把槽号压入空闲栈
                        // （LIFO 复用，重插回到原插入序位置）；eq 函数为参数 2。
                        self.emit_hashset_ord_remove(
                            &mut f, false,
                            HashsetOrdCmp::Struct { eq_ty, eq_local: 2 }, 7,
                        );
                    }
                    f.instruction(&I32Const(1));
                    f.instruction(&Return);
                }
                f.instruction(&End);
            }
            f.instruction(&End);
            f.instruction(&LocalGet(5));
            f.instruction(&I32Const(1));
            f.instruction(&I32Add);
            f.instruction(&LocalSet(5));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&I32Const(0));
        f.instruction(&End);
        f
    }

    /// w72a（D5）：`__hashmap_put_struct(map, key, val, hash, eq_fn)` ——
    /// HashMap 以「实现 Hashable 的 struct」为键时的插入/更新。键槽存对象指针
    /// （i64 低 32 位），相等判定经 `call_indirect` 派发到用户 `operator ==`；
    /// 先全表扫描（键指针不同但 operator == 相等即视为同键），命中则更新值，
    /// 否则按用户 hash 探测插入新桶（20 字节桶：status@0/key@4/val@12），
    /// 并维护 w61a 头（size@0/modCount@12）与 w69d 插入序键表（map+16/24）。
    fn build_rt_hashmap_put_struct(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let grow_idx = self.func_indices.get(RT_HASHMAP_GROW).copied().unwrap_or(0);
        let eq_ty = self.find_or_create_func_type_idx(&[ValType::I32, ValType::I32], &[ValType::I32]);
        let hash_ty = self.find_or_create_func_type_idx(&[ValType::I32], &[ValType::I64]);
        // params 0=map,1=key,2=val,3=hash,4=eq,5=hash_fn。原局部 5（cap）改由可写
        // 形参槽 5 承载以保持 6..14 不变；15=桶内存键哈希(i64)；16=hash_fn 拷贝(i32)。
        let mut f = wasm_encoder::Function::new(vec![
            (9, ValType::I32), (1, ValType::I64), (1, ValType::I32),
        ]);
        f.instruction(&LocalGet(5)); f.instruction(&LocalSet(16));
        // 负载因子扩容
        f.instruction(&LocalGet(0));
        f.instruction(&Call(grow_idx));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2))); f.instruction(&LocalSet(5));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(8, 2))); f.instruction(&LocalSet(6));
        // 全表扫描：operator == 命中则更新值后返回
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(7));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(7)); f.instruction(&LocalGet(5)); f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(6)); f.instruction(&LocalGet(7)); f.instruction(&I32Const(20));
            f.instruction(&I32Mul); f.instruction(&I32Add); f.instruction(&LocalSet(8));
            f.instruction(&LocalGet(8)); f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&I32Const(1)); f.instruction(&I32Eq);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                // w147b：stored_hash = hash_fn(entry key)；相等才派发 operator ==
                // （cjc：== 为真但 hashCode 不同的键作为新入口插入）。
                f.instruction(&LocalGet(8)); f.instruction(&I64Load(mem(4, 3))); f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(16));
                f.instruction(&CallIndirect { type_index: hash_ty, table_index: 0 });
                f.instruction(&LocalSet(15));
                f.instruction(&LocalGet(15)); f.instruction(&LocalGet(3)); f.instruction(&I64Eq);
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                {
                    f.instruction(&LocalGet(8)); f.instruction(&I64Load(mem(4, 3))); f.instruction(&I32WrapI64);
                    f.instruction(&LocalGet(1)); f.instruction(&I32WrapI64);
                    f.instruction(&LocalGet(4));
                    f.instruction(&CallIndirect { type_index: eq_ty, table_index: 0 });
                    f.instruction(&If(wasm_encoder::BlockType::Empty));
                    {
                        f.instruction(&LocalGet(8)); f.instruction(&LocalGet(2));
                        f.instruction(&I64Store(mem(12, 3)));
                        f.instruction(&Return);
                    }
                    f.instruction(&End);
                }
                f.instruction(&End);
            }
            f.instruction(&End);
            f.instruction(&LocalGet(7)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
            f.instruction(&LocalSet(7));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        // 未命中：idx = (hash & 0x7fffffff) % cap，线性探测首个空桶
        f.instruction(&LocalGet(3)); f.instruction(&I32WrapI64);
        f.instruction(&I32Const(0x7fffffff)); f.instruction(&I32And);
        f.instruction(&LocalGet(5)); f.instruction(&I32RemU); f.instruction(&LocalSet(7));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(6)); f.instruction(&LocalGet(7)); f.instruction(&I32Const(20));
            f.instruction(&I32Mul); f.instruction(&I32Add); f.instruction(&LocalSet(8));
            f.instruction(&LocalGet(8)); f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&I32Eqz);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&LocalGet(8)); f.instruction(&I32Const(1)); f.instruction(&I32Store(mem(0, 2)));
                f.instruction(&LocalGet(8)); f.instruction(&LocalGet(1)); f.instruction(&I64Store(mem(4, 3)));
                f.instruction(&LocalGet(8)); f.instruction(&LocalGet(2)); f.instruction(&I64Store(mem(12, 3)));
                f.instruction(&LocalGet(0)); f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
                f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&I32Store(mem(0, 2)));
                f.instruction(&LocalGet(0)); f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(12, 2)));
                f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&I32Store(mem(12, 2)));
                self.emit_hashmap_ord_append(&mut f, false);
                f.instruction(&Return);
            }
            f.instruction(&End);
            f.instruction(&LocalGet(7)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
            f.instruction(&LocalGet(5)); f.instruction(&I32RemU); f.instruction(&LocalSet(7));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w72a（D5）：`__hashmap_get_struct(map, key, eq_fn) -> i64`（remove=false）/
    /// `__hashmap_remove_struct(map, key, eq_fn) -> i64`（remove=true）——
    /// 全表扫描按键 `operator ==` 匹配；remove 时清占用位、递减 size、modCount++。
    fn build_rt_hashmap_find_struct_i64(&self, remove: bool) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let eq_ty = self.find_or_create_func_type_idx(&[ValType::I32, ValType::I32], &[ValType::I32]);
        // params 0=map,1=key,2=eq；locals 3=cap,4=buckets,5=i,6=entry (i32)，7=res (i64)
        let mut f = wasm_encoder::Function::new(vec![(4, ValType::I32), (1, ValType::I64)]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2))); f.instruction(&LocalSet(3));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(8, 2))); f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(5));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(5)); f.instruction(&LocalGet(3)); f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(4)); f.instruction(&LocalGet(5)); f.instruction(&I32Const(20));
            f.instruction(&I32Mul); f.instruction(&I32Add); f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(6)); f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&I32Const(1)); f.instruction(&I32Eq);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&LocalGet(6)); f.instruction(&I64Load(mem(4, 3))); f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(1)); f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(2));
                f.instruction(&CallIndirect { type_index: eq_ty, table_index: 0 });
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                {
                    if remove {
                        f.instruction(&LocalGet(6)); f.instruction(&I64Load(mem(12, 3)));
                        f.instruction(&LocalSet(7));
                        f.instruction(&LocalGet(6)); f.instruction(&I32Const(0)); f.instruction(&I32Store(mem(0, 2)));
                        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
                        f.instruction(&I32Const(1)); f.instruction(&I32Sub); f.instruction(&I32Store(mem(0, 2)));
                        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(12, 2)));
                        f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&I32Store(mem(12, 2)));
                        f.instruction(&LocalGet(7));
                        f.instruction(&Return);
                    } else {
                        f.instruction(&LocalGet(6)); f.instruction(&I64Load(mem(12, 3)));
                        f.instruction(&Return);
                    }
                }
                f.instruction(&End);
            }
            f.instruction(&End);
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
            f.instruction(&LocalSet(5));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&I64Const(0));
        f.instruction(&End);
        f
    }

    /// w72a（D5）：`__hashmap_contains_struct(map, key, eq_fn) -> i32` ——
    /// 全表扫描按键 `operator ==` 判定存在性。
    fn build_rt_hashmap_contains_struct(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let eq_ty = self.find_or_create_func_type_idx(&[ValType::I32, ValType::I32], &[ValType::I32]);
        // params 0=map,1=key,2=eq；locals 3=cap,4=buckets,5=i,6=entry
        let mut f = wasm_encoder::Function::new(vec![(4, ValType::I32)]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2))); f.instruction(&LocalSet(3));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(8, 2))); f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(5));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(5)); f.instruction(&LocalGet(3)); f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(4)); f.instruction(&LocalGet(5)); f.instruction(&I32Const(20));
            f.instruction(&I32Mul); f.instruction(&I32Add); f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(6)); f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&I32Const(1)); f.instruction(&I32Eq);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&LocalGet(6)); f.instruction(&I64Load(mem(4, 3))); f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(1)); f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(2));
                f.instruction(&CallIndirect { type_index: eq_ty, table_index: 0 });
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                {
                    f.instruction(&I32Const(1));
                    f.instruction(&Return);
                }
                f.instruction(&End);
            }
            f.instruction(&End);
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
            f.instruction(&LocalSet(5));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&I32Const(0));
        f.instruction(&End);
        f
    }

    /// w146b：`__hashmap_struct_hashop(map, key, hash, hash_fn, eq_fn, mode) -> i64`
    /// —— 用户键桶查找的 hashCode 预筛版本：逐占用桶先以 `call_indirect(hash_fn)`
    /// 计算桶内存键的哈希，等于查询键哈希才派发 `operator ==`；命中返回桶地址
    /// （0=未命中）。mode 0=contains、1=get、2=remove（命中时清占用位并递减 size/
    /// 递增 modCount，值槽保留供调用方读取）。
    fn build_rt_hashmap_struct_hashop(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let hash_ty = self.find_or_create_func_type_idx(&[ValType::I32], &[ValType::I64]);
        let eq_ty = self.find_or_create_func_type_idx(&[ValType::I32, ValType::I32], &[ValType::I32]);
        // params 0=map,1=key,2=hash,3=hash_fn,4=eq_fn,5=mode；
        // locals 6=cap,7=buckets,8=i,9=entry；10=stored_hash(i64)
        let mut f = wasm_encoder::Function::new(vec![(4, ValType::I32), (1, ValType::I64)]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2))); f.instruction(&LocalSet(6));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(8, 2))); f.instruction(&LocalSet(7));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(8));
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            f.instruction(&LocalGet(8)); f.instruction(&LocalGet(6)); f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(7)); f.instruction(&LocalGet(8)); f.instruction(&I32Const(20));
            f.instruction(&I32Mul); f.instruction(&I32Add); f.instruction(&LocalSet(9));
            f.instruction(&LocalGet(9)); f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&I32Const(1)); f.instruction(&I32Eq);
            f.instruction(&If(BlockType::Empty));
            {
                // stored_hash = hash_fn(i32.wrap(bucket key))
                f.instruction(&LocalGet(9)); f.instruction(&I64Load(mem(4, 3))); f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(3));
                f.instruction(&CallIndirect { type_index: hash_ty, table_index: 0 });
                f.instruction(&LocalSet(10));
                f.instruction(&LocalGet(10)); f.instruction(&LocalGet(2)); f.instruction(&I64Eq);
                f.instruction(&If(BlockType::Empty));
                {
                    f.instruction(&LocalGet(9)); f.instruction(&I64Load(mem(4, 3))); f.instruction(&I32WrapI64);
                    f.instruction(&LocalGet(1)); f.instruction(&I32WrapI64);
                    f.instruction(&LocalGet(4));
                    f.instruction(&CallIndirect { type_index: eq_ty, table_index: 0 });
                    f.instruction(&If(BlockType::Empty));
                    {
                        // mode == 2 → remove：清占用位、size--、modCount++
                        f.instruction(&LocalGet(5)); f.instruction(&I32Const(2)); f.instruction(&I32Eq);
                        f.instruction(&If(BlockType::Empty));
                        {
                            f.instruction(&LocalGet(9)); f.instruction(&I32Const(0));
                            f.instruction(&I32Store(mem(0, 2)));
                            f.instruction(&LocalGet(0)); f.instruction(&LocalGet(0));
                            f.instruction(&I32Load(mem(0, 2)));
                            f.instruction(&I32Const(1)); f.instruction(&I32Sub);
                            f.instruction(&I32Store(mem(0, 2)));
                            f.instruction(&LocalGet(0)); f.instruction(&LocalGet(0));
                            f.instruction(&I32Load(mem(12, 2)));
                            f.instruction(&I32Const(1)); f.instruction(&I32Add);
                            f.instruction(&I32Store(mem(12, 2)));
                        }
                        f.instruction(&End);
                        f.instruction(&LocalGet(9)); f.instruction(&I64ExtendI32U); f.instruction(&Return);
                    }
                    f.instruction(&End);
                }
                f.instruction(&End);
            }
            f.instruction(&End);
            f.instruction(&LocalGet(8)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
            f.instruction(&LocalSet(8));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&I64Const(0));
        f.instruction(&End);
        f
    }

    /// w146b：`__hashset_struct_hashop(set, val, hash, hash_fn, eq_fn, mode) -> i64`
    /// —— HashSet 用户元素桶查找的 hashCode 预筛版本。桶布局
    /// `[val:i64 @0][occupied:i32 @8]`（步长 12）；命中返回桶地址（0=未命中）。
    /// mode 0=contains、2=remove（清占用位、递减 size、同步插入序表）。
    fn build_rt_hashset_struct_hashop(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let hash_ty = self.find_or_create_func_type_idx(&[ValType::I32], &[ValType::I64]);
        let eq_ty = self.find_or_create_func_type_idx(&[ValType::I32, ValType::I32], &[ValType::I32]);
        // params 0=set,1=val,2=hash,3=hash_fn,4=eq_fn,5=mode；
        // locals 6=cap,7=buckets,8=i,9=entry；10..17=ord_remove scratch；18=stored_hash(i64)
        let mut f = wasm_encoder::Function::new(vec![(12, ValType::I32), (1, ValType::I64)]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2))); f.instruction(&LocalSet(6));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(8, 2))); f.instruction(&LocalSet(7));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(8));
        f.instruction(&Block(BlockType::Empty));
        f.instruction(&Loop(BlockType::Empty));
        {
            f.instruction(&LocalGet(8)); f.instruction(&LocalGet(6)); f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(7)); f.instruction(&LocalGet(8)); f.instruction(&I32Const(12));
            f.instruction(&I32Mul); f.instruction(&I32Add); f.instruction(&LocalSet(9));
            f.instruction(&LocalGet(9)); f.instruction(&I32Load(mem(8, 2)));
            f.instruction(&If(BlockType::Empty));
            {
                f.instruction(&LocalGet(9)); f.instruction(&I64Load(mem(0, 3))); f.instruction(&I32WrapI64);
                f.instruction(&LocalGet(3));
                f.instruction(&CallIndirect { type_index: hash_ty, table_index: 0 });
                f.instruction(&LocalSet(18));
                f.instruction(&LocalGet(18)); f.instruction(&LocalGet(2)); f.instruction(&I64Eq);
                f.instruction(&If(BlockType::Empty));
                {
                    f.instruction(&LocalGet(9)); f.instruction(&I64Load(mem(0, 3))); f.instruction(&I32WrapI64);
                    f.instruction(&LocalGet(1)); f.instruction(&I32WrapI64);
                    f.instruction(&LocalGet(4));
                    f.instruction(&CallIndirect { type_index: eq_ty, table_index: 0 });
                    f.instruction(&If(BlockType::Empty));
                    {
                        // mode == 2 → remove：清占用位、size--、同步插入序表
                        f.instruction(&LocalGet(5)); f.instruction(&I32Const(2)); f.instruction(&I32Eq);
                        f.instruction(&If(BlockType::Empty));
                        {
                            f.instruction(&LocalGet(9)); f.instruction(&I32Const(0));
                            f.instruction(&I32Store(mem(8, 2)));
                            f.instruction(&LocalGet(0)); f.instruction(&LocalGet(0));
                            f.instruction(&I32Load(mem(0, 2)));
                            f.instruction(&I32Const(1)); f.instruction(&I32Sub);
                            f.instruction(&I32Store(mem(0, 2)));
                            self.emit_hashset_ord_remove(
                                &mut f, false,
                                HashsetOrdCmp::Struct { eq_ty, eq_local: 4 }, 10,
                            );
                        }
                        f.instruction(&End);
                        f.instruction(&LocalGet(9)); f.instruction(&I64ExtendI32U); f.instruction(&Return);
                    }
                    f.instruction(&End);
                }
                f.instruction(&End);
            }
            f.instruction(&End);
            f.instruction(&LocalGet(8)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
            f.instruction(&LocalSet(8));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&I64Const(0));
        f.instruction(&End);
        f
    }

    /// w74b（D5）：`__option_hash_i64(opt: i32) -> i64` —— Option 盒
    /// `[tag:i32 @0][payload:i64 @4]` 作 HashMap 键时的哈希：None（tag==0）返回
    /// 固定哈希 0，Some(v) 直接返回载荷 v 作为哈希（Int64 的 hashCode(v)=v）。
    fn build_rt_option_hash_i64(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // param 0=opt
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&I64Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I64Load(mem(4, 3)));
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w74b（D5）：`__option_eq_i64(a: i32, b: i32) -> i32` —— Option 盒的相等判定，
    /// 按 tag + i64 载荷比较：tag 不同则不等；同为 None 相等；同为 Some 比较载荷。
    fn build_rt_option_eq_i64(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params 0=a,1=b
        let mut f = wasm_encoder::Function::new(vec![]);
        // tag 不同 → 0
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalGet(1)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Ne);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(0));
        f.instruction(&Else);
        // tag 相同：None → 1；Some → 载荷比较
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(1));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I64Load(mem(4, 3)));
        f.instruction(&LocalGet(1)); f.instruction(&I64Load(mem(4, 3)));
        f.instruction(&I64Eq);
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w75b（项 3）：`__option_hash_str(opt: i32) -> i64` —— Option<String> 键。
    /// None（tag==0）固定哈希 0；Some(s) 对载荷字符串（offset 4 的指针）调用
    /// `__str_hash` 做内容哈希。
    fn build_rt_option_hash_str(&self, str_hash_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // param 0=opt
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&I64Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Call(str_hash_idx));
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w75b（项 3）：`__option_eq_str(a: i32, b: i32) -> i32` —— Option<String> 键的
    /// 相等：tag 不同不等；同为 None 相等；同为 Some 按字符串内容比较。
    fn build_rt_option_eq_str(&self, str_eq_idx: u32) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params 0=a,1=b
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalGet(1)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Ne);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(1));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalGet(1)); f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Call(str_eq_idx));
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w75b（项 3）：`__option_hash_ptr(opt: i32) -> i64` —— Option<class> 键。
    /// None 固定哈希 0；Some(obj) 以对象指针值（零扩展 i64）作哈希（等值对象同址）。
    fn build_rt_option_hash_ptr() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // param 0=opt
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&I64Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&I64ExtendI32U);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w75b（项 3）：`__option_eq_ptr(a: i32, b: i32) -> i32` —— Option<class> 键的
    /// 相等：tag 不同不等；同为 None 相等；同为 Some 比较对象指针。
    fn build_rt_option_eq_ptr() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params 0=a,1=b
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalGet(1)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Ne);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(1));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalGet(1)); f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&I32Eq);
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w94a：`__option_hash_i32(opt: i32) -> i64` —— Option<i32 族值类型> 键。
    /// None（tag==0）固定哈希 0；Some 取 offset 4 的 i32 载荷（符号扩展）。
    fn build_rt_option_hash_i32() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&I64Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&I64ExtendI32S);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w94a：`__option_eq_i32(a: i32, b: i32) -> i32` —— Option<i32 族> 键相等：
    /// tag 不同不等；同 None 相等；同 Some 比较 i32 载荷。
    fn build_rt_option_eq_i32() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalGet(1)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Ne);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(1));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalGet(1)); f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&I32Eq);
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w94a：`__option_hash_f32(opt: i32) -> i64` —— Option<Float32> 键。
    /// None 固定 0；Some 取 f32 载荷的位模式作哈希。
    fn build_rt_option_hash_f32() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&I64Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&F32Load(mem(4, 2)));
        f.instruction(&I32ReinterpretF32);
        f.instruction(&I64ExtendI32U);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w94a：`__option_eq_f32(a: i32, b: i32) -> i32` —— Option<Float32> 键相等：
    /// tag 不同不等；同 None 相等；同 Some 按 f32 ==（NaN 不等，±0 相等）。
    fn build_rt_option_eq_f32() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalGet(1)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Ne);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(1));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&F32Load(mem(4, 2)));
        f.instruction(&LocalGet(1)); f.instruction(&F32Load(mem(4, 2)));
        f.instruction(&F32Eq);
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w94a：`__option_hash_f64(opt: i32) -> i64` —— Option<Float64> 键。
    /// None 固定 0；Some 取 f64 载荷的位模式作哈希。
    fn build_rt_option_hash_f64() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&I64Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&F64Load(mem(4, 3)));
        f.instruction(&I64ReinterpretF64);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w94a：`__option_eq_f64(a: i32, b: i32) -> i32` —— Option<Float64> 键相等。
    fn build_rt_option_eq_f64() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let mut f = wasm_encoder::Function::new(vec![]);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalGet(1)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Ne);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(0));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&I32Const(1));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&F64Load(mem(4, 3)));
        f.instruction(&LocalGet(1)); f.instruction(&F64Load(mem(4, 3)));
        f.instruction(&F64Eq);
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&End);
        f
    }

    /// w104b：`__f16_round(x: f32) -> f32` —— 把 f32 值按半精度（binary16）
    /// 就近舍入（半程到偶），结果仍以 f32 表示。镜像编译期 `f32_to_f16_bits` +
    /// `f16_bits_to_f32` 的语义：正规数保留 10 位尾数；|x| < 2^-14 时按 2^-24
    /// 网格舍入（次正规/零）；|x| ≥ 65520 上溢为 ±inf；NaN/±inf 原样返回。
    fn build_rt_f16_round() -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        // locals: 0=x(f32 param), 1=bits, 2=signf, 3=abs, 4=h, 5=e, 6=shift, 7=M,
        // 8=q, 9=rem, 10=half, 11=fbits, 12=m, 13=e2, 14=exp, 15=mant, 16=r
        let mut f = wasm_encoder::Function::new(vec![(16, ValType::I32)]);
        // bits = reinterpret(x)
        f.instruction(&LocalGet(0));
        f.instruction(&I32ReinterpretF32);
        f.instruction(&LocalSet(1));
        // signf = bits & 0x80000000; abs = bits & 0x7fffffff
        f.instruction(&LocalGet(1)); f.instruction(&I32Const(0x80000000u32 as i32)); f.instruction(&I32And); f.instruction(&LocalSet(2));
        f.instruction(&LocalGet(1)); f.instruction(&I32Const(0x7fffffff)); f.instruction(&I32And); f.instruction(&LocalSet(3));
        // if abs >= 0x7f800000 (inf/NaN) return x
        f.instruction(&LocalGet(3)); f.instruction(&I32Const(0x7f800000)); f.instruction(&I32GeU);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::F32)));
        f.instruction(&LocalGet(0));
        f.instruction(&Else);
        // if abs < 0x38800000 (|x| < 2^-14) → 次正规网格
        f.instruction(&LocalGet(3)); f.instruction(&I32Const(0x38800000)); f.instruction(&I32LtU);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            // e = abs >> 23; shift = 126 - e; M = (abs & 0x7fffff) | 0x800000; q = 0
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(23)); f.instruction(&I32ShrU); f.instruction(&LocalSet(5));
            f.instruction(&I32Const(126)); f.instruction(&LocalGet(5)); f.instruction(&I32Sub); f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(0x7fffff)); f.instruction(&I32And);
            f.instruction(&I32Const(0x800000)); f.instruction(&I32Or); f.instruction(&LocalSet(7));
            f.instruction(&I32Const(0)); f.instruction(&LocalSet(8));
            // if shift < 25（shift ≥ 25 时 M < 2^24 ≤ half，结果必为 0）
            f.instruction(&LocalGet(6)); f.instruction(&I32Const(25)); f.instruction(&I32LtU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                // q = M >> shift
                f.instruction(&LocalGet(7)); f.instruction(&LocalGet(6)); f.instruction(&I32ShrU); f.instruction(&LocalSet(8));
                // rem = M & ((1 << shift) - 1)
                f.instruction(&LocalGet(7));
                f.instruction(&I32Const(1)); f.instruction(&LocalGet(6)); f.instruction(&I32Shl);
                f.instruction(&I32Const(1)); f.instruction(&I32Sub);
                f.instruction(&I32And); f.instruction(&LocalSet(9));
                // half = 1 << (shift - 1)
                f.instruction(&I32Const(1)); f.instruction(&LocalGet(6)); f.instruction(&I32Const(1)); f.instruction(&I32Sub);
                f.instruction(&I32Shl); f.instruction(&LocalSet(10));
                // if rem > half || (rem == half && (q & 1)) → q++
                f.instruction(&LocalGet(9)); f.instruction(&LocalGet(10)); f.instruction(&I32GtU);
                f.instruction(&LocalGet(9)); f.instruction(&LocalGet(10)); f.instruction(&I32Eq);
                f.instruction(&LocalGet(8)); f.instruction(&I32Const(1)); f.instruction(&I32And);
                f.instruction(&I32And);
                f.instruction(&I32Or);
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                f.instruction(&LocalGet(8)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(8));
                f.instruction(&End);
            }
            f.instruction(&End);
            // h = q
            f.instruction(&LocalGet(8)); f.instruction(&LocalSet(4));
        }
        f.instruction(&Else);
        {
            // 正规：r = abs + 0xfff + ((abs >> 13) & 1)（半程到偶）
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(0xfff)); f.instruction(&I32Add);
            f.instruction(&LocalGet(3)); f.instruction(&I32Const(13)); f.instruction(&I32ShrU);
            f.instruction(&I32Const(1)); f.instruction(&I32And);
            f.instruction(&I32Add); f.instruction(&LocalSet(16));
            // if (r & 0x7f800000) >= 0x47800000 → 上溢为 inf，否则 h = (r >> 13) - 0x1c000
            f.instruction(&LocalGet(16)); f.instruction(&I32Const(0x7f800000u32 as i32)); f.instruction(&I32And);
            f.instruction(&I32Const(0x47800000)); f.instruction(&I32GeU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&I32Const(0x7c00)); f.instruction(&LocalSet(4));
            f.instruction(&Else);
            f.instruction(&LocalGet(16)); f.instruction(&I32Const(13)); f.instruction(&I32ShrU);
            f.instruction(&I32Const(0x1c000)); f.instruction(&I32Sub); f.instruction(&LocalSet(4));
            f.instruction(&End);
        }
        f.instruction(&End);
        // h |= (signf >> 16) & 0x8000
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(2)); f.instruction(&I32Const(16)); f.instruction(&I32ShrU);
        f.instruction(&I32Const(0x8000)); f.instruction(&I32And);
        f.instruction(&I32Or); f.instruction(&LocalSet(4));
        // exp = (h >> 10) & 0x1f; mant = h & 0x3ff
        f.instruction(&LocalGet(4)); f.instruction(&I32Const(10)); f.instruction(&I32ShrU);
        f.instruction(&I32Const(0x1f)); f.instruction(&I32And); f.instruction(&LocalSet(14));
        f.instruction(&LocalGet(4)); f.instruction(&I32Const(0x3ff)); f.instruction(&I32And); f.instruction(&LocalSet(15));
        // half → f32 位型
        // exp == 31：上溢编码（inf）→ f32 inf（mant 应为 0）
        f.instruction(&LocalGet(14)); f.instruction(&I32Const(0x1f)); f.instruction(&I32Eq);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(2)); f.instruction(&I32Const(0x7f800000u32 as i32)); f.instruction(&I32Or); f.instruction(&LocalSet(11));
        f.instruction(&Else);
        f.instruction(&LocalGet(14)); f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            // exp == 0：零或次正规
            f.instruction(&LocalGet(15)); f.instruction(&I32Eqz);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            // 零：fbits = signf（保留 ±0）
            f.instruction(&LocalGet(2)); f.instruction(&LocalSet(11));
            f.instruction(&Else);
            {
                // 规格化：m = mant; e2 = -14; while (m & 0x400)==0 { m <<= 1; e2 -= 1 }
                f.instruction(&LocalGet(15)); f.instruction(&LocalSet(12));
                f.instruction(&I32Const(-14)); f.instruction(&LocalSet(13));
                f.instruction(&Block(wasm_encoder::BlockType::Empty));
                f.instruction(&Loop(wasm_encoder::BlockType::Empty));
                f.instruction(&LocalGet(12)); f.instruction(&I32Const(0x400)); f.instruction(&I32And);
                f.instruction(&BrIf(1));
                f.instruction(&LocalGet(12)); f.instruction(&I32Const(1)); f.instruction(&I32Shl); f.instruction(&LocalSet(12));
                f.instruction(&LocalGet(13)); f.instruction(&I32Const(1)); f.instruction(&I32Sub); f.instruction(&LocalSet(13));
                f.instruction(&Br(0));
                f.instruction(&End);
                f.instruction(&End);
                // fbits = signf | ((e2+127)<<23) | ((m & 0x3ff) << 13)
                f.instruction(&LocalGet(2));
                f.instruction(&LocalGet(13)); f.instruction(&I32Const(127)); f.instruction(&I32Add);
                f.instruction(&I32Const(23)); f.instruction(&I32Shl);
                f.instruction(&I32Or);
                f.instruction(&LocalGet(12)); f.instruction(&I32Const(0x3ff)); f.instruction(&I32And);
                f.instruction(&I32Const(13)); f.instruction(&I32Shl);
                f.instruction(&I32Or); f.instruction(&LocalSet(11));
            }
            f.instruction(&End);
        }
        f.instruction(&Else);
        {
            // fbits = signf | ((exp+112)<<23) | (mant<<13)
            f.instruction(&LocalGet(2));
            f.instruction(&LocalGet(14)); f.instruction(&I32Const(112)); f.instruction(&I32Add);
            f.instruction(&I32Const(23)); f.instruction(&I32Shl);
            f.instruction(&I32Or);
            f.instruction(&LocalGet(15)); f.instruction(&I32Const(13)); f.instruction(&I32Shl);
            f.instruction(&I32Or); f.instruction(&LocalSet(11));
        }
        f.instruction(&End);
        f.instruction(&End); // 关闭 exp==31 分支
        // return reinterpret_f32(fbits)
        f.instruction(&LocalGet(11));
        f.instruction(&F32ReinterpretI32);
        f.instruction(&End); // 关闭外层 if
        f.instruction(&End); // 关闭函数体
        f
    }

    /// w94a：`__hashset_iter_array(set: i32, esize: i32, eq_fn: i32) -> i32`
    /// HashSet 插入序元素快照：遍历 set[16] 插入序表（set[24] 高水位），按
    /// set[36] 槽存活字节表跳过墓碑槽（w99b，NFC4），按 esize 写入新数组
    /// （头 4 字节为条目数）。对齐 cjc 的 for-in/toArray 插入序；对 i64 标量键
    /// （NFC5）与用户键 / String 键统一适用（eq_fn 参数保留但不再使用）。
    ///
    /// w155c（双保险）：入口按 HashSet 壳布局启发式判别——cap@4 为 2 的幂且
    /// 在 16..=65536、size@0 <= cap、且 set+8 落在当前线性内存内才按 HashSet
    /// 壳读插入序表；否则（无 RTTI 的 RT 数组快照，如 `Map.keys()` 的返回物）
    /// 按数组布局 `[len][data…]`（视图 bit 走 +4 数据指针）拷贝元素，避免把
    /// 数组误当 HashSet 壳读 +16/+24/+36 越界 trap（w155b 缺口）。
    fn build_rt_hashset_iter_array(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
        // params: 0=set,1=esize,2=eq_fn
        // locals: 3=ord/src 4=len 5=i 6=out 7=arr 8=addr 9=base 10=alive
        //         11=cap 12=valid (i32); 13=slot (i64)
        let mut f = wasm_encoder::Function::new(vec![(10, ValType::I32), (1, ValType::I64)]);
        // valid = (set != 0) && (set + 8 <= memory_bytes)
        f.instruction(&LocalGet(0)); f.instruction(&I32Const(0)); f.instruction(&I32Ne);
        f.instruction(&LocalGet(0)); f.instruction(&I32Const(8)); f.instruction(&I32Add);
        f.instruction(&MemorySize(0)); f.instruction(&I32Const(16)); f.instruction(&I32Shl);
        f.instruction(&I32LeU);
        f.instruction(&I32And); f.instruction(&LocalSet(12));
        // if valid { cap = load(set+4); valid = pow2(cap) && 16<=cap<=65536 && size<=cap }
        f.instruction(&LocalGet(12)); f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2))); f.instruction(&LocalSet(11));
            f.instruction(&LocalGet(11)); f.instruction(&I32Const(16)); f.instruction(&I32GeU);
            f.instruction(&LocalGet(11)); f.instruction(&I32Const(65536)); f.instruction(&I32LeU);
            f.instruction(&I32And);
            f.instruction(&LocalGet(11)); f.instruction(&I32Const(0)); f.instruction(&I32Ne);
            f.instruction(&LocalGet(11)); f.instruction(&LocalGet(11)); f.instruction(&I32Const(1));
            f.instruction(&I32Sub); f.instruction(&I32And); f.instruction(&I32Eqz);
            f.instruction(&I32And);
            f.instruction(&I32And);
            f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&LocalGet(11)); f.instruction(&I32LeU);
            f.instruction(&I32And); f.instruction(&LocalSet(12));
        }
        f.instruction(&End);
        f.instruction(&LocalGet(12)); f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        // ── HashSet 壳通道（原逻辑）──
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(16, 2))); f.instruction(&LocalSet(3));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(24, 2))); f.instruction(&LocalSet(4));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(36, 2))); f.instruction(&LocalSet(10));
        // arr = alloc(4 + len*esize)（上界；实际 out 可能更小，末尾写回头部）
        f.instruction(&I32Const(4));
        f.instruction(&LocalGet(4)); f.instruction(&LocalGet(1)); f.instruction(&I32Mul); f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx)); f.instruction(&LocalSet(7));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(6));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(5));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(5)); f.instruction(&LocalGet(4)); f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            // if alive[i] == 0 → 跳过墓碑槽
            f.instruction(&LocalGet(10)); f.instruction(&LocalGet(5)); f.instruction(&I32Add);
            f.instruction(&I32Load8U(mem(0, 0)));
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            {
                // addr = ord + i*8
                f.instruction(&LocalGet(3)); f.instruction(&LocalGet(5)); f.instruction(&I32Const(8));
                f.instruction(&I32Mul); f.instruction(&I32Add); f.instruction(&LocalSet(8));
                // slot = load_i64(addr)
                f.instruction(&LocalGet(8)); f.instruction(&I64Load(mem(0, 3))); f.instruction(&LocalSet(13));
                // base = arr + 4 + out*esize
                f.instruction(&LocalGet(7)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
                f.instruction(&LocalGet(6)); f.instruction(&LocalGet(1)); f.instruction(&I32Mul); f.instruction(&I32Add);
                f.instruction(&LocalSet(9));
                f.instruction(&LocalGet(1)); f.instruction(&I32Const(4)); f.instruction(&I32Eq);
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                f.instruction(&LocalGet(9)); f.instruction(&LocalGet(13)); f.instruction(&I32WrapI64);
                f.instruction(&I32Store(mem(0, 2)));
                f.instruction(&Else);
                f.instruction(&LocalGet(9)); f.instruction(&LocalGet(13)); f.instruction(&I64Store(mem(0, 3)));
                f.instruction(&End);
                f.instruction(&LocalGet(6)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
                f.instruction(&LocalSet(6));
            }
            f.instruction(&End);
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
            f.instruction(&LocalSet(5));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(7)); f.instruction(&LocalGet(6)); f.instruction(&I32Store(mem(0, 2)));
        f.instruction(&LocalGet(7));
        // ── 数组快照通道（无 HashSet 壳头，如 Map.keys() 的 RT 数组）──
        // arr = alloc(4 + n*esize); arr[0]=n; 从 [len][data…]（视图 bit 时 data=load(+4)）
        // 按 esize 逐元素拷贝。
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX)); f.instruction(&I32And); f.instruction(&LocalSet(4));
        f.instruction(&I32Const(4)); f.instruction(&LocalGet(4)); f.instruction(&LocalGet(1));
        f.instruction(&I32Mul); f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx)); f.instruction(&LocalSet(7));
        f.instruction(&LocalGet(7)); f.instruction(&LocalGet(4)); f.instruction(&I32Store(mem(0, 2)));
        // src = (header & MIN != 0) ? load(set+4) : set+4
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN)); f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
        f.instruction(&End); f.instruction(&LocalSet(3));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(5));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(6));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(5)); f.instruction(&LocalGet(4)); f.instruction(&I32GeU);
            f.instruction(&BrIf(1));
            f.instruction(&LocalGet(1)); f.instruction(&I32Const(4)); f.instruction(&I32Eq);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&LocalGet(7)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
            f.instruction(&LocalGet(6)); f.instruction(&I32Const(4)); f.instruction(&I32Mul); f.instruction(&I32Add);
            f.instruction(&LocalGet(3)); f.instruction(&LocalGet(6)); f.instruction(&I32Const(4));
            f.instruction(&I32Mul); f.instruction(&I32Add);
            f.instruction(&I32Load(mem(0, 2))); f.instruction(&I32Store(mem(0, 2)));
            f.instruction(&Else);
            f.instruction(&LocalGet(7)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
            f.instruction(&LocalGet(6)); f.instruction(&I32Const(8)); f.instruction(&I32Mul); f.instruction(&I32Add);
            f.instruction(&LocalGet(3)); f.instruction(&LocalGet(6)); f.instruction(&I32Const(8));
            f.instruction(&I32Mul); f.instruction(&I32Add);
            f.instruction(&I64Load(mem(0, 3))); f.instruction(&I64Store(mem(0, 3)));
            f.instruction(&End);
            f.instruction(&LocalGet(6)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
            f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(5)); f.instruction(&I32Const(1)); f.instruction(&I32Add);
            f.instruction(&LocalSet(5));
            f.instruction(&Br(0));
        }
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(7));
        f.instruction(&End); // If(valid)
        f.instruction(&End); // function
        f
    }

    /// w156：`__iface_iter_array(obj: i32, esize: i32, eq_fn: i32) -> i32`
    /// Iterable/Collection 接口静态类型 for-in 的 RT 接收者元素快照（返回头 4
    /// 字节为条目数的数组）。运行期对象三类：
    ///   1. RT HashSet —— 无 RTTI 头，cap@4 为 [16,65536] 内 2 的幂且 size<=cap；
    ///      交给 `__hashset_iter_array` 走插入序表通道。
    ///   2. RT ArrayList —— `[len@0][cap@4][data@8][mod@12]`，元素槽 i64；按 esize
    ///      逐元素拷贝（esize=4 时取 i64 槽低 32 位）。
    ///   3. 原生数组 / Map.keys 视图 —— 交给 `__hashset_iter_array` 的数组通道。
    fn build_rt_iface_iter_array(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        let iter_arr_idx = self.func_indices[RT_HASHSET_ITER_ARRAY];
        // params 0=obj,1=esize,2=eq_fn
        // locals: 3=len 4=cap 5=data 6=arr 7=i 8=dst 9=ok 10=membytes
        //         12=slot(i64)
        let mut f = wasm_encoder::Function::new(vec![(9, ValType::I32), (1, ValType::I64)]);
        // membytes = memory.size * 65536
        f.instruction(&MemorySize(0));
        f.instruction(&I32Const(16));
        f.instruction(&I32Shl);
        f.instruction(&LocalSet(10));
        // if obj == 0 → 空快照（alloc(4), store 0, return）
        f.instruction(&LocalGet(0));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&I32Const(4));
            f.instruction(&Call(alloc_idx));
            f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(6));
            f.instruction(&I32Const(0));
            f.instruction(&I32Store(mem(0, 2)));
            f.instruction(&LocalGet(6));
            f.instruction(&Return);
        }
        f.instruction(&End);
        // len = load(obj) & MAX ; cap = load(obj+4) ; data = load(obj+8)
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&LocalSet(3));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&LocalSet(4));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        f.instruction(&LocalSet(5));
        // w181a：ArrayList 构造器 magic（modCount@12 高字节 = 0x4C，见
        // emit_arraylist_new / __iface_kind）。ArrayList 初始容量为 16（2 的幂），
        // 恰好满足下方 HashSet 壳启发式（cap∈[16,65536] 且为 2 的幂）→ 此前被
        // 误判为 HashSet 交给 __hashset_iter_array 扫桶，产出空/异常迭代。
        // is_list = (load(obj+12) & 0xFF000000) == 0x4C000000 && obj+16<=membytes，
        // 命中时跳过 HashSet 臂，落到 ArrayList 快照臂。
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(12, 2)));
        f.instruction(&I32Const(IFACE_MAGIC_LIST_MASK));
        f.instruction(&I32And);
        f.instruction(&I32Const(IFACE_MAGIC_LIST_VAL));
        f.instruction(&I32Eq);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(16));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(10));
        f.instruction(&I32LeU);
        f.instruction(&I32And);
        f.instruction(&LocalSet(11));
        // ok = cap>=16 && cap<=65536 && cap!=0 && (cap&(cap-1))==0 && len<=cap
        //      && obj+8 <= membytes（HashSet 壳启发式，与 __hashset_iter_array 一致）
        //      && !is_list（w181a：排除 ArrayList 构造器 magic 的 2 的幂容量误判）
        f.instruction(&LocalGet(4));
        f.instruction(&I32Const(16));
        f.instruction(&I32GeU);
        f.instruction(&LocalGet(4));
        f.instruction(&I32Const(65536));
        f.instruction(&I32LeU);
        f.instruction(&I32And);
        f.instruction(&LocalGet(4));
        f.instruction(&I32Const(0));
        f.instruction(&I32Ne);
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(4));
        f.instruction(&I32Const(1));
        f.instruction(&I32Sub);
        f.instruction(&I32And);
        f.instruction(&I32Eqz);
        f.instruction(&I32And);
        f.instruction(&I32And);
        f.instruction(&LocalGet(3));
        f.instruction(&LocalGet(4));
        f.instruction(&I32LeU);
        f.instruction(&I32And);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(8));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(10));
        f.instruction(&I32LeU);
        f.instruction(&I32And);
        // w181a：排除 ArrayList 构造器 magic 的 2 的幂容量误判（见上）。
        f.instruction(&LocalGet(11));
        f.instruction(&I32Eqz);
        f.instruction(&I32And);
        f.instruction(&LocalSet(9));
        // if ok → 委派 __hashset_iter_array
        f.instruction(&LocalGet(9));
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            f.instruction(&LocalGet(0));
            f.instruction(&LocalGet(1));
            f.instruction(&LocalGet(2));
            f.instruction(&Call(iter_arr_idx));
            f.instruction(&Return);
        }
        f.instruction(&End);
        // ArrayList 启发式：cap <= 1<<20 && len <= cap && data >= 1024
        //    && data <= membytes && data + len*esize <= membytes
        // （data 必须是堆区内的合法指针；原生数组的 data 槽在 +4，+8 存的是元素
        //   数据/高半字，通常不满足「>=1024 且写入后仍在内存内」，从而回退数组通道。）
        f.instruction(&LocalGet(4));
        f.instruction(&I32Const(1 << 20));
        f.instruction(&I32LeU);
        f.instruction(&LocalGet(3));
        f.instruction(&LocalGet(4));
        f.instruction(&I32LeU);
        f.instruction(&I32And);
        f.instruction(&LocalGet(5));
        f.instruction(&I32Const(1024));
        f.instruction(&I32GeU);
        f.instruction(&I32And);
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(10));
        f.instruction(&I32LeU);
        f.instruction(&I32And);
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(3));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalGet(10));
        f.instruction(&I32LeU);
        f.instruction(&I32And);
        f.instruction(&LocalSet(9));
        f.instruction(&LocalGet(9));
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        {
            // arr = alloc(4 + len*esize); arr[0] = len
            f.instruction(&I32Const(4));
            f.instruction(&LocalGet(3));
            f.instruction(&LocalGet(1));
            f.instruction(&I32Mul);
            f.instruction(&I32Add);
            f.instruction(&Call(alloc_idx));
            f.instruction(&LocalSet(6));
            f.instruction(&LocalGet(6));
            f.instruction(&LocalGet(3));
            f.instruction(&I32Store(mem(0, 2)));
            // i = 0
            f.instruction(&I32Const(0));
            f.instruction(&LocalSet(7));
            f.instruction(&Block(wasm_encoder::BlockType::Empty));
            f.instruction(&Loop(wasm_encoder::BlockType::Empty));
            {
                f.instruction(&LocalGet(7));
                f.instruction(&LocalGet(3));
                f.instruction(&I32GeU);
                f.instruction(&BrIf(1));
                // slot = i64.load(data + i*8)
                f.instruction(&LocalGet(5));
                f.instruction(&LocalGet(7));
                f.instruction(&I32Const(8));
                f.instruction(&I32Mul);
                f.instruction(&I32Add);
                f.instruction(&I64Load(mem(0, 3)));
                f.instruction(&LocalSet(12));
                // dst = arr + 4 + i*esize
                f.instruction(&LocalGet(6));
                f.instruction(&I32Const(4));
                f.instruction(&I32Add);
                f.instruction(&LocalGet(7));
                f.instruction(&LocalGet(1));
                f.instruction(&I32Mul);
                f.instruction(&I32Add);
                f.instruction(&LocalSet(9));
                f.instruction(&LocalGet(1));
                f.instruction(&I32Const(4));
                f.instruction(&I32Eq);
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                {
                    f.instruction(&LocalGet(9));
                    f.instruction(&LocalGet(12));
                    f.instruction(&I32WrapI64);
                    f.instruction(&I32Store(mem(0, 2)));
                }
                f.instruction(&Else);
                {
                    f.instruction(&LocalGet(9));
                    f.instruction(&LocalGet(12));
                    f.instruction(&I64Store(mem(0, 3)));
                }
                f.instruction(&End);
                f.instruction(&LocalGet(7));
                f.instruction(&I32Const(1));
                f.instruction(&I32Add);
                f.instruction(&LocalSet(7));
                f.instruction(&Br(0));
            }
            f.instruction(&End);
            f.instruction(&End);
            f.instruction(&LocalGet(6));
            f.instruction(&Return);
        }
        f.instruction(&End);
        // 兜底：原生数组 / Map.keys 视图通道
        f.instruction(&LocalGet(0));
        f.instruction(&LocalGet(1));
        f.instruction(&LocalGet(2));
        f.instruction(&Call(iter_arr_idx));
        f.instruction(&End); // function
        f
    }

    /// w158c：`__iface_kind(obj: i32) -> i32` —— std 容器接口运行期 kind 位。
    ///
    /// 返回接口能力位（1=Iterable 2=Collection 4=Set 8=List 16=Map；位常量与
    /// lower_expr::STD_IFACE_* 一致）。判别顺序：
    ///   1. 构造器 magic：HashMap @28 / HashSet @40 / ArrayList modCount@12 高字节；
    ///   2. 用户 RTTI 对象（`@0` ∈ class/struct type-id 区间）→ 0（交给 ladder）；
    ///   3. 其余可读对象按原生数组 `[len][data…]` → Collection|Iterable。
    /// 所有读取前都做内存越界守卫，避免伪造/短对象触发 trap。
    fn build_rt_iface_kind(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        // params: 0=obj；locals: 1=len 2=tmp 3=membytes
        let mut f = wasm_encoder::Function::new(vec![(3, ValType::I32)]);
        // membytes = memory.size << 16
        f.instruction(&MemorySize(0));
        f.instruction(&I32Const(16));
        f.instruction(&I32Shl);
        f.instruction(&LocalSet(3));
        // if obj == 0 → 0
        f.instruction(&LocalGet(0));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(0));
        f.instruction(&Return);
        f.instruction(&End);
        // ── HashMap magic @28（需 obj+32 <= membytes）──
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(28));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(3));
        f.instruction(&I32LeU);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(28, 2)));
        f.instruction(&I32Const(IFACE_MAGIC_MAP));
        f.instruction(&I32Eq);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(IFACE_BIT_MAP | IFACE_BIT_COLL | IFACE_BIT_ITER));
        f.instruction(&Return);
        f.instruction(&End);
        f.instruction(&End);
        // ── HashSet magic @40（需 obj+44 <= membytes）──
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(40));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(3));
        f.instruction(&I32LeU);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(40, 2)));
        f.instruction(&I32Const(IFACE_MAGIC_SET));
        f.instruction(&I32Eq);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(IFACE_BIT_SET | IFACE_BIT_COLL | IFACE_BIT_ITER));
        f.instruction(&Return);
        f.instruction(&End);
        f.instruction(&End);
        // ── ArrayList magic：modCount@12 高字节（需 obj+16 <= membytes）──
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(16));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(3));
        f.instruction(&I32LeU);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(12, 2)));
        f.instruction(&I32Const(IFACE_MAGIC_LIST_MASK));
        f.instruction(&I32And);
        f.instruction(&I32Const(IFACE_MAGIC_LIST_VAL));
        f.instruction(&I32Eq);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(IFACE_BIT_LIST | IFACE_BIT_COLL | IFACE_BIT_ITER));
        f.instruction(&Return);
        f.instruction(&End);
        f.instruction(&End);
        // ── Map.keys() 快照标记：load(obj-4) == MAGIC_KEYS → EquatableCollection ──
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32GeU);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Sub);
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(IFACE_MAGIC_KEYS));
        f.instruction(&I32Eq);
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&I32Const(IFACE_BIT_EQCOLL | IFACE_BIT_COLL | IFACE_BIT_ITER));
        f.instruction(&Return);
        f.instruction(&End);
        f.instruction(&End);
        // ── 用户 RTTI 对象排除：@0 ∈ [128, cls_hi] 或 [10001, struct_hi] ──
        let mut cls_hi: i32 = 0;
        let mut struct_hi: i32 = 0;
        for v in self.class_type_ids.values() {
            if *v >= crate::chir::lower_expr::CLASS_TYPE_ID_BASE && *v < 10001 {
                cls_hi = cls_hi.max(*v as i32);
            } else if *v >= 10001 {
                struct_hi = struct_hi.max(*v as i32);
            }
        }
        if cls_hi > 0 || struct_hi > 0 {
            // 需 obj+8 <= membytes 才能安全读 @0 与后续数组长度
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(8));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(3));
            f.instruction(&I32LeU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&LocalGet(0));
            f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&LocalSet(2));
            if cls_hi > 0 {
                f.instruction(&LocalGet(2));
                f.instruction(&I32Const(crate::chir::lower_expr::CLASS_TYPE_ID_BASE as i32));
                f.instruction(&I32GeU);
                f.instruction(&LocalGet(2));
                f.instruction(&I32Const(cls_hi));
                f.instruction(&I32LeU);
                f.instruction(&I32And);
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                f.instruction(&I32Const(0));
                f.instruction(&Return);
                f.instruction(&End);
            }
            if struct_hi > 0 {
                f.instruction(&LocalGet(2));
                f.instruction(&I32Const(10001));
                f.instruction(&I32GeU);
                f.instruction(&LocalGet(2));
                f.instruction(&I32Const(struct_hi));
                f.instruction(&I32LeU);
                f.instruction(&I32And);
                f.instruction(&If(wasm_encoder::BlockType::Empty));
                f.instruction(&I32Const(0));
                f.instruction(&Return);
                f.instruction(&End);
            }
            // 原生数组：len = @0 & MAX，上限 0xFFFFFF 防御垃圾。
            f.instruction(&LocalGet(0));
            f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&I32Const(i32::MAX));
            f.instruction(&I32And);
            f.instruction(&LocalSet(1));
            f.instruction(&LocalGet(1));
            f.instruction(&I32Const(0x00FF_FFFF));
            f.instruction(&I32LeU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&I32Const(IFACE_BIT_COLL | IFACE_BIT_ITER));
            f.instruction(&Return);
            f.instruction(&End);
            f.instruction(&End);
        } else {
            // 无用户 RTTI 类型：可直接按数组形状判别。
            f.instruction(&LocalGet(0));
            f.instruction(&I32Const(8));
            f.instruction(&I32Add);
            f.instruction(&LocalGet(3));
            f.instruction(&I32LeU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&LocalGet(0));
            f.instruction(&I32Load(mem(0, 2)));
            f.instruction(&I32Const(i32::MAX));
            f.instruction(&I32And);
            f.instruction(&LocalSet(1));
            f.instruction(&LocalGet(1));
            f.instruction(&I32Const(0x00FF_FFFF));
            f.instruction(&I32LeU);
            f.instruction(&If(wasm_encoder::BlockType::Empty));
            f.instruction(&I32Const(IFACE_BIT_COLL | IFACE_BIT_ITER));
            f.instruction(&Return);
            f.instruction(&End);
            f.instruction(&End);
        }
        f.instruction(&I32Const(0));
        f.instruction(&End); // function
        f
    }

    /// __arr_flat(outer: i32, elem_size: i32) -> i32
    ///
    /// w67c（D15）：`Array<Array<T>>.flatten()` 的运行时实现。遍历外层数组的
    /// 每个内层数组引用（普通数组或视图，头 `[len|0x80000000][data]`），先求
    /// 元素总数分配结果数组，再逐个内层数组拷贝元素数据。
    fn build_rt_arr_flat(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        // 参数 0=outer,1=elem_size；局部 2=olen,3=i,4=total,5=odata,
        // 6=dst,7=inner,8=ilen,9=idata,10=off
        let mut f = wasm_encoder::Function::new(vec![(9, ValType::I32)]);
        // odata = (outer.len & MIN != 0) ? load(outer+4) : outer+4
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalSet(5));
        // olen = load(outer) & MAX
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&LocalSet(2));
        // total = 0; i = 0
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(4));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(3));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(3));
        f.instruction(&LocalGet(2));
        f.instruction(&I32GeS);
        f.instruction(&BrIf(1));
        // inner = load(odata + i*4)
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(4));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(7));
        // total += load(inner) & MAX
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(7));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&I32Add);
        f.instruction(&LocalSet(4));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(3));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        // dst = alloc(4 + total*elem_size)
        f.instruction(&I32Const(4));
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(6));
        // store len at dst+0
        f.instruction(&LocalGet(6));
        f.instruction(&LocalGet(4));
        f.instruction(&I32Store(mem(0, 2)));
        // off = dst + 4; i = 0
        f.instruction(&LocalGet(6));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(10));
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(3));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(3));
        f.instruction(&LocalGet(2));
        f.instruction(&I32GeS);
        f.instruction(&BrIf(1));
        // inner = load(odata + i*4)
        f.instruction(&LocalGet(5));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(4));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&LocalSet(7));
        // ilen = load(inner) & MAX
        f.instruction(&LocalGet(7));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&LocalSet(8));
        // idata = 视图 ? load(inner+4) : inner+4
        f.instruction(&LocalGet(7));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(7));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(7));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalSet(9));
        // memory.copy(off, idata, ilen*elem_size)
        f.instruction(&LocalGet(10));
        f.instruction(&LocalGet(9));
        f.instruction(&LocalGet(8));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Mul);
        f.instruction(&MemoryCopy { src_mem: 0, dst_mem: 0 });
        // off += ilen*elem_size
        f.instruction(&LocalGet(10));
        f.instruction(&LocalGet(8));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalSet(10));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(3));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(6));
        f.instruction(&End);
        f
    }

    /// __arr_zip(a: i32, b: i32, esize_a: i32, esize_b: i32) -> i32
    ///
    /// w67c（D14）：柯里化 `zip(b)(a)` 的运行时实现：新数组长度 = min(len(a), len(b))，
    /// 每个元素为 16 字节元组 `[a_elem @0][b_elem @8]`（与 TupleNew 布局一致，
    /// 4 字节元素零扩展存入 8 字节槽，TupleGet 读取低 4 字节仍正确）。
    /// 内层数组可为普通数组或视图（`[len|0x80000000][data]`）。
    fn build_rt_arr_zip(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices[RT_ALLOC];
        // 参数 0=a,1=b,2=esize_a,3=esize_b；局部 4=alen,5=blen,6=n,7=i,
        // 8=adata,9=bdata,10=dst,11=tup,12=off,13=asrc,14=bsrc
        let mut f = wasm_encoder::Function::new(vec![(11, ValType::I32)]);
        // adata = (a.len & MIN != 0) ? load(a+4) : a+4
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(0));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalSet(8));
        // bdata
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MIN));
        f.instruction(&I32And);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(mem(4, 2)));
        f.instruction(&Else);
        f.instruction(&LocalGet(1));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&End);
        f.instruction(&LocalSet(9));
        // alen / blen
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&LocalSet(4));
        f.instruction(&LocalGet(1));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I32Const(i32::MAX));
        f.instruction(&I32And);
        f.instruction(&LocalSet(5));
        // n = min(alen, blen)
        f.instruction(&LocalGet(4));
        f.instruction(&LocalGet(5));
        f.instruction(&I32LtS);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(4));
        f.instruction(&Else);
        f.instruction(&LocalGet(5));
        f.instruction(&End);
        f.instruction(&LocalSet(6));
        // dst = alloc(4 + n*4)
        f.instruction(&I32Const(4));
        f.instruction(&LocalGet(6));
        f.instruction(&I32Const(4));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(10));
        // store len
        f.instruction(&LocalGet(10));
        f.instruction(&LocalGet(6));
        f.instruction(&I32Store(mem(0, 2)));
        // i = 0
        f.instruction(&I32Const(0));
        f.instruction(&LocalSet(7));
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(7));
        f.instruction(&LocalGet(6));
        f.instruction(&I32GeS);
        f.instruction(&BrIf(1));
        // tup = alloc(16)
        f.instruction(&I32Const(16));
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(11));
        // asrc = adata + i*esize_a
        f.instruction(&LocalGet(8));
        f.instruction(&LocalGet(7));
        f.instruction(&LocalGet(2));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalSet(13));
        // bsrc = bdata + i*esize_b
        f.instruction(&LocalGet(9));
        f.instruction(&LocalGet(7));
        f.instruction(&LocalGet(3));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalSet(14));
        // tup[0] = a elem（8 字节槽；4 字节元素零扩展）
        f.instruction(&LocalGet(11));
        f.instruction(&LocalGet(2));
        f.instruction(&I32Const(8));
        f.instruction(&I32Eq);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&LocalGet(13));
        f.instruction(&I64Load(mem(0, 3)));
        f.instruction(&Else);
        f.instruction(&LocalGet(13));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I64ExtendI32U);
        f.instruction(&End);
        f.instruction(&I64Store(mem(0, 3)));
        // tup[1] = b elem（@8）
        f.instruction(&LocalGet(11));
        f.instruction(&I32Const(8));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(3));
        f.instruction(&I32Const(8));
        f.instruction(&I32Eq);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&LocalGet(14));
        f.instruction(&I64Load(mem(0, 3)));
        f.instruction(&Else);
        f.instruction(&LocalGet(14));
        f.instruction(&I32Load(mem(0, 2)));
        f.instruction(&I64ExtendI32U);
        f.instruction(&End);
        f.instruction(&I64Store(mem(0, 3)));
        // dst.data[i] = tup
        f.instruction(&LocalGet(10));
        f.instruction(&I32Const(4));
        f.instruction(&I32Add);
        f.instruction(&LocalGet(7));
        f.instruction(&I32Const(4));
        f.instruction(&I32Mul);
        f.instruction(&I32Add);
        f.instruction(&LocalGet(11));
        f.instruction(&I32Store(mem(0, 2)));
        // i++
        f.instruction(&LocalGet(7));
        f.instruction(&I32Const(1));
        f.instruction(&I32Add);
        f.instruction(&LocalSet(7));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(10));
        f.instruction(&End);
        f
    }

    /// __zip_curried(env: i32, a: i32) -> i32
    ///
    /// w70b（项 1）：`let z = zip(b)` 生成的闭包对象调用目标。环境布局
    /// `[fn_idx@0][b@8][esize_a@16][esize_b@24]`；本函数取出 b 与元素宽度，
    /// 调用 `__arr_zip(a, b, esize_a, esize_b)` 返回 `Array<(T,R)>`。
    fn build_rt_zip_curried(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let zip_idx = self.func_indices.get(RT_ARR_ZIP).copied().unwrap_or(0);
        let mut f = wasm_encoder::Function::new(vec![]);
        // a（第一个实参，local 1）
        f.instruction(&LocalGet(1));
        // b = env[8]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(8, 2)));
        // esize_a = env[16]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(16, 2)));
        // esize_b = env[24]
        f.instruction(&LocalGet(0));
        f.instruction(&I32Load(mem(24, 2)));
        f.instruction(&Call(zip_idx));
        f.instruction(&End);
        f
    }

    /// __hashmap_to_array(map: i32, key_is_str: i32, eq_fn: i32) -> i32
    ///
    /// w70b（项 3）：`HashMap.toArray()` 对齐 cjc 1.0.5 —— 返回 `Array<(K, V)>`，
    /// 按 w69d 的「插入序键表」（map+16 指针 / map+24 长度）遍历，逐项用
    /// contains 跳过已删除键、用 get 读取当前值，打包为 16 字节元组 [key@0][val@8]
    /// 并存入 4 字节指针数组（与 __arr_zip / TupleNew 布局一致）。
    /// w94a：eq_fn != 0 时逐键改用 `__hashmap_contains_struct`/`__hashmap_get_struct`
    /// （用户 Hashable 键按值语义判等/取值）。
    fn build_rt_hashmap_to_array(&self) -> wasm_encoder::Function {
        use wasm_encoder::Instruction::*;
        let mem = |o: u64, a: u32| MemArg { offset: o, align: a, memory_index: 0 };
        let alloc_idx = self.func_indices.get(RT_ALLOC).copied().unwrap_or(0);
        let contains_idx = self.func_indices.get(RT_HASHMAP_CONTAINS).copied().unwrap_or(0);
        let contains_str_idx = self.func_indices.get(RT_HASHMAP_CONTAINS_STR).copied().unwrap_or(0);
        let get_idx = self.func_indices.get(RT_HASHMAP_GET).copied().unwrap_or(0);
        let get_str_idx = self.func_indices.get(RT_HASHMAP_GET_STR).copied().unwrap_or(0);
        let contains_struct_idx = self.func_indices.get(RT_HASHMAP_CONTAINS_STRUCT).copied().unwrap_or(0);
        let get_struct_idx = self.func_indices.get(RT_HASHMAP_GET_STRUCT).copied().unwrap_or(0);
        let hashop = self.func_indices.get(RT_HASHMAP_STRUCT_HASHOP).copied();
        let hash_ty = self.find_or_create_func_type_idx(&[ValType::I32], &[ValType::I64]);
        // params: 0=map, 1=key_is_str, 2=eq_fn, 3=hash_fn（w147b）。
        // 原局部 3（ord）改由可写形参槽 3 承载，4..13 不变；14=key 15=val(i64)；
        // 16=hash_fn 拷贝(i32)；17=entry(i64)。
        let mut f = wasm_encoder::Function::new(vec![
            (10, ValType::I32), (2, ValType::I64), (1, ValType::I32), (1, ValType::I64),
        ]);
        f.instruction(&LocalGet(3)); f.instruction(&LocalSet(16));
        // ord = map[16]; olen = map[24]
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(16, 2))); f.instruction(&LocalSet(3));
        f.instruction(&LocalGet(0)); f.instruction(&I32Load(mem(24, 2))); f.instruction(&LocalSet(4));
        // count = 0; i = 0
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(6));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(5));
        // ── 第一趟：统计存活条目 ──
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(5)); f.instruction(&LocalGet(4)); f.instruction(&I32GeU);
        f.instruction(&BrIf(1));
        // key = ord[i]
        f.instruction(&LocalGet(3)); f.instruction(&LocalGet(5)); f.instruction(&I32Const(8));
        f.instruction(&I32Mul); f.instruction(&I32Add); f.instruction(&I64Load(mem(0, 3)));
        f.instruction(&LocalSet(14));
        // live = contains(map, key)
        f.instruction(&LocalGet(2));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(1));
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(14)); f.instruction(&I32WrapI64);
        f.instruction(&Call(contains_str_idx));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(14)); f.instruction(&Call(contains_idx));
        f.instruction(&End);
        f.instruction(&Else);
        if let Some(hop_idx) = hashop {
            // w147b：entry = hashop(map, key, hash_fn(key), hash_fn, eq_fn, 1)
            f.instruction(&LocalGet(0));
            f.instruction(&LocalGet(14));
            f.instruction(&LocalGet(14)); f.instruction(&I32WrapI64);
            f.instruction(&LocalGet(16));
            f.instruction(&CallIndirect { type_index: hash_ty, table_index: 0 });
            f.instruction(&LocalGet(16));
            f.instruction(&LocalGet(2));
            f.instruction(&I32Const(1));
            f.instruction(&Call(hop_idx));
            f.instruction(&LocalSet(17));
            f.instruction(&LocalGet(17));
            f.instruction(&I64Const(0));
            f.instruction(&I64Ne);
        } else {
            f.instruction(&LocalGet(0)); f.instruction(&LocalGet(14)); f.instruction(&LocalGet(2));
            f.instruction(&Call(contains_struct_idx));
        }
        f.instruction(&End);
        f.instruction(&LocalSet(10));
        // if live: count++
        f.instruction(&LocalGet(10));
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(6)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(6));
        f.instruction(&End);
        // i++
        f.instruction(&LocalGet(5)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(5));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        // dst = alloc(4 + count*4); dst[0] = count
        f.instruction(&I32Const(4));
        f.instruction(&LocalGet(6)); f.instruction(&I32Const(4)); f.instruction(&I32Mul); f.instruction(&I32Add);
        f.instruction(&Call(alloc_idx));
        f.instruction(&LocalSet(7));
        f.instruction(&LocalGet(7)); f.instruction(&LocalGet(6)); f.instruction(&I32Store(mem(0, 2)));
        // out = 0; i = 0
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(9));
        f.instruction(&I32Const(0)); f.instruction(&LocalSet(5));
        // ── 第二趟：打包元组 ──
        f.instruction(&Block(wasm_encoder::BlockType::Empty));
        f.instruction(&Loop(wasm_encoder::BlockType::Empty));
        f.instruction(&LocalGet(5)); f.instruction(&LocalGet(4)); f.instruction(&I32GeU);
        f.instruction(&BrIf(1));
        f.instruction(&LocalGet(3)); f.instruction(&LocalGet(5)); f.instruction(&I32Const(8));
        f.instruction(&I32Mul); f.instruction(&I32Add); f.instruction(&I64Load(mem(0, 3)));
        f.instruction(&LocalSet(14));
        // live = contains(map, key)
        f.instruction(&LocalGet(2));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(1));
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I32)));
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(14)); f.instruction(&I32WrapI64);
        f.instruction(&Call(contains_str_idx));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(14)); f.instruction(&Call(contains_idx));
        f.instruction(&End);
        f.instruction(&Else);
        if let Some(hop_idx) = hashop {
            // w147b：entry = hashop(map, key, hash_fn(key), hash_fn, eq_fn, 1)
            f.instruction(&LocalGet(0));
            f.instruction(&LocalGet(14));
            f.instruction(&LocalGet(14)); f.instruction(&I32WrapI64);
            f.instruction(&LocalGet(16));
            f.instruction(&CallIndirect { type_index: hash_ty, table_index: 0 });
            f.instruction(&LocalGet(16));
            f.instruction(&LocalGet(2));
            f.instruction(&I32Const(1));
            f.instruction(&Call(hop_idx));
            f.instruction(&LocalSet(17));
            f.instruction(&LocalGet(17));
            f.instruction(&I64Const(0));
            f.instruction(&I64Ne);
        } else {
            f.instruction(&LocalGet(0)); f.instruction(&LocalGet(14)); f.instruction(&LocalGet(2));
            f.instruction(&Call(contains_struct_idx));
        }
        f.instruction(&End);
        f.instruction(&LocalSet(10));
        f.instruction(&LocalGet(10));
        f.instruction(&If(wasm_encoder::BlockType::Empty));
        // tup = alloc(16); tup[0] = key
        f.instruction(&I32Const(16)); f.instruction(&Call(alloc_idx)); f.instruction(&LocalSet(8));
        f.instruction(&LocalGet(8)); f.instruction(&LocalGet(14)); f.instruction(&I64Store(mem(0, 3)));
        // val = get(map, key)
        f.instruction(&LocalGet(2));
        f.instruction(&I32Eqz);
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&LocalGet(1));
        f.instruction(&If(wasm_encoder::BlockType::Result(ValType::I64)));
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(14)); f.instruction(&I32WrapI64);
        f.instruction(&Call(get_str_idx));
        f.instruction(&Else);
        f.instruction(&LocalGet(0)); f.instruction(&LocalGet(14)); f.instruction(&Call(get_idx));
        f.instruction(&End);
        f.instruction(&Else);
        if hashop.is_some() {
            // w147b：val = i64.load(entry+12)（第二趟 live 计算已把 entry 存入局部 17）
            f.instruction(&LocalGet(17));
            f.instruction(&I32WrapI64);
            f.instruction(&I64Load(mem(12, 3)));
        } else {
            f.instruction(&LocalGet(0)); f.instruction(&LocalGet(14)); f.instruction(&LocalGet(2));
            f.instruction(&Call(get_struct_idx));
        }
        f.instruction(&End);
        f.instruction(&LocalSet(15));
        // tup[8] = val
        f.instruction(&LocalGet(8)); f.instruction(&LocalGet(15)); f.instruction(&I64Store(mem(8, 3)));
        // dst[4 + out*4] = tup
        f.instruction(&LocalGet(7)); f.instruction(&I32Const(4)); f.instruction(&I32Add);
        f.instruction(&LocalGet(9)); f.instruction(&I32Const(4)); f.instruction(&I32Mul); f.instruction(&I32Add);
        f.instruction(&LocalGet(8)); f.instruction(&I32Store(mem(0, 2)));
        // out++
        f.instruction(&LocalGet(9)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(9));
        f.instruction(&End);
        // i++
        f.instruction(&LocalGet(5)); f.instruction(&I32Const(1)); f.instruction(&I32Add); f.instruction(&LocalSet(5));
        f.instruction(&Br(0));
        f.instruction(&End);
        f.instruction(&End);
        f.instruction(&LocalGet(7));
        f.instruction(&End);
        f
    }
}

impl Default for CHIRCodeGen {
    fn default() -> Self {
        Self::new()
    }
}

// ─── 辅助函数 ─────────────────────────────────────────────────────────────────

/// 根据 AST 返回类型计算 WASM 结果类型列表
fn wasm_result_tys(ty: &Type, wasm_ty: ValType) -> Vec<ValType> {
    match ty {
        Type::Unit | Type::Nothing => vec![],
        _ => vec![wasm_ty],
    }
}

/// 检查块是否包含显式 return 语句（递归检查嵌套 Block/If）
fn block_has_return(block: &CHIRBlock) -> bool {
    for s in &block.stmts {
        if matches!(s, CHIRStmt::Return(_)) { return true; }
        if let CHIRStmt::Expr(expr) = s {
            if expr_has_return(expr) { return true; }
        }
    }
    if let Some(ref result) = block.result {
        if expr_has_return(result) { return true; }
    }
    false
}

fn expr_has_return(expr: &CHIRExpr) -> bool {
    match &expr.kind {
        CHIRExprKind::Block(b) => block_has_return(b),
        CHIRExprKind::If { then_block, else_block, .. } => {
            block_has_return(then_block) || else_block.as_ref().map_or(false, block_has_return)
        }
        _ => false,
    }
}

/// 推入类型对应的零值
fn emit_zero(ty: ValType, func: &mut wasm_encoder::Function) {
    match ty {
        ValType::I32 => { func.instruction(&Instruction::I32Const(0)); }
        ValType::I64 => { func.instruction(&Instruction::I64Const(0)); }
        ValType::F32 => { func.instruction(&Instruction::F32Const(0.0)); }
        ValType::F64 => { func.instruction(&Instruction::F64Const(0.0)); }
        _ => {}
    }
}

/// 生成 load 指令
fn emit_load(ty: ValType, func: &mut wasm_encoder::Function) {
    match ty {
        ValType::I32 => { func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 })); }
        ValType::I64 => { func.instruction(&Instruction::I64Load(MemArg { offset: 0, align: 3, memory_index: 0 })); }
        ValType::F32 => { func.instruction(&Instruction::F32Load(MemArg { offset: 0, align: 2, memory_index: 0 })); }
        ValType::F64 => { func.instruction(&Instruction::F64Load(MemArg { offset: 0, align: 3, memory_index: 0 })); }
        _ => {}
    }
}

/// w81c(D14)：按嵌套元组模式的索引路径从 subject 元组指针取值。
/// `path` 前 len-1 个索引处读取 i32 得下一层元组指针（槽宽 8 字节），
/// 末索引处按 `wasm_ty` 读取最终值。subject 指针存于 MATCH_SAVE(60)。
fn emit_tuple_nested_value(path: &[usize], wasm_ty: ValType, func: &mut wasm_encoder::Function) {
    const MATCH_SAVE: i32 = 60;
    func.instruction(&Instruction::I32Const(MATCH_SAVE));
    func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
    let n = path.len();
    for (k, &idx) in path.iter().enumerate() {
        if idx > 0 {
            func.instruction(&Instruction::I32Const((idx * 8) as i32));
            func.instruction(&Instruction::I32Add);
        }
        if k + 1 < n {
            // 中间层：读取下一层元组指针
            func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
        } else {
            // 末层：读取最终值
            emit_load(wasm_ty, func);
        }
    }
}

/// w89a(D5/D6)：按元组索引路径取元素槽内的 i32 值（枚举值：含载荷枚举为
/// 对象指针，否则为判别值）。subject 指针存于 MATCH_SAVE(60)。
fn emit_tuple_path_i32(path: &[usize], func: &mut wasm_encoder::Function) {
    const MATCH_SAVE: i32 = 60;
    func.instruction(&Instruction::I32Const(MATCH_SAVE));
    func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
    for &idx in path {
        if idx > 0 {
            func.instruction(&Instruction::I32Const((idx * 8) as i32));
            func.instruction(&Instruction::I32Add);
        }
        // 每层槽宽 8 字节；读低 32 位即该层指针/最终 i32 值。
        func.instruction(&Instruction::I32Load(MemArg { offset: 0, align: 2, memory_index: 0 }));
    }
}

/// w89a(D5/D6)：按类型以指定偏移加载（用于枚举变体载荷 ptr+4）。
fn emit_load_offset(ty: ValType, offset: u64, func: &mut wasm_encoder::Function) {
    match ty {
        ValType::I32 => { func.instruction(&Instruction::I32Load(MemArg { offset, align: 2, memory_index: 0 })); }
        ValType::I64 => { func.instruction(&Instruction::I64Load(MemArg { offset, align: 3, memory_index: 0 })); }
        ValType::F32 => { func.instruction(&Instruction::F32Load(MemArg { offset, align: 2, memory_index: 0 })); }
        ValType::F64 => { func.instruction(&Instruction::F64Load(MemArg { offset, align: 3, memory_index: 0 })); }
        _ => {}
    }
}

/// 生成 store 指令
fn emit_store(ty: ValType, func: &mut wasm_encoder::Function) {
    match ty {
        ValType::I32 => { func.instruction(&Instruction::I32Store(MemArg { offset: 0, align: 2, memory_index: 0 })); }
        ValType::I64 => { func.instruction(&Instruction::I64Store(MemArg { offset: 0, align: 3, memory_index: 0 })); }
        ValType::F32 => { func.instruction(&Instruction::F32Store(MemArg { offset: 0, align: 2, memory_index: 0 })); }
        ValType::F64 => { func.instruction(&Instruction::F64Store(MemArg { offset: 0, align: 3, memory_index: 0 })); }
        _ => {}
    }
}

/// 按 AST 类型生成 store 指令
fn emit_store_by_type(ty: &Type, func: &mut wasm_encoder::Function) {
    emit_store(ty.to_wasm(), func);
}

/// 获取 ValType 的字节大小
fn wasm_ty_bytes(ty: ValType) -> u32 {
    match ty {
        ValType::I32 | ValType::F32 => 4,
        ValType::I64 | ValType::F64 => 8,
        _ => 4,
    }
}

/// 遍历 CHIR 块，收集 let 语句分配的局部变量 (idx, wasm_ty)，只收集 idx >= param_count 的
fn collect_locals_from_block(block: &CHIRBlock, param_count: u32, out: &mut Vec<(u32, ValType)>) {
    for stmt in &block.stmts {
        collect_locals_from_stmt(stmt, param_count, out);
    }
    // 遍历 block.result，其中的嵌套 Block 可能含有 Let 语句
    if let Some(result) = &block.result {
        collect_locals_from_expr(result, param_count, out);
    }
}

fn collect_locals_from_stmt(stmt: &CHIRStmt, param_count: u32, out: &mut Vec<(u32, ValType)>) {
    match stmt {
        CHIRStmt::Let { local_idx, value } => {
            if *local_idx >= param_count {
                out.push((*local_idx, value.wasm_ty));
            }
        }
        CHIRStmt::While { body, .. } | CHIRStmt::Loop { body } => {
            collect_locals_from_block(body, param_count, out);
        }
        CHIRStmt::Expr(expr) => {
            collect_locals_from_expr(expr, param_count, out);
        }
        _ => {}
    }
}

fn collect_locals_from_expr(expr: &CHIRExpr, param_count: u32, out: &mut Vec<(u32, ValType)>) {
    match &expr.kind {
        CHIRExprKind::If { then_block, else_block, .. } => {
            collect_locals_from_block(then_block, param_count, out);
            if let Some(b) = else_block {
                collect_locals_from_block(b, param_count, out);
            }
        }
        CHIRExprKind::Block(b) => {
            collect_locals_from_block(b, param_count, out);
        }
        CHIRExprKind::Print { arg, .. } => {
            if let Some(a) = arg {
                collect_locals_from_expr(a, param_count, out);
            }
        }
        _ => {}
    }
}

/// 将 (idx, wasm_ty) 列表压缩为 wasm_encoder 的 run-length 格式 (count, ValType)
/// 处理索引空洞：在不连续的索引间插入 I32 占位，保证 WASM locals 声明与实际使用的索引一致
/// param_count：函数参数数量，用于计算首个 local 之前的初始间隙
fn run_length_encode_locals(locals: &[(u32, ValType)], param_count: u32) -> Vec<(u32, ValType)> {
    if locals.is_empty() {
        return vec![];
    }
    let mut result: Vec<(u32, ValType)> = Vec::new();
    let mut prev_idx: Option<u32> = None;

    for &(idx, ty) in locals {
        let gap = match prev_idx {
            Some(p) => idx.saturating_sub(p + 1),
            None => idx.saturating_sub(param_count),
        };
        if gap > 0 {
            if let Some(last) = result.last_mut() {
                if last.1 == ValType::I32 {
                    last.0 += gap;
                } else {
                    result.push((gap, ValType::I32));
                }
            } else {
                result.push((gap, ValType::I32));
            }
        }
        if let Some(last) = result.last_mut() {
            if last.1 == ty {
                last.0 += 1;
                prev_idx = Some(idx);
                continue;
            }
        }
        result.push((1, ty));
        prev_idx = Some(idx);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chir::{CHIRFunction, CHIRBlock, CHIRParam, CHIRProgram, CHIRGlobal, CHIRMatchArm, CHIRPattern, CHIRLValue};

    fn make_func(name: &str, params: Vec<CHIRParam>, return_ty: Type, body: CHIRBlock) -> CHIRFunction {
        let return_wasm_ty = match &return_ty {
            Type::Unit | Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        CHIRFunction {
            name: name.into(),
            params,
            return_ty,
            return_wasm_ty,
            locals: vec![],
            body,
            local_wasm_types: HashMap::new(),
            overflow_mode: Default::default(),
        }
    }

    fn make_program(functions: Vec<CHIRFunction>) -> CHIRProgram {
        CHIRProgram {
            functions,
            structs: vec![],
            classes: vec![],
            class_ids: std::collections::HashMap::new(),
            enums: vec![],
            globals: vec![],
        }
    }

    fn validate_wasm(bytes: &[u8]) -> bool {
        // WASM magic number: \0asm (0x00 0x61 0x73 0x6d)
        bytes.len() >= 8 && bytes[0..4] == [0x00, 0x61, 0x73, 0x6d]
    }

    // ─── run_length_encode_locals ───

    #[test]
    fn test_rle_empty() {
        assert!(run_length_encode_locals(&[], 0).is_empty());
    }

    #[test]
    fn test_rle_consecutive_same_type() {
        let locals = vec![(0, ValType::I32), (1, ValType::I32), (2, ValType::I32)];
        let result = run_length_encode_locals(&locals, 0);
        assert_eq!(result, vec![(3, ValType::I32)]);
    }

    #[test]
    fn test_rle_different_types() {
        let locals = vec![(0, ValType::I32), (1, ValType::I64), (2, ValType::F64)];
        let result = run_length_encode_locals(&locals, 0);
        assert_eq!(result, vec![(1, ValType::I32), (1, ValType::I64), (1, ValType::F64)]);
    }

    #[test]
    fn test_rle_with_gap() {
        let locals = vec![(0, ValType::I64), (3, ValType::F64)];
        let result = run_length_encode_locals(&locals, 0);
        assert_eq!(result, vec![(1, ValType::I64), (2, ValType::I32), (1, ValType::F64)]);
    }

    #[test]
    fn test_rle_with_param_offset() {
        let locals = vec![(2, ValType::I64)];
        let result = run_length_encode_locals(&locals, 2);
        assert_eq!(result, vec![(1, ValType::I64)]);
    }

    // ─── collect_locals ───

    #[test]
    fn test_collect_locals_let() {
        let block = CHIRBlock {
            stmts: vec![
                CHIRStmt::Let {
                    local_idx: 1,
                    value: CHIRExpr::int_const(42, Type::Int64),
                },
            ],
            result: None,
        };
        let mut out = vec![];
        collect_locals_from_block(&block, 1, &mut out);
        assert_eq!(out, vec![(1, ValType::I64)]);
    }

    #[test]
    fn test_collect_locals_nested_while() {
        let block = CHIRBlock {
            stmts: vec![
                CHIRStmt::While {
                    cond: CHIRExpr::bool_const(true),
                    body: CHIRBlock {
                        stmts: vec![CHIRStmt::Let {
                            local_idx: 2,
                            value: CHIRExpr::new(CHIRExprKind::Float(1.0), Type::Float64, ValType::F64),
                        }],
                        result: None,
                    },
                },
            ],
            result: None,
        };
        let mut out = vec![];
        collect_locals_from_block(&block, 0, &mut out);
        assert!(out.iter().any(|&(idx, ty)| idx == 2 && ty == ValType::F64));
    }

    // ─── expr_produces_wasm_value ───

    #[test]
    fn test_expr_produces_value_integer() {
        assert!(CHIRCodeGen::expr_produces_wasm_value(
            &CHIRExpr::int_const(42, Type::Int64)
        ));
    }

    #[test]
    fn test_expr_produces_value_unit() {
        let expr = CHIRExpr::new(CHIRExprKind::Nop, Type::Unit, ValType::I32);
        assert!(!CHIRCodeGen::expr_produces_wasm_value(&expr));
    }

    #[test]
    fn test_expr_produces_value_print() {
        let expr = CHIRExpr::new(
            CHIRExprKind::Print { arg: None, newline: true, fd: 1 },
            Type::Unit, ValType::I32,
        );
        assert!(!CHIRCodeGen::expr_produces_wasm_value(&expr));
    }

    // ─── expr_produces_wasm_value_ctx ───

    #[test]
    fn test_expr_produces_value_ctx_void_call() {
        let mut gen = CHIRCodeGen::new();
        gen.func_void_map.insert(5, true);

        let call = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: 5, args: vec![] },
            Type::Unit, ValType::I32,
        );
        assert!(!gen.expr_produces_wasm_value_ctx(&call));
    }

    #[test]
    fn test_expr_produces_value_ctx_non_void_call() {
        let mut gen = CHIRCodeGen::new();
        gen.func_void_map.insert(6, false);

        let call = CHIRExpr::new(
            CHIRExprKind::Call { func_idx: 6, args: vec![] },
            Type::Int64, ValType::I64,
        );
        assert!(gen.expr_produces_wasm_value_ctx(&call));
    }

    #[test]
    fn test_expr_produces_value_ctx_if() {
        let mut gen = CHIRCodeGen::new();
        let if_expr = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(CHIRExpr::bool_const(true)),
                then_block: CHIRBlock::from_expr(CHIRExpr::int_const(1, Type::Int64)),
                else_block: Some(CHIRBlock::from_expr(CHIRExpr::int_const(2, Type::Int64))),
            },
            Type::Int64, ValType::I64,
        );
        assert!(gen.expr_produces_wasm_value_ctx(&if_expr));
    }

    #[test]
    fn test_expr_produces_value_ctx_block() {
        let mut gen = CHIRCodeGen::new();
        let block_expr = CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock::from_expr(CHIRExpr::bool_const(true))),
            Type::Bool, ValType::I32,
        );
        assert!(gen.expr_produces_wasm_value_ctx(&block_expr));
    }

    #[test]
    fn test_expr_produces_value_ctx_empty_block() {
        let mut gen = CHIRCodeGen::new();
        let block_expr = CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock::empty()),
            Type::Bool, ValType::I32,
        );
        assert!(!gen.expr_produces_wasm_value_ctx(&block_expr));
    }

    // ─── 端到端生成 ───

    #[test]
    fn test_generate_empty_program() {
        let prog = make_program(vec![]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_simple_return() {
        let body = CHIRBlock {
            stmts: vec![CHIRStmt::Return(Some(CHIRExpr::int_const(42, Type::Int64)))],
            result: None,
        };
        let func = make_func("main", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_void_function() {
        let body = CHIRBlock {
            stmts: vec![CHIRStmt::Return(None)],
            result: None,
        };
        let func = make_func("doNothing", vec![], Type::Unit, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_with_locals() {
        let body = CHIRBlock {
            stmts: vec![
                CHIRStmt::Let {
                    local_idx: 0,
                    value: CHIRExpr::int_const(10, Type::Int64),
                },
                CHIRStmt::Return(Some(CHIRExpr::new(
                    CHIRExprKind::Local(0), Type::Int64, ValType::I64,
                ))),
            ],
            result: None,
        };
        let func = make_func("test", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_binary_expr() {
        let body = CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: BinOp::Add,
                    left: Box::new(CHIRExpr::int_const(1, Type::Int64)),
                    right: Box::new(CHIRExpr::int_const(2, Type::Int64)),
                },
                Type::Int64, ValType::I64,
            ))),
        };
        let func = make_func("add", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_if_expr() {
        let body = CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(CHIRExpr::bool_const(true)),
                    then_block: CHIRBlock::from_expr(CHIRExpr::int_const(1, Type::Int64)),
                    else_block: Some(CHIRBlock::from_expr(CHIRExpr::int_const(2, Type::Int64))),
                },
                Type::Int64, ValType::I64,
            ))),
        };
        let func = make_func("test_if", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_void_if_in_void_func() {
        let body = CHIRBlock {
            stmts: vec![CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(CHIRExpr::bool_const(true)),
                    then_block: CHIRBlock::from_expr(CHIRExpr::int_const(1, Type::Int64)),
                    else_block: Some(CHIRBlock::from_expr(CHIRExpr::int_const(2, Type::Int64))),
                },
                Type::Int64, ValType::I64,
            ))],
            result: None,
        };
        let func = make_func("test", vec![], Type::Unit, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_while_loop() {
        let body = CHIRBlock {
            stmts: vec![CHIRStmt::While {
                cond: CHIRExpr::bool_const(false),
                body: CHIRBlock { stmts: vec![CHIRStmt::Break], result: None },
            }],
            result: None,
        };
        let func = make_func("test_while", vec![], Type::Unit, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_with_params() {
        let body = CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: BinOp::Add,
                    left: Box::new(CHIRExpr::new(CHIRExprKind::Local(0), Type::Int64, ValType::I64)),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Local(1), Type::Int64, ValType::I64)),
                },
                Type::Int64, ValType::I64,
            ))),
        };
        let func = make_func("add", vec![
            CHIRParam { name: "a".into(), ty: Type::Int64, wasm_ty: ValType::I64, local_idx: 0 },
            CHIRParam { name: "b".into(), ty: Type::Int64, wasm_ty: ValType::I64, local_idx: 1 },
        ], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_cast() {
        let body = CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::Cast {
                    expr: Box::new(CHIRExpr::int_const(42, Type::Int64)),
                    from_ty: ValType::I64,
                    to_ty: ValType::I32,
                },
                Type::Int32, ValType::I32,
            ))),
        };
        let func = make_func("cast_test", vec![], Type::Int32, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_unary() {
        let body = CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(CHIRExpr::int_const(42, Type::Int64)),
                },
                Type::Int64, ValType::I64,
            ))),
        };
        let func = make_func("neg_test", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_multiple_funcs() {
        let f1 = make_func("foo", vec![], Type::Int64, CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::int_const(1, Type::Int64))),
        });
        let f2_body = CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::Call {
                    func_idx: 2, // foo is at IMPORT_COUNT + 0 = 2
                    args: vec![],
                },
                Type::Int64, ValType::I64,
            ))),
        };
        let f2 = make_func("bar", vec![], Type::Int64, f2_body);
        let prog = make_program(vec![f1, f2]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_print() {
        let body = CHIRBlock {
            stmts: vec![CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Print {
                    arg: Some(Box::new(CHIRExpr::int_const(42, Type::Int64))),
                    newline: true,
                    fd: 1,
                },
                Type::Unit, ValType::I32,
            ))],
            result: None,
        };
        let func = make_func("test_print", vec![], Type::Unit, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_intern_string() {
        let mut gen = CHIRCodeGen::new();
        let addr1 = gen.intern_string("hello");
        let addr2 = gen.intern_string("hello");
        let addr3 = gen.intern_string("world");
        assert_eq!(addr1, addr2);
        assert_ne!(addr1, addr3);
    }

    #[test]
    fn test_collect_strings_inside_builtin_is_empty() {
        // w69d（D14）：`"".isEmpty()` 的空串包在 BuiltinStringIsEmpty 内，收集阶段
        // 必须递归进入该节点，否则空串回退到地址 0（isEmpty 恒为 false）。
        let mut gen = CHIRCodeGen::new();
        let inner = CHIRExpr {
            kind: CHIRExprKind::String(String::new()),
            ty: Type::String,
            wasm_ty: ValType::I32,
            span: None,
        };
        let is_empty = CHIRExpr {
            kind: CHIRExprKind::BuiltinStringIsEmpty { val: Box::new(inner) },
            ty: Type::Bool,
            wasm_ty: ValType::I32,
            span: None,
        };
        gen.collect_strings_from_expr(&is_empty);
        assert!(gen.string_addresses.contains_key(""), "empty literal must be interned");
    }

    #[test]
    fn test_generate_assign_local() {
        let body = CHIRBlock {
            stmts: vec![
                CHIRStmt::Let { local_idx: 0, value: CHIRExpr::int_const(0, Type::Int64) },
                CHIRStmt::Assign {
                    target: CHIRLValue::Local(0),
                    value: CHIRExpr::int_const(42, Type::Int64),
                },
                CHIRStmt::Return(Some(CHIRExpr::new(CHIRExprKind::Local(0), Type::Int64, ValType::I64))),
            ],
            result: None,
        };
        let func = make_func("test_assign", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_block_expr() {
        let body = CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::Block(CHIRBlock {
                    stmts: vec![],
                    result: Some(Box::new(CHIRExpr::int_const(99, Type::Int64))),
                }),
                Type::Int64, ValType::I64,
            ))),
        };
        let func = make_func("block_test", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_comparison_ops() {
        for op in &[BinOp::Lt, BinOp::Gt, BinOp::Eq, BinOp::NotEq, BinOp::LtEq, BinOp::GtEq] {
            let body = CHIRBlock {
                stmts: vec![],
                result: Some(Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: op.clone(),
                        left: Box::new(CHIRExpr::int_const(1, Type::Int64)),
                        right: Box::new(CHIRExpr::int_const(2, Type::Int64)),
                    },
                    Type::Bool, ValType::I32,
                ))),
            };
            let func = make_func("cmp", vec![], Type::Bool, body);
            let prog = make_program(vec![func]);
            let mut gen = CHIRCodeGen::new();
            let bytes = gen.generate(&prog);
            assert!(validate_wasm(&bytes), "Failed for op {:?}", op);
        }
    }

    #[test]
    fn test_generate_match_expr_multiple_arms() {
        let body = CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::Match {
                    subject: Box::new(CHIRExpr::int_const(1, Type::Int64)),
                    arms: vec![
                        CHIRMatchArm { pattern: CHIRPattern::Wildcard, guard: None, body: CHIRBlock {
                            stmts: vec![],
                            result: Some(Box::new(CHIRExpr::int_const(10, Type::Int64))),
                        }},
                    ],
                },
                Type::Int64, ValType::I64,
            ))),
        };
        let func = make_func("m", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_while_with_range_like_cond() {
        let body = CHIRBlock {
            stmts: vec![
                CHIRStmt::Let {
                    local_idx: 1,
                    value: CHIRExpr::int_const(0, Type::Int64),
                },
                CHIRStmt::While {
                    cond: CHIRExpr::new(
                        CHIRExprKind::Binary {
                            op: BinOp::Lt,
                            left: Box::new(CHIRExpr::new(CHIRExprKind::Local(1), Type::Int64, ValType::I64)),
                            right: Box::new(CHIRExpr::int_const(5, Type::Int64)),
                        },
                        Type::Bool, ValType::I32,
                    ),
                    body: CHIRBlock {
                        stmts: vec![
                            CHIRStmt::Assign {
                                target: CHIRLValue::Local(1),
                                value: CHIRExpr::new(
                                    CHIRExprKind::Binary {
                                        op: BinOp::Add,
                                        left: Box::new(CHIRExpr::new(CHIRExprKind::Local(1), Type::Int64, ValType::I64)),
                                        right: Box::new(CHIRExpr::int_const(1, Type::Int64)),
                                    },
                                    Type::Int64, ValType::I64,
                                ),
                            },
                        ],
                        result: None,
                    },
                },
            ],
            result: Some(Box::new(CHIRExpr::new(CHIRExprKind::Local(1), Type::Int64, ValType::I64))),
        };
        let func = make_func("loop_range", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_nested_if_else() {
        let body = CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::If {
                    cond: Box::new(CHIRExpr::bool_const(true)),
                    then_block: CHIRBlock {
                        stmts: vec![],
                        result: Some(Box::new(CHIRExpr::new(
                            CHIRExprKind::If {
                                cond: Box::new(CHIRExpr::bool_const(false)),
                                then_block: CHIRBlock {
                                    stmts: vec![],
                                    result: Some(Box::new(CHIRExpr::int_const(1, Type::Int64))),
                                },
                                else_block: Some(CHIRBlock {
                                    stmts: vec![],
                                    result: Some(Box::new(CHIRExpr::int_const(2, Type::Int64))),
                                }),
                            },
                            Type::Int64, ValType::I64,
                        ))),
                    },
                    else_block: Some(CHIRBlock {
                        stmts: vec![],
                        result: Some(Box::new(CHIRExpr::int_const(3, Type::Int64))),
                    }),
                },
                Type::Int64, ValType::I64,
            ))),
        };
        let func = make_func("nested_if", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_method_call() {
        let body = CHIRBlock {
            stmts: vec![],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::MethodCall {
                    func_idx: Some(1),
                    vtable_offset: None,
                    receiver: Box::new(CHIRExpr::new(CHIRExprKind::Local(0), Type::Int32, ValType::I32)),
                    args: vec![CHIRExpr::int_const(10, Type::Int64)],
                },
                Type::Int64, ValType::I64,
            ))),
        };
        let func = make_func("m", vec![CHIRParam { name: "this".into(), ty: Type::Int32, wasm_ty: ValType::I32, local_idx: 0 }], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    #[test]
    fn test_generate_complex_block_locals_result() {
        let body = CHIRBlock {
            stmts: vec![
                CHIRStmt::Let {
                    local_idx: 1,
                    value: CHIRExpr::int_const(5, Type::Int64),
                },
                CHIRStmt::Let {
                    local_idx: 2,
                    value: CHIRExpr::int_const(10, Type::Int64),
                },
                CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: BinOp::Add,
                        left: Box::new(CHIRExpr::new(CHIRExprKind::Local(1), Type::Int64, ValType::I64)),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Local(2), Type::Int64, ValType::I64)),
                    },
                    Type::Int64, ValType::I64,
                )),
            ],
            result: Some(Box::new(CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: BinOp::Mul,
                    left: Box::new(CHIRExpr::new(CHIRExprKind::Local(1), Type::Int64, ValType::I64)),
                    right: Box::new(CHIRExpr::new(CHIRExprKind::Local(2), Type::Int64, ValType::I64)),
                },
                Type::Int64, ValType::I64,
            ))),
        };
        let func = make_func("complex", vec![], Type::Int64, body);
        let prog = make_program(vec![func]);
        let mut gen = CHIRCodeGen::new();
        let bytes = gen.generate(&prog);
        assert!(validate_wasm(&bytes));
    }

    // ─── w59a: __in_try 异常计数全局槽 ───

    #[test]
    fn test_static_globals_in_try_slot() {
        // w59a：异常状态槽 2=__exc_flag、3=__exc_val、4=__in_try；static 字段从 5 起。
        let mut gen = CHIRCodeGen::new();
        let prog = make_program(vec![]);
        gen.build_static_globals(&prog);
        assert_eq!(gen.static_global_indices.get("__exc_flag").map(|&(i, _)| i), Some(2));
        assert_eq!(gen.static_global_indices.get("__exc_val").map(|&(i, _)| i), Some(3));
        assert_eq!(gen.static_global_indices.get("__in_try").map(|&(i, _)| i), Some(4));
        assert_eq!(
            gen.static_global_indices.get("__in_try").map(|&(_, t)| t),
            Some(ValType::I32)
        );
    }

    #[test]
    fn test_in_try_adjacent_static_slot() {
        // 有 static 字段时：__in_try=4，首个 static 字段分配在 5。
        use crate::ast::{ClassDef, FieldDef, Visibility};
        let mut gen = CHIRCodeGen::new();
        let cls = ClassDef {
            decl_order: 0,
            visibility: Visibility::Public,
            name: "C".into(),
            type_params: vec![],
            constraints: vec![],
            is_abstract: false,
            is_sealed: false,
            is_open: false,
            has_decl_attr: false,
            extends: None,
            implements: vec![],
            supertype_args: vec![],
            fields: vec![FieldDef {
                name: "s".into(),
                ty: Type::Int64,
                default: None,
                is_mut: true,
                is_static: true,
                decl_kw: true,
                is_const: false,
                visibility: Visibility::Public,
            }],
            init: None,
            inits: vec![],
            deinit: None,
            static_init: None,
            methods: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],
        };
        let mut prog = make_program(vec![]);
        prog.classes.push(cls);
        gen.build_static_globals(&prog);
        assert_eq!(gen.static_global_indices.get("__in_try").map(|&(i, _)| i), Some(4));
        assert_eq!(
            gen.static_global_indices.get("__static_C_s").map(|&(i, _)| i),
            Some(5)
        );
    }

    #[test]
    fn test_w97a_backshift_delete_encodes() {
        // w97a（NFB1）：后向簇重排删除助手应产生可编码的非平凡指令流。
        // 局部编号采用 i64 remove 布局：cap=2 entries=3 hole=4 addr=6
        // j=7 addr_j=8 k(home)=9 val_i64=10。
        let mut f = wasm_encoder::Function::new([
            (8u32, ValType::I32),
            (1u32, ValType::I64),
        ]);
        CHIRCodeGen::emit_hashset_backshift_delete(
            &mut f, 2, 3, 4, 6, 7, 8, 9, 10, None,
        );
        let mut bytes = Vec::new();
        <wasm_encoder::Function as wasm_encoder::Encode>::encode(&f, &mut bytes);
        assert!(
            bytes.len() > 32,
            "backshift body should be non-trivial, got {} bytes",
            bytes.len()
        );
    }

    #[test]
    fn test_w131a_rt_math_sin_cos_double_double_reduction() {
        // w131a：sin 的区间缩减升级为二重化 2π（HI+LO + two_prod）+ |x|<2^52·2π
        // 守卫；cos 先缩减到 [-π,π] 再加 π/2 调 sin（避免大角度 x+π/2 被 ulp 吞掉）。
        // 此处校验两条运行时函数都能编码为包含二重化缩减的非平凡函数体。
        let sin = CHIRCodeGen::build_rt_math_sin();
        let mut sin_bytes = Vec::new();
        <wasm_encoder::Function as wasm_encoder::Encode>::encode(&sin, &mut sin_bytes);
        assert!(sin_bytes.len() > 64, "sin body too small: {} bytes", sin_bytes.len());

        let cos = CHIRCodeGen::build_rt_math_cos(0);
        let mut cos_bytes = Vec::new();
        <wasm_encoder::Function as wasm_encoder::Encode>::encode(&cos, &mut cos_bytes);
        assert!(cos_bytes.len() > 64, "cos body too small: {} bytes", cos_bytes.len());
    }

    // ─── w209a：CHIR 逻辑与/或统一按短路发射 ──────────────────────────────
    //
    // 背景（w208a）：CHIR 里手工构造的 `Binary { LogicalAnd, ... }` 过去被
    // 发射成 `i32.and`，两侧都会求值，导致「槽位非空 && 读取槽位」对空槽
    // 解引用。现在 emit_expr 对逻辑二元运算统一走 emit_logical_short_circuit。

    /// 地址 0x7FFF_0000 远超线性内存上限（8 MiB..512 MiB），一旦被求值必 trap。
    fn w209a_trapping_load() -> CHIRExpr {
        CHIRExpr::new(
            CHIRExprKind::Load {
                ptr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Integer(0x7FFF_0000),
                    Type::Int32,
                    ValType::I32,
                )),
                offset: 0,
                align: 2,
            },
            Type::Int32,
            ValType::I32,
        )
    }

    /// 右侧用一个带辨识度的 call 指令（0x10 0x7E）标记。
    fn w209a_marker_call() -> CHIRExpr {
        CHIRExpr::new(
            CHIRExprKind::Call { func_idx: 0x7E, args: vec![] },
            Type::Bool,
            ValType::I32,
        )
    }

    fn w209a_encode(expr: &CHIRExpr) -> Vec<u8> {
        let gen = CHIRCodeGen::new();
        let mut f = wasm_encoder::Function::new(vec![]);
        gen.emit_expr(expr, &mut f);
        let mut bytes = Vec::new();
        <wasm_encoder::Function as wasm_encoder::Encode>::encode(&f, &mut bytes);
        bytes
    }

    #[test]
    fn test_w209a_logical_and_rhs_is_in_then_branch() {
        // `false && call()`：右侧只能在 `if` 的 then 分支里（左为假时不执行）。
        let expr = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: BinOp::LogicalAnd,
                left: Box::new(CHIRExpr::new(CHIRExprKind::Bool(false), Type::Bool, ValType::I32)),
                right: Box::new(w209a_marker_call()),
            },
            Type::Bool,
            ValType::I32,
        );
        let bytes = w209a_encode(&expr);
        let if_pos = bytes.iter().position(|&b| b == 0x04).expect("if opcode");
        let call_pos = bytes
            .windows(2)
            .position(|w| w == [0x10, 0x7E])
            .expect("marker call opcode");
        let else_pos = bytes.iter().position(|&b| b == 0x05).expect("else opcode");
        assert!(
            if_pos < call_pos && call_pos < else_pos,
            "LogicalAnd 右侧必须位于 if 的 then 分支（短路）：if={} call={} else={}",
            if_pos, call_pos, else_pos
        );
        // 不得再出现按位与（0x71 = i32.and）。
        assert!(!bytes.contains(&0x71), "LogicalAnd 不得发射 i32.and");
    }

    #[test]
    fn test_w209a_logical_or_rhs_is_in_else_branch() {
        // `true || call()`：右侧只能在 `if` 的 else 分支里（左为真时不执行）。
        let expr = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: BinOp::LogicalOr,
                left: Box::new(CHIRExpr::new(CHIRExprKind::Bool(true), Type::Bool, ValType::I32)),
                right: Box::new(w209a_marker_call()),
            },
            Type::Bool,
            ValType::I32,
        );
        let bytes = w209a_encode(&expr);
        let if_pos = bytes.iter().position(|&b| b == 0x04).expect("if opcode");
        let else_pos = bytes.iter().position(|&b| b == 0x05).expect("else opcode");
        let call_pos = bytes
            .windows(2)
            .position(|w| w == [0x10, 0x7E])
            .expect("marker call opcode");
        assert!(
            if_pos < else_pos && else_pos < call_pos,
            "LogicalOr 右侧必须位于 if 的 else 分支（短路）：if={} else={} call={}",
            if_pos, else_pos, call_pos
        );
        // 不得再出现按位或（0x72 = i32.or）。
        assert!(!bytes.contains(&0x72), "LogicalOr 不得发射 i32.or");
    }

    fn w209a_wasmtime_available() -> bool {
        std::process::Command::new("wasmtime")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    /// 运行生成模块的导出 `main`，返回 (退出码, stdout)。
    fn w209a_run_main(wasm: &[u8]) -> Option<(i32, String)> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "cjwasm_w209a_{}_{}.wasm",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, wasm).ok()?;
        let out = std::process::Command::new("wasmtime")
            .arg("run")
            .arg("--invoke")
            .arg("main")
            .arg(&path)
            .output()
            .ok()?;
        let _ = std::fs::remove_file(&path);
        Some((
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ))
    }

    fn w209a_compile_source(src: &str) -> Vec<u8> {
        crate::pipeline::compile_source_to_wasm(src).expect("compile ok")
    }

    #[test]
    fn test_w209a_user_and_does_not_evaluate_rhs_when_left_false() {
        if !w209a_wasmtime_available() {
            eprintln!("skip: wasmtime 不在 PATH 上");
            return;
        }
        let src = r#"
var hits = 0
func bump(): Bool {
    hits += 1
    return true
}
main() {
    let a = false
    let r = a && bump()
    println(r)
    println(hits)
    let b = true
    let q = b && bump()
    println(q)
    println(hits)
}
"#;
        let wasm = w209a_compile_source(src);
        let (code, out) = w209a_run_main(&wasm).expect("run");
        assert_eq!(code, 0, "运行失败: {}", out);
        assert_eq!(out, "false\n0\ntrue\n1\n", "&& 右侧副作用执行次数不符");
    }

    #[test]
    fn test_w209a_user_or_does_not_evaluate_rhs_when_left_true() {
        if !w209a_wasmtime_available() {
            eprintln!("skip: wasmtime 不在 PATH 上");
            return;
        }
        let src = r#"
var hits = 0
func bump(): Bool {
    hits += 1
    return true
}
main() {
    let a = true
    let r = a || bump()
    println(r)
    println(hits)
    let b = false
    let q = b || bump()
    println(q)
    println(hits)
}
"#;
        let wasm = w209a_compile_source(src);
        let (code, out) = w209a_run_main(&wasm).expect("run");
        assert_eq!(code, 0, "运行失败: {}", out);
        assert_eq!(out, "true\n0\ntrue\n1\n", "|| 右侧副作用执行次数不符");
    }

    /// 手工构造的循环条件：`空槽检查 && 解引用槽位`。左侧为假时右侧（越界
    /// load）不得求值——否则 w208a 的空槽解引用会重演。
    #[test]
    fn test_w209a_manual_while_cond_does_not_deref_empty_slot() {
        let src = r#"
main() {
    var i = 0
    var s = 0
    while (i < 3) {
        s += i
        i += 1
    }
    println(s)
}
"#;
        let lower = |src: String| {
            std::thread::Builder::new()
                .stack_size(32 * 1024 * 1024)
                .spawn(move || {
                    let mut program = crate::pipeline::parse_source(&src).expect("parse ok");
                    crate::optimizer::optimize_program(&mut program);
                    crate::monomorph::monomorphize_program(&mut program);
                    crate::chir::lower_program(&program).expect("lower ok")
                })
                .expect("spawn")
                .join()
                .expect("join")
        };
        let mut prog = lower(src.to_string());
        let main_fn = prog
            .functions
            .iter_mut()
            .find(|f| f.name == "main")
            .expect("main 函数");
        let mut replaced = false;
        // lowering 会把每条语句包进异常标志守卫的 If 里，while 不一定在顶层，
        // 需递归查找第一个 While 条件。
        fn find_while_in_expr(e: &mut CHIRExpr) -> Option<&mut CHIRExpr> {
            match &mut e.kind {
                CHIRExprKind::If { then_block, else_block, .. } => {
                    if let Some(c) = find_while_in_block(then_block) {
                        return Some(c);
                    }
                    if let Some(eb) = else_block {
                        if let Some(c) = find_while_in_block(eb) {
                            return Some(c);
                        }
                    }
                    None
                }
                CHIRExprKind::Block(b) => find_while_in_block(b),
                CHIRExprKind::Match { arms, .. } => {
                    for arm in arms.iter_mut() {
                        if let Some(c) = find_while_in_block(&mut arm.body) {
                            return Some(c);
                        }
                    }
                    None
                }
                _ => None,
            }
        }
        fn find_while_in_block(block: &mut CHIRBlock) -> Option<&mut CHIRExpr> {
            for stmt in block.stmts.iter_mut() {
                match stmt {
                    CHIRStmt::While { cond, .. } => return Some(cond),
                    CHIRStmt::Loop { body } => {
                        if let Some(c) = find_while_in_block(body) {
                            return Some(c);
                        }
                    }
                    CHIRStmt::Expr(e)
                    | CHIRStmt::Let { value: e, .. }
                    | CHIRStmt::Assign { value: e, .. } => {
                        if let Some(c) = find_while_in_expr(e) {
                            return Some(c);
                        }
                    }
                    CHIRStmt::Return(Some(e)) => {
                        if let Some(c) = find_while_in_expr(e) {
                            return Some(c);
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        {
            let cond = find_while_in_block(&mut main_fn.body).expect("未找到 while 语句");
            // 手工构造 Binary LogicalAnd：左 = 空槽检查（假），右 = 解引用。
            *cond = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: BinOp::LogicalAnd,
                    left: Box::new(CHIRExpr::new(
                        CHIRExprKind::Bool(false),
                        Type::Bool,
                        ValType::I32,
                    )),
                    right: Box::new(w209a_trapping_load()),
                },
                Type::Bool,
                ValType::I32,
            );
            replaced = true;
        }
        assert!(replaced, "未找到 while 语句");
        let mut gen = CHIRCodeGen::new();
        let wasm = gen.generate(&prog);
        if !w209a_wasmtime_available() {
            eprintln!("skip: wasmtime 不在 PATH 上");
            return;
        }
        let (code, out) = w209a_run_main(&wasm).expect("run");
        assert_eq!(code, 0, "空槽右侧被求值（trap）: {}", out);
        assert_eq!(out, "0\n", "循环不应进入，s 应为 0");
    }
}
