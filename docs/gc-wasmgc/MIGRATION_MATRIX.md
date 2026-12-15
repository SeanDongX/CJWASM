# GC 迁移完成度矩阵

> 分支 `gc-wasmgc` · 阶段 15c 初版 / 阶段 24 更新 · 2026-11-30
> 口径：默认路径 = 无 `CJWASM_GC`；`--gc` = `CJWASM_GC=1`（自动安全网）；
> `proto` = 额外置 `CJWASM_GC_IFACE_PROTO=1`；`tuple` = 额外置
> `CJWASM_GC_TUPLE_PROTO=1`。运行期判定一律以 wasmtime 51 实跑为准
> （`wasm-validate` 1.0.42 对 WasmGC rec group 误报，不可用）。

## 1. 类型表示

| Cangjie 构造 | 默认路径 | `--gc`（自动） | 门控 / 安全网 | 备注 |
|---|---|---|---|---|
| 叶子 / 开放类实例 | 线性 bump 分配 | GC `struct $C`（`(ref $C)`） | 安全网把含不可迁移字段的类排除 | G1/G5；RTTI type-id 基址 `CLASS_TYPE_ID_BASE=128`（w108a 方案 A，见 §12） |
| 类继承 | 线性 `[vtable][fields]` | flatten 子类 + `supertype_idx` | 同上 | wasm struct subtyping |
| 值 struct（无接口实现） | 线性值 | **保持线性**（未迁移） | `gc.rs` 仅登记 class 与 `$IBox$`；G2 值 struct 迁移未启用 | 阶段 21 核实：原先「GC `struct $S`」不成立 |
| 枚举 | 线性 tagged | 线性 tagged（未迁移） | — | 暂列未迁移 |
| `Result` | 线性 tagged（`Type::Result` → `i32`） | 线性 tagged（未迁移） | — | 阶段 21b；`Ok/Err` 按枚举变体构造，见 `STAGE21_EVALUATION.md` |
| 接口静态类型（class-only 实现者） | 线性 i32 指针 | `(ref null $GObject)` | 自动使能（9a）；env 可强制 | 7b/7c |
| 接口静态类型（struct/枚举实现者） | 线性 i32 指针 | `(ref null $GObject)` + `$IBox$<T>` 装箱 | **仅 env 强制 proto**（16a）；自动仍回退线性；阶段 24 全量 probes 复验 | 显式存储点（数组元素写 / 接口字段写）18a、构造实参 / 静态字段写 / `ArrayList<接口>` 元素写 / 静态方法实参 19a 补齐，见 §3/§6。阶段 24：b92 缺口闭合——7c 安全网口径扩为 `extends` **或** `implements` 指接口（`class <: 父类 & 接口` 整体回退线性）；`Array<Any>` 迭代改走 GC array 路径，b110a_big 级联缺口消除；全量 probes 1063 例仍有 3 例 proto 独有非法 wasm（`b108b_n05`/`b108b_n07`/`b80_r05_fsm`，阶段 23 前既有），故仍 env 门控、不默认置 1（`STAGE24_EVALUATION.md`） |
| 接口默认方法体 | 线性 | 线性（prototype 自动关闭该程序） | `has_default_method_iface` 阻止自动开启；env 强制 proto 已合法（16a-0）；阶段 23 三模式复验 | 见 §6 |
| `Any` | 线性 `[tag][payload]` | GC `$AnyBox` struct | 值 struct 含 Any 字段时整程序回退线性 | 阶段 10a |
| `String` | 线性 `[len][utf8]` | GC `$Str = array (mut i8)` | 出现线性承载位置 / 未支持方法时整程序回退线性 | G8 |
| `Option<类/接口/String/Any>` | 线性 `[tag][ptr]` | 可空 typed ref（None=null） | 载荷族不可迁移时回退线性 | G3 / 2.2 |
| `Option<值类型>` | 线性 | 线性（未迁移） | — | 阶段 21b 评估：暂不迁移（`STAGE21_EVALUATION.md`） |
| `tuple (String,Int64)` | 线性 8B×2 槽 | 线性（普通 `--gc`） | 仅 `tuple` 门控 + 安全网通过时迁 GC | 14b |
| `Array<(String,Int64)>` | 线性 | 线性 | 仅 `tuple` 门控 | **15b 新增** |
| 值类型标量 | 原生 ValType | 同 | — | — |

## 2. 容器

| 容器 | 默认路径 | `--gc`（自动） | 门控 / 安全网 | 备注 |
|---|---|---|---|---|
| `Array<T=类>` | 线性指针数组 | `array (mut (ref null $T))` | 元素类须在 GC 候选 | G4 |
| `Array<String>` | 线性 | `$GArr$Str`（array of `$Str`） | String 必须走 GC | 6b-1 |
| `Array<Any>` | 线性 | `$GArr$AnyBox` | Any 盒未回退 | 10a |
| `Array<接口>` | 线性 | `$GArr$Iface`（array of `$GObject`） | `proto` 开启 | 8a |
| `Array<(String,Int64)>` | 线性 | 线性（普通 `--gc`） | `tuple` 门控；元素 `$GArr$GTuple$Str$I64` | **15b** |
| `ArrayList<T_ref>` | 线性 | `$GArrayList$T` + `$RefArr` | 按载荷族回退（2.2-1 ANY_REF_LEAK） | pkg4 |
| `ArrayList<标量>` | 线性 | 线性 | — | — |
| `HashMap<K,V>` 引用键值 | 线性 | `$GHashMap$K$V` + `$GHashRefArr` | NS9 用户键须 `@Derive[Hashable,Equatable]` | 阶段 4 |
| `HashSet<T_ref>` | 线性 | `$GHashSet$T` | 同上 | 阶段 4 |
| `HashMap/HashSet<标量>` | 线性 | 线性（运行时助手） | w99b 插入序（48B 头） | — |

## 3. 派发

| 派发形态 | 默认路径 | `--gc` | `proto` | 备注 |
|---|---|---|---|---|
| 类虚方法（有继承） | 全局表 `call_indirect` | 同（静态解析 + vtable 槽占位） | — | 无 benchmark 热点 |
| 接口方法（class 实现者） | 线性 vtable | ref.test 链 | **itable O(1)**（槽统一签名，14a） | 14b/14a |
| 接口方法（struct/enum 实现者） | 线性 | 线性 | **装箱 + itable thunk 解包转发**（16a） | `$IBox$<T>.payload` → 线性 this；默认方法经接口默认体 |
| 接口槽显式存储（`arr[i] = S(..)` / `obj.f = S(..)`） | 线性 i32 写 | 线性 i32 写 | **18a：存储点复用 16a `$IBox$` 装箱**（`array.set`/`struct.set`） | 仅 `proto_iface` 下 emit；默认/普通 `--gc` 字节零改动 |
| 接口槽其余承载点（构造实参 / 静态字段写 / `ArrayList<接口>` 元素写 / 静态方法实参） | 线性 i32 | 线性 i32 | **19a：复用 16a/18a `$IBox$` 装箱**（NO-SIG 回退、`CHIRLValue::Global`、`anyref` 元素槽、`ClassName.method` 实参） | 仅 `proto_iface`；默认路径零字节改动（`g19_proto_boxing2.cj` 三模式 16 = cjc） |
| `Option<接口>` Some 构造侧 | 线性 `[tag][ptr]` | 线性 `[tag][ptr]` | **20a：期望 `Option<接口>` 时载荷深拷贝 + `$IBox$` 装箱**（Some=非空 `$GObject` 子类型 ref） | 仅 `proto_iface`；默认/普通 `--gc` 零字节改动（`g20_option_iface_box.cj` 三模式 11 = cjc）；载荷值语义 alias 仍 compat 轨道 |
| `Any` 类型测试 / 绑定 | 线性 tag | `$AnyBox` tag / ref.test | — | 10a |
| 接口值作 `Any` 载荷 | 线性 | `$AnyBox.ref` 携带 | — | 10a |

## 4. 门控与安全网

| 开关 / 安全网 | 位置 | 行为 |
|---|---|---|
| `CJWASM_GC=1` | 全路径 | 启用 GC 映射；默认关闭时**逐字节不变** |
| `CJWASM_GC_IFACE_PROTO` | `GcTypeMap::build` | 未设=自动（class-only 实现者 + 无默认方法体）；可强制 0/1 |
| `CJWASM_GC_TUPLE_PROTO` | `GcTypeMap::build` | 默认关；目标元组 + 元素级数组在两档安全网内 |
| String 安全网 | `string_must_fallback` | 线性承载位置 / 未支持方法 → 整程序线性 String |
| 类安全网 | `mark_unsafe_ty` | 字段/容器承载不可迁移引用 → 排除该类 |
| 接口混用安全网 | 7c | 任一实现类未进入 GC → 整体退回线性接口 |
| struct/enum 实现者安全网 | 9c → 16a | 自动模式仍不开启 proto；env 强制 proto 时改为装箱登记（不再整体回退） |
| 元组安全网 | `tuple_proto_unsafe` | 元组出现在字段/枚举/非目标容器 → 关闭；15b 放宽数组元素位 |
| 值语义深拷贝 | `deep_copy_iface_impl_value` | 仅 `proto_iface` 下对接口承载点（Let/再赋值/字面量元素/实参/返回值）的 struct 值深拷贝；默认/普通 `--gc` 零改动（17b） |
| 接口存储点装箱 | `lower_stmt` 赋值路径（18a）+ `lower_expr` 构造/静态调用/`ArrayList` 元素（19a） | 目标静态类型为接口且值为线性 i32（未装箱 struct/枚举实现者）时复用 `insert_cast_if_needed` → `StructBoxNew`；仅 `proto_iface` 生效，默认/普通 `--gc` 零改动 |

## 5. 示例索引

| 示例 | 覆盖 |
|---|---|
| `gc_inherit.cj` / `gc_iface_itable*.cj` | 类继承 / 接口 itable O(1) |
| `gc_any_*.cj` / `gc_box_any.cj` | Any 盒 |
| `gc_arraylist_refs.cj` / `gc_hashmap_refs.cj` / `gc_hashset_refs.cj` | 引用容器 |
| `gc_tuple_proto.cj` | 元组 (String,Int64) 值级（14b） |
| `gc_tuple_array.cj` | **元组元素级数组 + 元组 match**（15b） |
| `gc_iface_struct_impl.cj` | **struct/枚举接口实现者装箱 + is/as + Array<接口>**（16a） |
| `oop_containers_2.cj` | 接口默认方法 + open 类虚方法（16a-0 修复后 `--gc+proto` 合法） |
| `g17_value_semantics.cj` | **接口承载点值语义深拷贝（17b）：Let/再赋值/字面量元素/实参/返回值 + is/as**，默认/`--gc`/`--gc+proto` 输出一致（198） |
| `g18_proto_boxing.cj` | **proto 显式存储点装箱（18a）：数组元素写 + 接口字段写 + 读回调用 + is/as**，默认/`--gc`/`--gc+proto` 输出一致（127，与 cjc 一致） |
| `g19_proto_boxing2.cj` | **proto 其余承载点装箱（19a）：构造实参（NO-SIG 回退）+ 静态接口字段写 + `ArrayList<接口>` 元素写 + 静态方法接口实参**，默认/`--gc`/`--gc+proto` 输出一致（16 = cjc） |
| `gc17_default_misdispatch.cj` | **默认路径接口默认方法误派发最小复现（17a 诊断，按 SKIP 处理）** |
| `g24_b92_class_parent_iface.cj` / `g24_any_array_iter.cj` | **阶段 24a：类父类+接口安全网 / Array<Any> 迭代** |
| `g25_generic_is_gc.cj` | **阶段 25a：泛型 class is/as 实例名归一 + 非类载荷 null 守卫**（三模式 = cjc） |
| `gc_set_apis.cj` | 默认路径已知基线 TRAP（非本轨道） |

## 6. 已知未迁移 / 后续

1. **struct/enum 实现者装箱（16a 已落地，env 强制 proto）**：`$IBox$<T>` GC struct
   （supertype `$GObject`，布局 `[itable][$vtable][$payload]`，payload 为线性值指针）
   承载接口槽；itable thunk 解包 payload 后调用实现方法；接口默认方法经接口默认体
   转发。自动开启仍保守（`struct_enum_impl_iface` 不触发 proto），默认/普通 `--gc`
   路径字节不变。
2. **接口默认方法体 + GC 原型（16a-0 已修复）**：根因是合成默认方法 `I.f` 不在
   sema 的 `type_ctx.functions` 中，直接调用点把 `this` 的 wasm 类型误标为 I32
   （实发 ref）→ 多实现者虚派发按线性 tag 读头部。修复为「接收者已是 GC ref 时
   保持 ref」。`oop_containers_2` 在 `--gc+proto` 下合法且输出 63。
3. **线性路径 struct + 接口默认方法多实现**（阶段 17a 已诊断）：默认路径未把接口
   并入 struct supers（`src/chir/lower.rs:3006` 的 `proto_iface` 门控），`struct
   Sq <: I` 未覆写默认方法时会被静态解析到另一实现者（`Rect.f`），叠加
   `src/chir/lower_expr.rs:27023` 单 distinct 静态直调。proto 路径已修复（16a 按需
   挂 supers），默认路径保持基线字节不变。属 **compat 轨道缺陷**，本阶段仅诊断，
   修复方案与字节影响见 [`STAGE17_DEFAULT_DISPATCH_ANALYSIS.md`](STAGE17_DEFAULT_DISPATCH_ANALYSIS.md)，
   建议 batch-103 P1。
4. **装箱值语义**（阶段 17b 已扩展）：`deep_copy_iface_impl_value`（复用
   `copy_struct_value_typed`）在接口静态类型承载值语义 struct 实现者时深拷贝，
   覆盖 Let 绑定 / 变量再赋值 / 容器字面量元素 / 实参 / 返回值；仅 `proto_iface`
   下 emit，默认/普通 `--gc` 沿用既有 alias 行为（字节门禁，零改动）。
   **§6.4 存储点缺口（阶段 18a + 19a 已关闭）**：接口类型**字段写** `obj.f = S(..)`、
   显式**数组元素写** `arr[i] = S(..)`（18a）、**构造实参**（init 重载消歧失败
   NO-SIG 回退）、**静态接口字段写**（`CHIRLValue::Global`）、`ArrayList<接口>`
   元素写、`ClassName.method(接口形参)` 静态调用实参（19a）此前在 proto 下发射
   非法 wasm，现均复用 16a `$IBox$` 装箱（`g18_proto_boxing.cj` 三模式 127、
   `g19_proto_boxing2.cj` 三模式 16，均 = cjc）。
   仍不覆盖（已知，未修）：~~`Option<接口>` 的 `Some(值语义实现者)` 构造侧~~
   **（阶段 20a 已关闭）**——`lower_expr_expected` 增 `Some` 分支，期望
   `Option<接口>` 时载荷深拷贝 + `$IBox$` 装箱，Some=非空 `$GObject` 子类型 ref
   （`g20_option_iface_box.cj` 三模式 11 = cjc）；其**载荷值语义 alias** 与
   `ArrayList<接口>.add(变量)` 不含值拷贝仍属 compat 轨道（默认/`--gc`/proto 同错
   vs cjc，见 [`STAGE20_EVALUATION.md`](STAGE20_EVALUATION.md)）。此外泛型类前缀
   静态方法 `Cls<T>.m(接口形参)`（w72b 路径）、`Result` 载荷仍未覆盖。
5. 枚举 / `Option<值类型>` / `Result` 未迁移（枚举实现者装箱已随 16a 支持）。
6. GC 元组仅 `(String,Int64)` 单形态；其余元组形态仍线性。
7. 宏子系统（`@Derive` 展开产物）与 GC 树的交互未系统评估。
8. **接口方法派发（阶段 20b 新查明，compat 轨道）**：接口同时被 struct 与 enum
   实现时，接口静态类型接收者（运行期值来自 enum）的方法调用被派发到 struct
   实现（无 struct 实现者时正确）；与 Option 无关（`let e: I = E.B; e.val()`
   直接复现，默认/`--gc`/proto 同错）。见
   [`STAGE20_EVALUATION.md`](STAGE20_EVALUATION.md) §2。

## 7. 阶段 17 结论

- **sync #28**：合并 compat-full@d8d7301（w101a 宏第二期 + w101b 包 identity +
  design_docs）零冲突；GC 侧装箱/itable/proto 门控全部保留。门禁全绿：lib 1848/0、
  system_test 默认 186P/1F（gc_set_apis 基线）/13S、`--gc` 187P/0F、
  `--gc+proto` 187P/0F、确定性 196×2 全一致、conformance 正 5132/5132 负 19917。
  默认路径 vs `/tmp/cjwasm_before17` 差异集 = w101a 三例（`public var` 成员参数布局 /
  `@Derive` 展开）+ 新示例，均属 sync 语义修复，非预期差异：无。
- **17a**：默认路径「接口默认方法 + 多实现者」静态误派发已定位到
  `src/chir/lower.rs:3006` + `src/chir/lower_expr.rs:27023`，属 compat 轨道，
  移交 batch-103（见 STAGE17_DEFAULT_DISPATCH_ANALYSIS.md）。
- **17b**：接口承载点值语义深拷贝在 proto 下补齐（Let/再赋值/字面量元素/实参/
  返回值），默认路径零字节改动；`g17_value_semantics.cj` 三模式一致（198）。
- 剩余：接口字段写 / 显式数组元素写在 proto 下的装箱（既有缺陷，后续修复后
  17b 的深拷贝即随之生效）；枚举/Option<值类型>/Result 未迁移；宏与 GC 树交互待评估。

## 8. 阶段 18 结论

- **sync #29**：合并 compat-full@ee84e7b（w102a struct init 合成 `__<S>_init` +
  w102b Derive 校验族/Float16 舍入）零冲突；GC 侧 `$GObject`/`$IBox$`/itable/proto
  门控与 17b 深拷贝全部保留。门禁：lib 1851/0（RUST_MIN_STACK=32MB，+3 新单测）、
  system_test 默认 189P/1F（`gc_set_apis` 基线 TRAP）/13S、`--gc` 190P/0F、
  `--gc+proto` 190P/0F、确定性 199×2 全一致、conformance 正 5132/5132 负
  19917/20069。默认路径 vs `/tmp/cjwasm_before18`：199 例中 165 例逐字节一致，
  42 例差异均为 w102a 新增 `__<S>_init` 合成函数（无删除、旧/新二进制运行输出
  逐例一致）；探针 9/9 逐字节一致；18a 对默认路径零字节增量。
- **18a**：proto 显式存储点（数组元素写 / 接口字段写）补齐 `$IBox$` 装箱，关闭
  §6.4 缺口；`g18_proto_boxing.cj` 默认/`--gc`/`--gc+proto` 均 127 且与 cjc 一致。
- **18b**：评估结论——自动开启 proto 暂不推荐（构造实参/静态接口字段/
  `ArrayList<接口>` 三处仍非法，默认方法体与 `implements` 混用自动排除未解除）；
  `Option<接口实现者>` 表示已就绪（可空 `$GObject` + 装箱载荷），代价集中在补
  Some 值语义深拷贝；Result 仍线性。详见 `STAGE18_EVALUATION.md`。

## 9. 阶段 19 结论

- **sync #30**：合并 compat-full@47cf485（w103a 接口默认方法误派发修复 + w103b
  泛型 struct `@Derive` 展开）零冲突；GC 侧 `$GObject`/`$IBox$`/itable/proto 门控、
  17b 深拷贝、18a 装箱全部保留。门禁：lib 1853/0（+2 sync 单测）、system_test
  默认 192P/1F（`gc_set_apis` 基线 TRAP）/13S、`--gc` 193P/0F、`--gc+proto`
  193P/0F、确定性 202×2 全一致、conformance 正 5132/5132 负 19917/20069。
  默认路径 vs `/tmp/cjwasm_before19`：208 逐字节一致 + 2 例 w103a 正确变化
  （`gc17_default_misdispatch` / `w103a_iface_default_dispatch` 12→105 = cjc）
  + 1 例新示例旧二进制不可编译；探针 9/9 一致。
- **19a**：proto 其余承载点装箱收口（构造实参 NO-SIG 回退 / 静态接口字段写 /
  `ArrayList<接口>` 元素写 / 静态方法接口实参），复用 16a/18a `$IBox$` 路径，仅
  `proto_iface` 生效；默认路径 vs 19a 前二进制 **211/211 逐字节零差异**；
  `g19_proto_boxing2.cj` 三模式 16 = cjc。自动 proto 仍不推荐开启：默认方法体 /
  `implements` 混用排除未解除，且 19b 新发现 `Option<接口>` Some 构造侧在 proto
  下仍非法。
- **19b**：`Option<接口>` Some 载荷 alias 在默认路径同样存在，值语义修复应落
  **compat 轨道**（默认/GC 表示不同，GC 轨道只做装箱/可空 ref 增量）；阶段 18
  「表示已就绪」结论需更正为「读取侧就绪、Some(struct) 构造侧未就绪」。详见
  `STAGE19_EVALUATION.md`。

## 10. 阶段 20 结论

- **sync #31**：合并 compat-full@fb892a8（w104a struct static + w104b Float16/
  `__f16_round` + w104c 泛型派生 + w104d DefaultHasher）零冲突（仅 `chir_codegen.rs`
  一处 `__f16_round` 排序：置于 GC 额外助手之前、`self.type_index` 计入
  `gc_type_extra`）；GC 侧 `$GObject`/`$IBox$`/itable/proto 门控、17b 深拷贝、
  18a/19a 装箱全保留。门禁：lib 1857/0、system_test 默认 197P/1F（`gc_set_apis`
  基线 TRAP）/13S、`--gc` 198P/0F、`--gc+proto` 198P/0F、确定性 207×2 全一致、
  conformance 正 5132/5132 负 19917/20069。默认路径 vs `/tmp/cjwasm_before20`：
  210 例仅因全局追加 `__f16_round` 而差（Type/Func/Code +1、elem 表 +1 条，
  import/global/export/data 一致），5 例深层（`@Derive[Hashable]` data +98B 运行
  输出相同 / 新示例 w104a/c 类型展开）；运行输出差异 5 例均属 w104a-d 预期。
  附 `lower_scalar_to_str` 增 `--gc` 门控 F32 分支，修复 w104b 的
  `Array<Float16>`（及既有 `Array<Float32>`）在 `--gc` 下 `println` 的非法 wasm
  （阶段 19 前既存），默认路径不变。
- **20a**：`Option<接口>` Some 构造侧装箱（`lower_expr_expected` 增 `Some` 分支，
  期望 `Option<接口>` 时载荷深拷贝 + `$IBox$` 装箱，仅 `proto_iface`）；关闭阶段 18
  收尾可复现的非法 wasm，`g20_option_iface_box.cj` 三模式 11 = cjc，默认路径零增量。
- **20b**：`Option<枚举实现者>` 载荷取值 10 vs cjc 12 的根因**修正阶段 19 归因**——
  非线性 Option 盒载荷读取，而是**接口方法派发在 struct+enum 混合实现下选中 struct
  实现**（与 Option 无关，`let e: I = E.B; e.val()` 直接复现）；归 compat 轨道。
- **20c**：自动 proto **维持 env 门控**：proto 专属非法 wasm（Option<接口> 构造侧）
  已由 20a 闭合，`--gc+proto` 全量示例合法、输出=`--gc`；但共享 lowering 语义缺口
  （20b 派发、Option/容器载荷值拷贝 alias）不以 proto 为界，且 `--gc` 主干残留
  1 例 `HashMap<Option<String>>` 键非法（`w78b_optstr`，先于本轮）。**建议**：待
  compat 闭合共享语义缺口、`HashMap<Option<String>>` 键修好后，再评估默认开启。

## 11. 阶段 21 结论

- **sync #32**：合并 compat-full@f7e403d（w106a 探底 XXVII + struct static 方法登记
  `static_method_class` / `@Derive[ToString]` 接口登记；w106b 带载荷枚举派发候选
  `boxed=true` + type-id 链内层兜底；w106c 容器插入点值拷贝；w106d Float16 类型
  感知常量折叠 + struct static func 上下文）。冲突仅 `src/chir/lower_expr.rs` 两处：
  `Some` 分支（阶段 20a Option<接口> 装箱 × w105d Float16 期望上下文）与
  「所有候选同一实现」静态直调块（GC 7b/16a ref.cast/解包 × w106b 注释）——
  两侧语义全保留。GC 侧 `$GObject`/`$IBox$`/itable/proto 门控、17b 深拷贝、
  18a/19a/20a 装箱点全部保留。门禁：lib 1877/0、system_test 默认 207P/1F
  （`gc_set_apis` 基线 TRAP）/13S、`--gc` 208P/0F、`--gc+proto` 208P/0F、
  确定性 217×2 全一致、conformance 正 5132/5132 负 19917/20069；默认路径 vs
  `/tmp/cjwasm_before21` 216 例中 21 例字节差异（全部可归因 w105/w106 修复：
  w106c 值拷贝循环 / w105d-w106d Float16 折叠 / w106a 类型 id 与静态字段偏移），
  旧示例运行输出零差异，3 例新示例旧二进制不可编译。
- **21a**：`HashMap<Option<String>>` 键的 `--gc` 非法 wasm 修复。根因：GC 哈希
  助手以「key==null」标记空槽/墓碑，而 `Option<ref>` 的 None 即 `ref.null`——
  None 键与哨兵冲突。修复：对 `Option<ref>` 键族（含 HashSet 元素）改用
  `entry.hash == -1` 标记墓碑；键求值走期望类型（None → `ref.null $T`）。
  默认路径**字节零变化**；`probes/w78b_optstr` 在 `--gc`/`--gc+proto` 下由非法
  转合法，输出 = 默认 = cjc；新增 `tests/examples/g21_optstr_map.cj`（默认/`--gc`
  均 803 = cjc）。
- **21b**：`Option<值类型>` / `Result` GC 化评估 → `STAGE21_EVALUATION.md`。
  结论：两者在三种模式下均为线性 tagged 盒（`i32`），与自动 proto 正交；真正
  GC 化以「值 struct / 枚举 GC 迁移」为前提，代价高、当前 bench 无热点，**暂不
  迁移**，与值 struct/枚举迁移打包为后续主题。

## 12. 阶段 22 结论

### 12.1 sync #33 与冲突

合并 compat-full@673a6c5（batch-107b/c + batch-108a/b/c），带进：
- **w108a 方案 A**：class RTTI type-id 基址 `1 → CLASS_TYPE_ID_BASE(=128 = ENUM_DISC_LIMIT)`，
  使 class id `[128,…)` 与枚举盒判别值 `[0,128)` 不相交；唯一分配入口
  `lower_expr::class_type_id(i)`，写点 `lower.rs` / `chir_codegen.rs` 与消费点
  `any_test_for_type accepted_ids`、`build_virtual_dispatch_args`、`build_is_subtype_chain` 统一。
- **w108c**：`HashMap/HashSet` 浮点键位型编码（`float_key_encode` / `encode_container_key`）
  + `Float16(Bool)` sema 拒收。
- **w108b**：类布局递归 `build_class_layout`、枚举 `is/as` 类型模式（`CHIRAnyTest::Enum`）、
  `Any` 转型 RTTI 祖先链、`Option` 浮点载荷宽度、`fold_expr_with_ty` half 递归。

冲突仅三处（`lower_expr.rs` 的 `Some` 分支与类型模式派发、`types.rs` 的 `CHIRAnyTest`
枚举、`chir_codegen.rs` 的 `subject_is_box` 与 Enum 判别）——两侧语义全保留：GC 侧
`$GObject`/`$IBox$`/itable/proto 门控、17b 深拷贝、18a/19a/20a 装箱与墓碑点完整；
compat 侧 w108b 的 `Some` 重构（`lower_option_some`）保留了 GC G3 的「载荷已是 ref →
可空 ref」分支。

### 12.2 22a：方案 A 对 GC 模式的影响核对（type-id 消费点清单）

w108a 改动的是「class 对象头 RTTI type-id 写入值」。逐点核对 GC 侧消费：

| 消费点 | 位置 | 结论 |
|---|---|---|
| class type-id 分配（写 RTTI 头） | `chir_codegen.rs` `class_type_ids`（`class_type_id(id)`） | 一致，128 起 |
| 线性 `is` 祖先链 / `as` | `build_is_subtype_chain` / `any_test_for_type` | 一致，128 起 |
| 虚派发候选 | `build_virtual_dispatch_args`（`class_type_id(id)`） | 一致 |
| **GC 线性安全网** `GcLinearClass.accepted_ids` | `gc_any_test_for_type` | **偏差并修复**：原 `(i+1)` 与 codegen 的 128 不匹配 → 全部类判别恒 false（`gc_any_iface` TRAP/错误输出）。改为 `class_type_id(i)`。 |
| struct 独立命名空间 | `struct_type_ids`（10001 起） | 与 128 起 class id 不冲突，未变 |
| itable / proto 表序 | `iface_method_slots` / `struct_boxes` | 按类型索引而非 type-id，未受影响 |
| `$GObject` 判别 | `object_type_index` | 未受影响 |

同时发现并修复 **w108b 在 GC 侧的三处缺口**（compat 代码只覆盖线性/普通路径）：
1. `gc_any_test_for_type` 缺枚举分支 → `Any` 盒中的枚举 `is/as` 恒 false/none；
2. `lower_any_box_is_gc` / `lower_any_as_cast_gc` 缺 `CHIRAnyTest::Enum` 分支；
3. `lower_is_type` / `lower_as_cast` 的枚举目标对 **proto 接口 ref 主体**误 `ref`→`i32`
   强转（非法 wasm）；新增 `$IBox$<E>` `ref.test` + `StructBoxGet` 解包路径
   （复用抽出的 `lower_as_boxed_impl`）。
修复后 `tests/examples/w108b_enum_is_as.cj` 在默认 / `--gc` / `--gc+proto` 三模式输出
= cjc（`C S E E true false 7 not-e true false -1 12 true`）。

**回归核对**：`--gc` 与 `--gc+proto` 全量示例新旧二进制运行输出对比，除 w107/w108
新修复示例与天然非确定性的 `std_features` 外**零差异**；`g20`/`g21`/`gc_iface_struct_impl`
等 proto/itable 示例在 `--gc`/`--gc+proto` 下与 sync 前一致。新增
`tests/examples/g22_typeid_base128_gc.cj`（类+带载荷枚举混排接口数组派发、`is/as`、
`Some` 解包），默认 / `--gc` / `--gc+proto` 三模式输出 = cjc
（`31 other enum rect enum true false 48 false not-enum`）。

### 12.3 22b：G2 打包评估

详见 `STAGE22_EVALUATION.md`。要点：值 struct / 枚举 GC 化与 `Option<值类型>` /
`Result` GC 化打包为同一主题（共享「值语义类型运行期表示迁 GC ref」前置）。建议分档
**先值 struct（无引用）→ 无载荷枚举 → 单载荷枚举 → 混合/嵌套/引用载荷 → 接口实现者
`$IBox$` + `Option`/`Result` 搭乘**；启动前先闭合三项前置（GC 深拷贝统一抽象、
容器族 `family_ok` 收敛、`emit_match_gc` 的 Enum/Struct 类型模式）。当前**不启动**。

### 12.4 阶段 22 门禁

- lib（`RUST_MIN_STACK=33554432`）：**1886 passed / 0 failed / 1 ignored**。
- `system_test` 默认：**215 PASS / 1 FAIL**（`gc_set_apis` 阶段 21 基线既有 TRAP，
  新旧二进制均复现）/ 14 SKIP（共 230）。
- `--gc`：**216 PASS / 0 FAIL / 14 SKIP**；`--gc+proto`：**216 PASS / 0 FAIL / 14 SKIP**。
- 确定性：默认 **226/226**、`--gc` **226/226**（0 nondeterministic）。
- conformance：正 **5132/5132**（100%）、负 **19917/20069**（99.2%）、overall 99.4%。
- 默认路径 vs `/tmp/cjwasm_before22`（226 例）：105 例字节相同、120 例字节差异
  （全部可归因 w107/w108：class type-id 基址 128 使含类 RTTI 的产物常量变化，及
  w107a Float16 / w108a-c 修复——含新增 `g22_typeid_base128_gc`）、1 例旧二进制
  不可编译（`w107c_static_lambda_generic`）。运行输出 8 例差异：6 例为 w107a/w108a/
  w108b×3/w108c 修复（逐例与 cjc 一致）、`g22_typeid_base128_gc`（新示例，新二进制
  = cjc）、`std_features`（同二进制重跑即漂移，天然非确定性）；其余 216 例逐行一致。
- bench（`--mode std --repeats 2 --workloads churn,mixed,control`）：churn **13.77**、
  mixed **23.51**、control **6.77** ns/op，3/3 完成无 trap、线性内存恒 4 页（阶段 21：
  14.23 / 24.07 / 6.86，均在噪声内）。

## 13. 阶段 24 结论

> sync #35 ← compat-full@45d59b1（w110a 插值 F32 修复）· 2026-11-30

- **b92 缺口闭合**：`class G <: M<Int64> & Tagged` 之类「类父类 + 接口」形态下，
  解析器把接口记入 `implements`，该类保持线性；阶段 7c 安全网原仅检查 `extends`
  指向接口的实现者，强制 proto 时线性指针入 `(ref null $GObject)` 槽 → 非法 wasm。
  现 7c 口径统一为 `extends` 或 `implements` 指接口，命中即整体回退线性接口表示。
- **b110a_big 根因不同**：`Array<Any>` 迭代落到线性头路径 → `any_ref_leak` →
  Any 盒回退 → `Any` 中的 GC 类被移出 GC，而接口 proto 仍开 → ref/线性混用。
  `Array<Any>` 现走 `lower_for_gc_array`；新增 `retreat_proto_if_impl_excluded`
  作为落地后排除接口实现类的防御。`Array<class>` 迭代仍线性（其基类方法体内虚派发
  尚未 GC 化，w67a_dispatch 为回归靶）。
- **自动 proto 翻转复评：仍不可翻转，维持 `CJWASM_GC_IFACE_PROTO` env 门控。**
  全量 probes 1063 例：`--gc` 13 / `--gc+proto` 16 非法 wasm，proto 独有 3 例
  （`b108b_n05_dispatch_in_generic_body`、`b108b_n07_generic_class_static_dispatch`、
  `b80_r05_fsm`），均为阶段 23 前既有；tests/examples 三模式全绿，但 `--gc+proto`
  在 `w103a`/`w106c` 输出偏离默认（`--gc` 一致，基线同）。详见
  `STAGE24_EVALUATION.md`。
- 门禁：lib **1894 passed / 0 failed**；system_test 默认 224 PASS/1 FAIL（既有
  `gc_set_apis` TRAP）/14 SKIP、`--gc` 与 `--gc+proto` 均 **225 PASS/0 FAIL/14 SKIP**；
  确定性 235/235（默认 + `--gc`）；默认路径逐字节 234 相同/1 差异（仅
  `w110a_float_interp` 修复）/0 旧二进制失败；conformance 正 5132/5132、负
  19917/20069。bench：churn 13.18 / mixed 22.24 / control 6.45 ns/op（3/3 完成、
  4 页、噪声内）。

## 14. 阶段 25 结论

> sync #36 ← compat-full@b3e73e1（w112a 泛型 is 归一 + w112b Float16 布局）· 2026-12-01

### 14.1 25a：w112a 的 GC 侧影响点核对与适配

w112a 在 compat 侧把 `is`/`as` 的泛型 class 目标由模板名归一为单态化实例名
（`dispatch_class_name`）。按 §12.2 的 type-id 消费点清单逐点核对 GC 侧：

| 影响点 | 位置 | 结论 |
|---|---|---|
| ① GC Any 盒判型 `accepted_ids` 来源 | `gc_any_test_for_type` | **适配**：取 `cls` 后先 `dispatch_class_name(ty, &cls)` 归一，再求 `accepted_ids` / 枚举 / 接口分支。此前以模板名 `C` 求祖先链 → 空集 → `x: Any is C<Int64>` 恒 false |
| ② Any 盒 `is`（GC） | `lower_any_box_is_gc` 的 `GcClass`/`GcInterface` | **适配**：null 守卫。wasm `ref.test (ref null $T)` 对 null 返真，而 Any 盒仅 Ref 载荷族写 `v_ref`，非 Ref 族该槽恒 null → `x: Any = 42; x is D` 误为 true；改为 `!ref.is_null(payload) && ref.test` |
| ③ 非 Any 主体 `is`/`as` | `lower_is_type` / `lower_as_cast` 的 `static_name`/`class_target` | compat 侧 w112a 已改，GC 树合并即得（`c is C<Int64>` 等静态主体路径） |
| ④ Any 盒 `as`（GC） | `lower_any_as_cast_gc` 的 `GcClass`/`GcInterface` | **适配**：同一 null 守卫，避免 `x as D`（x 非对象）对 null 走非空 `ref.cast` 触发 trap（应得 None） |
| 不需改 | type-id 数值分配、`build_type_layout_info`、itable/proto 表序 | 仅名字归一，不涉及 id 数值与表序 |

验证：

- `b110a_s03_gen_class_is` 默认 / `--gc` / `--gc+proto` 均 = cjc
  `true false false true false`（修复前 `--gc` 为 `false false true true false`）。
- 新增 `tests/examples/g25_generic_is_gc.cj`：泛型 class 多实例化 is/as +
  `x: Any = 42; x is D` 非类载荷，三模式输出一致且 = cjc
  （`true false true false false false true false hit miss`）。
- 抽样 400 probes 中同为 w112 面的 `b112a_s01_multi_inst_is` 与
  `b112a_s03_generic_inherit_is` 的 GC 输出亦已与 cjc 对齐（旧二进制分别恒
  false / 多处 false）。

### 14.2 阶段 25 收官门禁小结

- build ✓；lib **1908 passed / 0 failed / 1 ignored**。
- system_test 默认 **227 PASS / 1 FAIL**（`gc_set_apis` 基线既有 TRAP）/ 14 SKIP；
  `--gc` 与 `--gc+proto` 均 **228 PASS / 0 FAIL / 14 SKIP**。
- 确定性 239/239（默认 + `--gc`）；conformance 正 5132/5132、负 19917/20069。
- 默认路径逐字节 vs `/tmp/cjwasm_before25`：236 相同 / 3 差异（`w112a`、`w112b`、
  新增 `g25`，均为 w112 修复语义）/ 0 旧二进制失败；三模式运行输出除上述 3 例
  与天然非确定性的 `std_features` 外 235 例逐行一致。
- probes 抽样 400：非法 wasm `--gc` 3 / `--gc+proto` 4，与基线集合完全相同
  （无新增）；全量 1090 例合法性补验亦为 **13 / 16**（= 阶段 24 基线，新增探针
  无新增非法 wasm）；
运行输出差异仅 `b110a_s03`/`b112a_s01`/`b112a_s03`（均 = cjc）；
  新独有 9 例编译失败均为 w111a 修复后按预期拒绝的负向探针。
- bench（std / repeats=2 / churn,mixed,control）：**14.03 / 23.23 / 6.81 ns/op**，
  3/3 完成、无 trap、线性内存恒 4 页（阶段 24：13.18 / 22.24 / 6.45，噪声内）。
  详见 `GC_BASELINE.md` 阶段 25 段。
- 阶段 24 的结论保持：`CJWASM_GC_IFACE_PROTO` 仍为 env opt-in；`Array<class>`
  迭代仍线性（见 §13）。
