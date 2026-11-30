# 阶段 14 —— itable 范围扩展 + GC 元组原型（(String, Int64)）+ 示例/bench

> 分支 `gc-wasmgc` · 基 `ddde00f`（sync #25 ← compat-full@631c947）· 2026-11-30
> 运行期口径：wasmtime 51 实跑；`wasm-validate` 对 WasmGC rec group 误报，不用于 GC 产物判定。

## 0. sync #25（步骤 A，先做）

`compat-full@c1f9975..631c947` 合并入 `gc-wasmgc`，三方合并零冲突：

- w98b：跨包可见性校验（parser/pipeline/sema）+ `struct` 未标注字段默认 `internal`。
  对 `--gc` 多文件示例零误伤（system_test / GC system_test 全绿）。
- w98c：NS8/9/12 sema 推广；NS9 用户键 Hashable+Equatable 完整性。
  该检查正确拒绝了 `gc_hashmap_refs.cj` / `gc_hashset_refs.cj` 中未声明约束的
  class/enum 键（示例先于 NS9），补 `@Derive[Hashable] @Derive[Equatable]` 后
  默认与 `--gc` 实跑仍为 2 / false。GC `__gc_hash*` 用户键路径（类按引用、
  枚举按值）行为不变。
- scripts/system_test.sh mktemp macOS 可移植性修复随同步带入。

sync 门禁：lib 1822/0；system_test 175 PASS / 1 FAIL（gc_set_apis 基线既有 TRAP）/
11 SKIP；CJWASM_GC=1 全 PASS；--gc 确定性 183/183；默认路径 183/183 逐字节
（基线 `/tmp/cjwasm_before14`）；conformance 5132/5132、19917/20069 不变。

## 1. 14a —— itable O(1) 派发放开引用返回与带参方法

阶段 13a 只覆盖「零显式参数 + 标量返回」。本步引入**槽统一签名**并做类型归一化：

- `GcTypeMap::iface_slot_sig: Vec<Option<IfaceSlotSig>>`，`IfaceSlotSig { params,
  ret }`，params 不含接收者，ret `None` = void。
- `normalize_iface_ast_ty`：把接口声明侧解析残留的 `Struct("String")` /
  `Struct("Int64")` 等折叠回核心类型，再经 `gc_wasm_ty` 取表示，使接口签名与
  实现方法签名在 wasm 表示上一致（w66b_edges 曾因 `Struct("String")` vs
  `Type::String` 触发 thunk/call_indirect 类型失配）。
- thunk 统一签名变为 `(ref null $GObject, 显式参数…) -> ret`（void 槽无结果），
  体内 `local.get 0; ref.cast $DeclaringClass; local.get 1..n; call impl`。
- `itable_resolve_impl` 按 arity + **实现签名逐项相等**匹配（同签名重载保守
  放弃），保证 thunk 可无转换转发。
- lowering：O(1) 条件由「零显式参数 + 标量返回」放宽为「接收者为接口静态 ref
  + 实参表示逐一对齐 + 返回表示一致（void 对应 Unit）」；`call_indirect` 传全部
  实参。任何一项不满足仍回落 ref.test 链。

实测（`CJWASM_ITABLE_DEBUG=1`，扩展后的 `gc_iface_itable_dispatch`）：
6 个槽（area/perimeter/kind/scale(k)/label():String/tagged(String):String）全部
走 O(1)，默认 / `--gc` / `--gc+proto` 实跑均 620。w66b_edges（验收探针）输出不变。

## 2. 14b —— GC 元组原型（单形态 `(String, Int64)`）

- GC struct `$GTuple$Str$I64`，字段 `(ref null $Str), i64`，登记在 rec group 末项
  （`reindex_arraylists` 尾部追加，codegen 同序发射）。
- `gc_wasm_ty(Tuple([String, Int64]))` → `(ref $GTuple$Str$I64)`；`TupleNew` 发
  `struct.new`、`TupleGet` 发 `struct.get`；解构 `let (a,b)=t` 走引用语义；
  元组内容相等对 String 分量改用 `__gc_str_eq`。
- **env 门控**：`CJWASM_GC_TUPLE_PROTO=1`（默认关）。仅 `--gc` + GC String 下
  生效；默认路径/普通 `--gc` 产物不受影响。
- **安全网**：`tuple_proto_used`（程序实际使用目标元组）且 `tuple_proto_unsafe`
  为假（目标元组未出现在字段/容器元素/枚举载荷等线性承载位置）才开启；否则
  整体退回线性 8B 元组并触发既有的整程序 String 线性回退。
- HashMap for-in `(k,v)` 单形态试点：开启时 key/val 先合成 GC 元组再按分量
  读取（`__for_gmtup` 局部），关闭/不安全时保持原 `key_at`/`val_at` 直绑。

实测：`gc_tuple_proto.cj` 默认 / `--gc` / `--gc+tuple_proto` 输出一致（末行 703）；
类字段 / `Array<(String,Int64)>` 示例（`/tmp` 探针）在安全网下判 unsafe 并回退，
输出正确。

## 3. 14c —— 示例 / bench

- `tests/examples/gc_iface_itable_dispatch.cj` 扩展：新增 `label(): String` 与
  `tagged(prefix: String): String` 两槽，覆盖直接变量 / 字段 / 数组元素 / 参数
  接收者，期望 620（三种模式实跑均 620）。
- `tests/examples/gc_tuple_proto.cj`：字面量/分量读取/解构/函数参数返回/元组相等/
  HashMap for-in 单形态，末行 703（默认、`--gc`、`--gc+tuple_proto` 一致）。
- bench（`run_gc.py --mode std --repeats 2 --workloads churn,mixed,control`，
  原始数据 `work/results_stage14.json`）见 `GC_BASELINE.md`「阶段 14」段。

## 4. 门禁汇总（阶段 14）

- cargo test --lib（RUST_MIN_STACK=33554432）：1822 passed / 0 failed
- system_test 默认：176 PASS / 1 FAIL（gc_set_apis 基线既有 TRAP）/ 11 SKIP / 188
- CJWASM_GC=1 system_test：177 PASS / 0 FAIL / 11 SKIP
- CJWASM_GC=1 CJWASM_GC_TUPLE_PROTO=1 system_test：177 PASS / 0 FAIL
- CJWASM_GC=1 CJWASM_GC_IFACE_PROTO=1 system_test：176 PASS / 1 FAIL
  （oop_containers_2 的 proto 无效 wasm 为 14a 前既有，逐字节相同）
- 确定性：默认 / --gc / --gc+iface_proto / --gc+tuple_proto 均全量两跑逐字节一致
- 默认路径 vs /tmp/cjwasm_before14：全部既有示例逐字节一致；唯一差异为**有意
  扩展**的 `gc_iface_itable_dispatch.cj`；新文件 `gc_tuple_proto.cj` 为新增
- conformance（默认路径）：正 5132/5132、负 19917/20069 —— 不变

## 5. 已知限制

- 目标元组出现在字段/Array/ArrayList/Map/Option/枚举载荷时原型整体关闭（安全网）。
- 目标元组的 `match` 模式/`toArray()` 的 `Array<(K,V)>` 承载仍未迁移（需要在
  数组元素层引入 `$GArr$GTuple`），当前门控保持线性。
- proto 无效 wasm（oop_containers_2）非本阶段引入，待专门排查。
