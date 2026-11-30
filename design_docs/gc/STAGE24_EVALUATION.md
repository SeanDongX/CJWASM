# 阶段 24：b92 缺口闭合 + 自动开启 proto 翻转复评

> 分支 `gc-wasmgc` · 阶段 24（sync #35 ← compat-full@45d59b1）· 2026-11-30
> 口径：默认路径 = 无 `CJWASM_GC`；`--gc` = `CJWASM_GC=1`；
> `--gc+proto` = 再加 `CJWASM_GC_IFACE_PROTO=1`。合法性一律以 **wasmtime 51
> 实跑/编译** 为准（`wasm-validate` 1.0.42 不识别 WasmGC `rec` group）。
> 基线二进制 `/tmp/cjwasm_before24`（阶段 23 收尾 c29686a）。

## 1. 背景

阶段 23 留下的硬门槛：tests/examples 三模式全绿 + probes 抽样 `--gc+proto`
非法 wasm 归零，否则 `CJWASM_GC_IFACE_PROTO` 不默认置 1。当时记录的最后两个
proto 独有非法 wasm 为 `b92_a2_grandparent_iface` 与 `b110a_big`。本阶段以
`b92` 最小复现为靶点闭合，并复评自动翻转。

## 2. 24a：根因与修复（均 GC 门控，默认路径字节不变）

### 2.1 b92：接口实现者的 `implements` 语法路径漏检（7c 安全网）

最小复现（`tests/examples/g24_b92_class_parent_iface.cj`，
`class G <: M<Int64> & Tagged`，`tag()` 内读泛型父类继承字段 `val`）：

- 解析器把首个超类型记入 `extends`（`M`），其余接口记入 `implements`
  （`[Tagged]`）。`cd.implements` 非空使 `G` 在 GC 候选中被整体排除（保持线性）。
- 阶段 7c 安全网（`GcTypeMap::build`）只检查「`extends` 指向接口」的实现者，
  漏掉 `implements` 路径；`CJWASM_GC_IFACE_PROTO=1` 强制 proto 时接口静态类型
  是 `(ref null $GObject)`，线性 `G` 指针存入接口槽 →
  `type mismatch: expected (ref null $type), found i32`（实测 wasmtime 报
  function[4] main 内 `let t: Tagged = g` 的 `local.set`）。
- 修复：7c 安全网口径统一为「`extends` **或** `implements` 任一指接口」，命中
  即 `proto_iface=false`、`iface_names.clear()` 并把全部实现类一并移出 GC，
  整体回退线性接口表示（与阶段 9c 方案 B 同构）。

> 附带确认：该缺口的本质是「类有类父类 + 接口」使 `implements` 非空，与父类
> 是否泛型无关（非泛型父类最小探针同样复现）；`b110a_big` 并非此形态（见 2.2）。

### 2.2 b110a_big：`Array<Any>` 迭代泄漏 → Any 盒回退 → 类被排除但 proto 仍开

`b110a_big` 不含 `class <: class & interface`，其非法 wasm 与 2.1 不同源。
逐段二分定位到 `let vals: Array<Any> = [..]; for (v in vals) { .. }`：
`for` 迭代派发只把 String / 接口 / 元组 GC array 路由到
`lower_for_gc_array`，**`Array<Any>`（`$GArr$AnyBox`）落到线性头迭代**，把
GC array ref 强制转 i32 读长度头 → 安全网 `any_ref_leak`：

1. `any_ref_leak` → 整程序 Any 盒回退线性；
2. 程序中另有 `let x: Any = Node(..)`，GC 类 `Node` 被存入线性 Any 盒 →
   `bad={"Node"}` → `exclude(Node)`（保持线性）；
3. 但接口原型仍开着，`Array<Scored> = [.., Node(..), ..]` 把线性 `Node` 写入
   `(ref null $GObject)` 槽 → 非法 wasm（`expected ref, found i32`）。

修复两处：

- `lower_stmt`：`Array<Any>` 也走 `lower_for_gc_array`（array.len/array.get）。
  该泄漏消失后 `any_ref_leak` 不再触发，`Node` 保持 GC，`b110a_big` 无安全网
  回退即可合法。**`Array<class>` 仍保持既有线性迭代**（其「基类方法体内虚派发
  仍假设线性 this」的缺口未闭合，见 §5 followup；w67a_dispatch 证明贸然 GC 化
  会引入新的非法 wasm）。
- `GcTypeMap::retreat_proto_if_impl_excluded` + `lower.rs` 落地循环：若安全网
  回退的类（含其祖先链）实现接口而 proto 仍开着，关闭 proto 并把全部实现类
  移出，重降。作为级联缺口的防御网（其它线性 Store/Cast 泄漏源仍可能排除类）。

验证：`b92_a2_grandparent_iface`、`b110a_big` 在默认 / `--gc` / `--gc+proto`
三模式下均合法，输出与默认路径**逐字节一致**（b92：`G:77 / P M 77 / G:77`；
b110a_big：68 行全同），并新增两个回归示例
`g24_b92_class_parent_iface.cj`（预期 157）、`g24_any_array_iter.cj`（预期 45），
三模式输出一致且与 cjc 1.0.5 一致。

## 3. 全量 probes 复验（1063 例，`.compat-run/diff-findings/probes`）

> 说明：阶段 23 的「352 例抽样」未覆盖下列 3 例；本阶段改为全量复验，数字更大。

| 指标 | `--gc` | `--gc+proto` |
|---|---|---|
| 编译成功 | 867 | 867 |
| 编译失败 | 196 | 196 |
| 合法 wasm | 854 | 851 |
| **非法 wasm** | **13** | **16** |

- 两模式编译成功集合完全相同（196 例为 probe 自身既有未支持语法）。
- **proto 独有非法 wasm：3 例**，全部为**阶段 23 前既有**（`/tmp/cjwasm_before24`
  同报，偏移一致，本阶段未引入）：
  - `b108b_n05_dispatch_in_generic_body`（泛型 body 内派发，expected i32 / found ref）
  - `b108b_n07_generic_class_static_dispatch`（泛型类静态派发，expected ref / found i32）
  - `b80_r05_fsm`（FSM，expected i32 / found ref）
- 13 例 `--gc` 非法为两模式共有（既有 GC 缺口清单，阶段 23 样本 7 例的超集）。
- `b92_a2_grandparent_iface`、`b110a_big` **已从非法清单移除**（本阶段闭合）。

## 4. tests/examples 三模式与输出

- 235 个示例三模式全部编译成功、无非法 wasm（system_test 三种模式下均
  0 FAIL，见 §6）。
- 输出对比（每例三模式 `--invoke main`）：232 例完全一致；差异项：
  - `std_features`：随机数，天然非确定；
  - `gc_set_apis`：基线既有 TRAP（默认/GC 均失败，语义不同）；
  - `w99b_hset_order_sema`：`--gc`/proto 的 HashSet 迭代序与默认不同（**基线
    `/tmp/cjwasm_before24` 同样如此**，既有差异）；
  - `w103a_iface_default_dispatch` / `w106c_container_alias`：**`--gc` 与默认一致，
    `--gc+proto` 与默认不同**（`10051007202105` vs `10052007302105`；`iface=9`
    vs `iface=1`）。基线二进制同样如此——修正阶段 23 文档中「proto 修正
    `--gc` 偏差 / proto 与默认一致」的反向表述；实测为 `--gc` 一致、proto 偏离。

## 5. 24b：自动开启 proto 是否可翻转——**否，维持 env 门控**

阶段 23 硬门槛复验：

| 门槛 | 结果 |
|---|---|
| tests/examples 三模式全绿（0 非法 wasm） | ✅ 满足 |
| probes 抽样 `--gc+proto` 非法 wasm 归零 | ❌ **不满足**（全量 1063 例仍 3 例 proto 独有） |

结论：**`CJWASM_GC_IFACE_PROTO` 保持 opt-in，不默认置 1。**（本阶段不改
`src/` 默认值；默认路径/`--gc` 语义决策归主会话/用户。）

残余阻碍（均为既有、非本阶段引入）：

1. probes 3 例 proto 独有非法 wasm（§3），需按形状单独立项：泛型 body 内派发、
   泛型类静态派发、FSM 状态机。
2. `--gc+proto` 在 `w103a`/`w106c` 两例上输出偏离默认路径（`--gc` 不偏离）。
3. `Array<class>` 迭代仍走线性头路径；若连同「基类方法体内虚派发假设线性 this」
   一并 GC 化才可全绿（w67a_dispatch 是现成回归靶）。

## 6. 门禁汇总（阶段 24）

- build（`CARGO_TARGET_DIR=/tmp/gc24_target cargo build --release`）：✓
- `cargo test --lib`（RUST_MIN_STACK=33554432）：**1894 passed / 0 failed / 1 ignored**
  （阶段 23 基线 1893 + 新增 `retreat_proto_when_impl_class_excluded` 1 例）
- system_test 默认：**224 PASS / 1 FAIL**（`gc_set_apis` 基线既有 TRAP）/ 14 SKIP（共 239）
- `CJWASM_GC=1` system_test：**225 PASS / 0 FAIL / 14 SKIP**
- `CJWASM_GC=1 CJWASM_GC_IFACE_PROTO=1` system_test：**225 PASS / 0 FAIL / 14 SKIP**
- 确定性：默认 **235/235**、`--gc` **235/235**（0 nondeterministic）
- 默认路径逐字节（vs `/tmp/cjwasm_before24`，235 例）：**234 相同 / 1 差异**
  （仅 `w110a_float_interp`，sync #35 的 Float32/16 插值修复正确输出变化）/
  0 旧二进制可编译失败
- conformance（默认路径）：正 **5132/5132**（100%）、负 **19917/20069**（99.2%）
