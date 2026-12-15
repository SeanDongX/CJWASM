# GC 阶段 21 评估：`Option<值类型>` / `Result` 的 GC 化

> 分支 `gc-wasmgc` · 阶段 21b · 2026-11-30
> 口径：默认路径 = 无 `CJWASM_GC`；`--gc` = `CJWASM_GC=1`（自动安全网）；
> `proto` = 额外 `CJWASM_GC_IFACE_PROTO=1`。结论基于源码路径与 wasmtime 51 实跑，
> 不改 `src/`。

## 0. 结论摘要

- **现状**：`Option<值类型>`（载荷为标量 / 值 struct / 枚举）与 `Result` 在
  默认、`--gc`、`--gc+proto` 三种模式下**都是线性表示**（`i32` 指向线性堆上的
  `[tag][payload]` 盒，或无载荷时直接是 `i32` 判别值），不受 GC 迁移影响。
- **与自动 proto 正交**：`proto_iface` 只影响「接口静态类型的 ref 化 + `$IBox$`
  装箱」，不改变 `Option<值类型>` / `Result` 的表示。开启自动 proto 既不能迁移
  它们，也不会使它们变非法。
- **迁移代价高、收益低**：真正的 GC 化以「值 struct / 枚举整体迁移到 GC 类型」
  为前提（当前 `gc.rs` 只迁移 **class** 与 `$IBox$` 装箱，值 struct / 枚举保持线性）。
  单独为 `Option`/`Result` 引入第三种表示会放大 lowering / 深拷贝 / 容器族 /
  安全网的分支面，且 bench 三负载（churn/mixed/control）不含其热点。
- **建议**：**暂不迁移**，维持线性表示；把 `Option<值类型>` / `Result` GC 化
  与「值 struct / 枚举 GC 迁移」作为同一后续主题打包评估，优先级低于 compat
  共享语义缺口与自动 proto 的前置清理；阶段 21a 已闭合唯一的 `--gc` 非法项
  （`HashMap<Option<String>>` 键），GC 主干不再因此受阻。

## 1. `Option<T>` 表示现状（按载荷族）

`Option<T>` 的表示在 lowering 期按**载荷的 wasm 表示**二选一
（`src/chir/lower_expr.rs` `Expr::Some` / `lower_option_none`）：

| 载荷族 | `--gc` 表示 | None | Some | 备注 |
|---|---|---|---|---|
| `String` / 类 / `Any` / 接口（proto） | 可空 typed ref `(ref null $T)` | `ref.null $T` | 载荷 ref 本身 | G3 / 2.2；`option_heap_index` |
| 函数类型 | 可空闭包指针（`i32`，None=0） | `0` | 闭包指针 | w89b |
| 标量 / 值 struct / 枚举 / `Result` | **线性盒** `[tag:i32][payload]`，`i32` 指针 | `[tag=0]` | `[tag=1][payload]` | 本条主题 |

关键点：

1. **`Option<值 struct>` 仍是线性盒**。`Option<P>`（P 为普通值 struct）在
   `Expr::Some` 中先 lowering 载荷，`P` 的 wasm 表示是 `i32`（值 struct 未 GC 化），
   因此落入线性 `[tag][payload]` 分支（`total_size = 4 + payload`，经线性
   `__alloc` 分配）。Some 载荷自 w105d 起按值拷贝（`copy_option_payload_value`），
   语义对齐 cjc，但仍在线性内存、不参与 GC 回收。
2. **`Option<枚举>` / `Option<标量>`** 同属线性盒；无载荷枚举值本身是 `i32`
   判别值。
3. **仅当载荷自身是 GC ref 时** `Option<T>` 才复用「可空 ref」：`P` 是 class、
   `String`、`Any` 盒、或 `proto` 下的接口静态类型；接口实现者 struct/enum 经
   `$IBox$<T>` 装箱为 `$GObject` 子类型后也算 GC ref（16a/18a/19a/20a）。
4. **`Option<值 struct>` 作为容器键**：线性模式由 `__option_hash_*` /
   `__option_eq_*`（w74b/w75b/w94a）按值比较，工作正常；`--gc` 下若键族被判定为
   GC 承载（载荷为 `String`/类），则走可空 ref —— 阶段 21a 修复了该族的
   「None = null 与空槽/墓碑哨兵冲突」问题。

## 2. `Result` 表示现状

- `Result` 是语言内建识别的双变体类型（`Type::Result(A,B)`，`ast/type_.rs`
  `to_wasm() = I32`、`size() = 4`），`Ok(v)` / `Err(e)` 按枚举变体构造 lowering，
  与普通带载荷枚举同构：**线性 tagged 盒**（无载荷为 `i32` 判别值，带载荷为
  指向 `[tag][payload]` 的堆指针）。
- `gc.rs` 对 `Result` 只做**容器类型扫描**（`collect_*` / `scan_type_containers`
  递归载荷），**不登记 GC 类型**；`Result` 始终线性。
- 因此 `Result<Int64,String>` / `Result<String,Int64>` 在 `--gc` 下与默认路径
  表示一致、行为一致（实测 `Ok(7)`/`Err("bad")` 两模式输出相同）。若载荷含
  GC ref（如 `Result<String,_>` 的 `Ok("hi")` 文本化），其行为缺口属**共享
  lowering 语义**，与 GC 表示无关，不由本迁移承担。

## 3. 迁移到 GC 的代价

若要把 `Option<值类型>` / `Result` 迁到 GC 堆，可选表示与代价：

### 方案 A：载荷族迁移后复用「可空 typed ref」
- 前提：值 struct / 枚举先迁移为非空 GC struct ref（当前未启用，`gc.rs` 仅登记
  class + `$IBox$`），这样 `Option<P>` = `(ref null $P)`、None = `ref.null $P`。
- 代价：值 struct/枚举 GC 化本身是最大的前置工程（字段布局、方法 lowering、
  值语义拷贝、RTTI/派生、容器族与安全网全部联动）；`Option` 侧增量相对小。
- 风险：值语义 `Some(p)` 必须在构造时深拷贝，否则打破 cjc 值语义；深拷贝在
  GC ref 世界与 17b 的接口实现者深拷贝需要统一。

### 方案 B：专用 GC tagged-struct（不迁移载荷）
- 表示：GC struct `[tag:i32][payload:i32]`（线性载荷仍为 `i32`），非空 typed ref；
  None/Some 都是非空对象，天然避开「null 哨兵」问题。
- 代价：需新增逐 `T` 的 GC struct 族（类似 `$AnyBox`/`$IBox$` 的登记与发射），
  lowering 的 Some/None、字段/局部/参数/返回存储、`match` 载荷读取、
  容器元素/键族的 `*_gc_shaped`/`family_ok` 判定、`gc_field_ops` 全部按新形态
  分流；`Result` 还要处理「两个变体不同载荷类型」的字段布局。
- 收益：`Option`/`Result` 盒进入 GC 堆、可回收；但每处仍需值语义拷贝，
  且不给现有 bench 带来收益。

### 方案 C：维持线性（当前）
- 代价：线性盒不回收（进程生命周期内只增不减）；线性内存占用随 `Option`/
  `Result` 产生量线性增长。
- 收益：零改动、默认与 `--gc` 表示一致、与 compat 线性语义/深拷贝路径完全对齐。

## 4. 与自动 proto 的关系

- 自动 proto（`CJWASM_GC_IFACE_PROTO`）只切换「接口静态类型及其实现者的 ref 化
  与 `$IBox$` 装箱」，与 `Option<值类型>`/`Result` **无交集**：
  - 开/关 proto，`Option<值类型>`/`Result` 均为线性，字节一致（本阶段未触碰）；
  - 20a 的 `Option<接口>` Some 构造侧装箱只在 `proto_iface` 下生效，属另一条路径。
- 因此 `Option<值类型>`/`Result` GC 化**不是**自动 proto 的前置条件，也不构成
  开启自动 proto 的阻碍；反之，开启自动 proto 也不会顺带迁移它们。

## 5. 建议

1. **暂不迁移** `Option<值类型>` / `Result`：收益（GC 回收）不落在当前 bench 热点，
   代价（值 struct/枚举 GC 化 + 第三种表示分支面）显著。
2. **打包后续主题**：把「值 struct / 枚举 GC 迁移」与「`Option<值类型>` / `Result`
   GC 化」作为一个整体评估（方案 A），先完成值 struct/枚举迁移再顺带升级
   `Option`/`Result`，避免方案 B 的过渡态复杂度。
3. **保持线性语义修复在 compat 轨道**：`Option`/`Result` 载荷的值语义深拷贝、
   文本化等共享缺口继续按 compat 修复推进，GC 轨道只做表示适配（如 21a 的
   GC 键族哨兵修复）。
4. **跟踪项**：若未来 bench 出现大量 `Option`/`Result` 分配或线性内存增长压力，
   再以实测数据驱动方案 A/B 的取舍。

## 6. 阶段 21a 附注（与本文相关的表示事实）

`HashMap<Option<String>, …>` 的 `--gc` 非法项根因不是 `Option` 载荷迁移缺失，
而是 GC 哈希助手用「key==null」同时表示空槽与墓碑，而 `Option<ref>` 的 None 恰为
`ref.null`。21a 对 `Option<ref>` 键族改用 `entry.hash == -1` 标记墓碑，None 的
null ref 成为合法键；键求值改为期望类型上下文（None → `ref.null $T`）。默认路径
字节零变化；`--gc` 下 `probes/w78b_optstr` 9/9 探针合法、输出 = 默认 = cjc。
