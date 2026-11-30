# 阶段 23a：自动开启 proto 全量三模式验证与评估

> 分支 `gc-wasmgc` · 阶段 23（sync #34 ← compat-full@d76337b）· 2026-11-30
> 口径：默认路径 = 无 `CJWASM_GC`；`--gc` = `CJWASM_GC=1`；
> `--gc+proto` = 再加 `CJWASM_GC_IFACE_PROTO=1`。合法性以 **wasmtime 51 实跑/编译**
> 为准——`wasm-validate` 1.0.42 不识别 WasmGC `rec` group（`0x4e`），会把全部
> `--gc` 产物误报为非法，不可作为判据。

## 1. 背景与门槛

阶段 20c/21 的结论：接口原型（`CJWASM_GC_IFACE_PROTO`）保持 **env 门控**，残余阻碍
为共享 lowering 的语义缺口。batch-109（compat）已收口 Option/容器载荷拷贝
（w105d/w106c）、HashSet API 宽度与换行合并（w109c）、泛型枚举派发（w109a）；本阶段
在三模式全量上复评「是否可将 proto 默认置 1」。

**自动开启硬门槛**：`tests/examples` 全量 + probes 抽样，在 `--gc` 与 `--gc+proto`
下**无非法 wasm**、且**输出一致**。任一不满足即列出并（GC 门控）修复后复验。

## 2. 三模式全量结果（tests/examples，232 例）

| 指标 | 默认 | `--gc` | `--gc+proto` |
|---|---|---|---|
| 编译失败 | 0 | 0 | 0 |
| 非法 wasm（wasmtime compile） | 0 | 0 | 0 |
| 运行输出 `--gc` vs 默认 | — | 2 例差异 | — |
| 运行输出 `--gc+proto` vs 默认 | — | — | **0 例差异**（除随机数） |

`outdiff` 实测 3 例，逐项归因：

1. `std_features`：内含 `random`（时间种子），同一二进制重跑即漂移，**天然非确定**，非
   模式差异。
2. `w103a_iface_default_dispatch`：`--gc` 得 `...|200|...|302|...`，默认/`--gc+proto` 得
   `...|100|...|202|...`。**`--gc+proto` 与默认一致**。
3. `w106c_container_alias`：`--gc` 得 `iface=1`，默认/`--gc+proto` 得 `iface=9`。
   **`--gc+proto` 与默认一致**。

即：proto 模式对全部 232 例的输出与默认路径**一致**（仅随机数例外）；而纯 `--gc`
（无 proto）在上述 2 例存在**既有**接口派发偏差，proto 反而将其**修正**为默认行为。
（二者均为阶段 23 之前即存在的 `--gc` 偏差，与本次合并无关；见 `git show 21eacd5` 二进制
复现。）

## 3. probes 抽样（352 例，间隔取样）

| 指标 | `--gc` | `--gc+proto` |
|---|---|---|
| 编译失败 | 65 | 65 |
| 非法 wasm | 7 | **9** |
| 与 `--gc` 输出差 | — | 3（其中 2 = 下述 proto 独有非法项） |

两模式编译成功集合完全相同（65 例为 probe 自身既有的不支持语法，与 proto 无关）。非法
wasm 归因：

- **7 例两模式共有**（`b57_g01_where_iface`、`b59_g02_where_multi`、`b80_p02_iface_is`、
  `b80_u05_rune`、`b83_x02_iface_default_generic`、`b93_a1_nestedkeyclass`、
  `b98_m1_scheduler2`）：`--gc` 既有缺口（阶段 23 前即非法），非 proto 引入。
- **proto 独有 2 例**（阶段 23 前即存在，`21eacd5` 二进制同报）：
  - `b92_a2_grandparent_iface`（最小化：`class G <: P<Int64> & Tagged`，接口方法体内读
    泛型父类继承字段 `val`）：`--gc+proto` 报 `expected (ref null $type), found i32`；
    `--gc` 正常。
  - `b110a_big`（大型混合探针，任一泛型类层级 + 接口方法读继承字段路径触发）。
  - `b105_o03_option_nested`（`func make(): Option<I> { Some(P(..)) }`）**已在 23a 修复**
    （见 §4.3），从 proto 独有非法清单中移除。

## 4. 本阶段 GC 侧修复（均 GC 门控，默认路径字节不变）

### 4.1 `--gc`：局部闭包调用点返回表示改用 `gc_wasm_ty`
返回 String 等 GC ref 的闭包（`{ => y.toString() }`、`{ => "hi" }`）此前在 `--gc` 下
`call_indirect` 签名把 String 误标 i32，运行期 `indirect call type mismatch`。w109b 新示例
`w109b_match_binding_scope` 暴露该兼容侧既有缺陷类的 GC 缺口。修复：`lower_expr` 局部
函数类型变量调用点 `ret_wasm` 由 `t.to_wasm()` 改为 `self.gc_wasm_ty(t)`（与 4592/4614 处
静态 getter 修复同一缺陷类）。

### 4.2 `--gc+proto`：接口→泛型枚举实现者解箱名回退基名
`enum Wrap<T> <: Describe` 经构造点单态化为 `Wrap$Int64`；w109a 把单态化实例登记进
`enum_impls` 后，接口静态类型上的 `d.describe()` 回退路径 `enum_name=Wrap$Int64`，但装箱点
（`Expr::VariantConst`）按值的基名 `Wrap` 建 `$IBox$Wrap`。解箱按 `en`（`$IBox$Wrap$Int64`）
`ref.cast` 失配 → 运行期 `cast failure`。修复：解箱名回退到与构造点一致的基名，`own_method`
前缀判定同时接受基名（w91b_enum_option_payload 从非法 wasm / cast failure 转为正确输出）。

### 4.3 `--gc+proto`：函数尾 `Some(接口实现者)` 按返回类型装箱
`func make(): Option<I> { Some(P(..)) }`（函数体尾表达式）此前不经 `lower_expr_expected`，
落入线性 `[tag][payload]` 盒把 i32 写进 `(ref null $GObject)` 槽 → 非法 wasm。修复：
`lower_stmts_to_block` 新增 `tail_expected` 形参，函数体调用传入返回类型，使尾表达式走
20a 的 `Some(Option<接口>)` 装箱路径；其余块调用点传 `None` 保持既有语义。修复
`b105_o03_option_nested`。

## 5. 默认路径字节红线（相对 sync 前 `21eacd5` 二进制）

- `tests/examples` 232 例：**214 例逐字节相同 / 18 例差异 / 0 旧二进制可编译失败**。
  18 例差异**全部归因 w109a-c**：12 例字节变而运行输出相同（w109c API 宽度/codegen），
  6 例为新示例（`w109a×3 / w109b / w109c×2`）且新二进制输出 = 修复后正确值。
- `--gc`：217 相同 / 15 差异（同为 w109a-c 子集 + §4.1 GC 修）。
- 确定性：默认 232/232、`--gc` 232/232（0 nondeterministic）。

## 6. 最终结论与建议

**结论：仍保持 env 门控，`CJWASM_GC_IFACE_PROTO` 不默认置 1。**（本阶段不改 `src/` 默认值；
默认路径/`--gc` 语义决策归主会话/用户。）

依据：

1. **tests/examples 面已全绿**：232 例三模式 0 非法 wasm、0 编译失败，`--gc+proto` 输出
   与默认路径一致（除随机数），且 proto 修正了 `--gc` 既有的 2 处接口派发偏差
   （`w103a`/`w106c`）。就此面而言 proto 已可推荐开启。
2. **probes 面仍存 2 例 proto 独有非法 wasm**（`b92_a2_grandparent_iface` 及其同类
   `b110a_big`）：`class G <: P<Generic> & I` 形态下，接口方法体内读泛型父类**继承字段**
   经 itable/装箱路径产生 `expected ref, found i32`。这两例在纯 `--gc`（无 proto）下可
   正常编译运行——自动置 1 会把它们从「可用」翻转为「非法 wasm」，属硬回归。该缺口系
   阶段 23 之前既有（`21eacd5` 复现），非本次合并引入，需在 class 泛型继承 + proto itable
   解箱路径单独立项闭合。

**建议**：

- 保留 `CJWASM_GC_IFACE_PROTO=1` 作为 opt-in；在文档与发布说明中**推荐**对「不含
  `class <: 泛型父类 & 接口` 且接口方法读继承字段」的程序开启 proto（可获得与默认一致
  的输出，并规避 `w103a`/`w106c` 类 `--gc` 偏差）。
- 后续 stage 以 `b92` 最小复现（`class G <: P<Int64> & Tagged` + 接口方法读 `val`）为
  靶点闭合第 2 条缺口；闭合后本硬门槛即可转绿，届时再评估默认置 1。

## 7. 门禁汇总（阶段 23）

- build（`CARGO_TARGET_DIR=/tmp/gc23_target`）：✓
- `cargo test --lib`（RUST_MIN_STACK=33554432）：**1893 passed / 0 failed / 1 ignored**
- system_test 默认：**221 PASS / 1 FAIL**（`gc_set_apis` 基线既有 TRAP，新旧二进制均复现）/ 14 SKIP
- `CJWASM_GC=1` system_test：**222 PASS / 0 FAIL / 14 SKIP**
- `CJWASM_GC=1 CJWASM_GC_IFACE_PROTO=1` system_test：**222 PASS / 0 FAIL / 14 SKIP**
- 确定性：默认 **232/232**、`--gc` **232/232**
- conformance（默认路径）：正 **5132/5132**（100%）、负 **19917/20069**（99.2%）
- 三模式全量：0 非法 wasm / 0 编译失败；`--gc+proto` 输出与默认一致（除随机数）
