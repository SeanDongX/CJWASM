# CJWasm Conformance 双口径报告（w82a / batch-82）

> 生成时间：2026-11-29 17:15
> 运行器：`.compat-run/run_conformance_ext.py`（原 `run_conformance.py` 的 A 层扩展版，默认行为零变化）
> 二进制：`/tmp/cjwasm_w82a_bin`，sha1 `b4c4253f54caf8b629767bdf6e346fff94f1d194`（abefe62 主树基线快照；主树另有 agent 并发 cargo build，故用快照隔离）
> 测试集（只读）：`third_party/cangjie_test/Conformance/Compiler/testsuite/src/tests/`，29705 个 `.cj`
> 机器可读结果：`/tmp/conf_w82a_extended_latest.jsonl`、`/tmp/conf_w82a_ext_summary.json`（合并后默认写 `.compat-run/conformance_extended_latest.jsonl` / `conformance_extended_summary.json`）
> 对照文档：`.compat-run/conformance-remaining.md`（batch-80 预估）

---

## 1. 双口径定义

| 口径 | 纳入范围 | 判定 |
|---|---|---|
| **single（旧，守线）** | `@Structure: single` / 无结构注解的 25201 个文件 | 单文件编译；负例 `@Mode:run` 走 `--checked` + wasmtime；complex-* 记 `skip_structure` |
| **extended（新）** | single + `@Structure: complex-main`（3783）；`complex-aux`（721）只作依赖，不计 executed | 多文件一次编译：`cjwasm <test> <@Dependencies 递归闭包...> -o out.wasm`；正例编译成功即 pass；负例编译失败即 pass；`@Mode:run` 正例另跑 wasmtime（仅 `run_ok` 子指标） |

- `@Dependencies` 单行空格分隔，相对**声明它的文件**目录解析，并递归展开传递闭包（与官方 harness `Test._get_dependencies` / `_prepare_build_list` 一致）。
- 多文件编译**不加** `--check-packages`：08 章/11 章的同目录多包是官方合法布局，加了会误杀 S2/S4 正例（见 conformance-remaining.md §3.3）。
- 单文件判定、`--checked` 运行期判定、输出路径（`conformance_latest.jsonl` 与摘要）与旧运行器完全一致；`--extended` 只额外写扩展结果。

## 2. 两套口径结果

| 指标 | single（守线） | extended | 变化 |
|---|---:|---:|---:|
| executed | 25201 | **28984** | +3783 |
| pass | 25049 | **27474** | +2425 |
| overall | 99.4% | **94.8%** | -4.6pp |
| positive | 5132/5132 = 100.0% | **5571/5821 = 95.7%** | 分母 +689 |
| negative | 19917/20069 = 99.2% | **21903/23163 = 94.6%** | 分母 +3094 |
| skipped aux | — | 721（不计 executed） | — |

结构拆分：

| 结构 | executed | pass | positive | negative |
|---|---:|---:|---:|---:|
| single | 25201 | 25049 | 5132/5132 (100.0%) | 19917/20069 (99.2%) |
| complex-main | 3783 | 2425 | 439/689 (63.7%) | 1986/3094 (64.2%) |

**守线验证**：
- 不带 `--extended` 全量重跑：`executed 25201 / positive 5132/5132 / negative 19917/20069 / total_files 29705`，与当前 single 口径逐项一致。
- `--extended` 运行期间写出的 `conformance_latest.jsonl` 与不带开关运行的结果**逐字节相同**（29705 行 `cmp` 通过），证明扩展开关没有污染旧输出。

## 3. S1–S6 分布（complex-main 3783）

> S 类由运行器按路径/内容启发式标注（15→S5、13/foreign→S6、14/macro 标记→S3、08→S4、有 `package` 声明→S2、其余→S1），仅用于汇总，不影响判定。

| 类 | files | positive | positive pass | negative | negative pass |
|---|---:|---:|---:|---:|---:|
| S1 多文件单包 | 2731 | 176 | 17 (9.7%) | 2555 | 1860 (72.8%) |
| S2 多包 | 651 | 282 | 238 (84.4%) | 369 | 95 (25.7%) |
| S3 宏/元编程 | 192 | 109 | 73 (67.0%) | 83 | 24 (28.9%) |
| S4 扩展导入导出 | 131 | 45 | 44 (97.8%) | 86 | 7 (8.1%) |
| S5 并发/内存模型 | 75 | 75 | 65 (86.7%) | 0 | — |
| S6 其它 FFI/C | 3 | 2 | 2 (100.0%) | 1 | 0 (0.0%) |
| 合计 | 3783 | 689 | 439 (63.7%) | 3094 | 1986 (64.2%) |

**与 conformance-remaining.md 的 S 类计数差异（12 个文件，总 3783 不变）**：S1 2731（-1）、S2 651（-5）、S3 192（+6）。原因是本运行器把 14 章之外含 `@Macro` / `quote(` / `macro package` 的用例也归 S3（08 章 1、06 章 3、04 章 2 从 S1/S2 移入），报告的分类粒度略有不同。S4/S5/S6 完全一致。

## 4. 判定可信度估计

### 4.1 负例：假拒绝 vs 假通过（仅 complex-main）

首个错误行按正则归类（`typeparam` / `overload-recursion` / `package` / `other`），负例 pass = 编译被拒绝：

| 类别 | 数量 | 说明 |
|---|---:|---|
| `typeparam`（未声明的类型参数） | **1600** | 跨文件 lambda 形参 `{x: A => ...}` 解析不到另一文件的 `class A`，**已知假拒绝** |
| `overload-recursion`（5.1.4(8)） | 0 | 同名重载误判递归只影响**正例**（见 4.2），负例侧为 0 |
| `package`（包规则） | 15 | 真实包/导入规则拒绝（S2） |
| `other` | 371 | 其它语义/语法拒绝 |
| 合计 negative pass | 1986 | |

- **假拒绝估计：1600**（S1 的 62.6% 原始拒绝率中，1600/2555 是同一个类型参数 bug，与 batch-80 抽样“65% 假拒绝”吻合）。
- **真实拒绝估计：21903 - 1600 = 20303 / 23163 = 87.7%**；只看 complex-main 为 386/3094 = **12.5%**（S1 为 260/2555 = 10.2%，与抽样 10–15% 一致）。
- **假通过（负例被接受）**：complex-main 3094 - 1986 = **1108**，按类：S1 695、S2 274、S3 59、S4 79、S6 1。这是 compiler 语义缺口的直接度量（S2/S4 的包/扩展可见性规则、S1 的 `~>` 与多重赋值类型检查）。

### 4.2 正例失败原因（complex-main）

689 个正例失败 250 个：`overload-recursion` **146**、`typeparam` 6、`other` 98。其中 S1 159 个失败里 145 个是同一个“同名重载被当递归”bug（`getBit`/`add`/`sub`/`mul`），这就是 S1 正例只有 9.7% 的全部主因。修 w82b 的重载感知递归检测后，S1 正例预计从 17/176 升到 ~162/176（145 个解锁）。

### 4.3 run 子指标（不混入主判定）

`@Mode:run` 正例在编译成功后用 `wasmtime run --invoke main` 执行（10s 超时），仅记 `run_ok`：

| 类 | run_ok / 编译成功 |
|---|---:|
| S1 | 9 / 17 |
| S2 | 102 / 198 |
| S3 | 10 / 38 |
| S4 | 13 / 36 |
| S5 | **17 / 64** |
| S6 | 1 / 2 |
| 合计 | **152 / 355 = 42.8%** |

S5 编译 65/75 通过但运行仅 17/64 成功，印证“编译即通过”对并发用例会产生假通过；主判定仍按要求只算编译，故单列此子指标。

## 5. 与 conformance-remaining.md 预估的差异

| 项 | remaining.md 预估（全部 main 仅改运行器） | 本次实测 | 差异 |
|---|---:|---:|---:|
| executed | 28984 | **28984** | 0 |
| pass | 27130 | **27474** | +344 |
| positive | 5523/5818 (94.9%) | **5571/5821 (95.7%)** | +48；分母 +3 是 3 个缺 `@Negative` 的 main 按正例计 |
| negative | 21607/23163 (93.3%) | **21903/23163 (94.6%)** | +296 |
| overall | 93.60% | **94.8%** | +1.2pp |

差异来源：

1. **正例 S2/S3/S4 比抽样估计好**：S2 84.4%（预估 65–80%）、S3 67.0%（~63%）、S4 97.8%（96–100%），合并单包编译的收益略高于抽样下限；S1 正例 9.7% 与预估 9.6% 完全吻合（145 个重载误判）。
2. **负例真实通过（编译拒绝）比抽样高**：S1 原始 72.8%（抽样 61.4%）、S2 25.7%（23%）、S4 8.1%（4–8%）；S3 28.9% 略低于抽样 31–48%。但 S1 的增量主要是假拒绝，扣掉 1600 个 typeparam 后真实拒绝只有 10.2%。
3. **口径差异**：remaining.md 的 S2 正例下限按 72%、S1 负例按抽样加权；本报告是全量逐文件实编，不再有抽样误差。
4. **S5 假通过**：remaining.md 提醒“若把 S5 计入编译即通过会得到 ~59 假通过”；实测 64 个 S5 正例编译成功、仅 17 个运行成功，假通过规模一致。

## 6. 可复现性与运行方式

```bash
# 守线：与旧运行器完全一致
CJWASM_BIN=/tmp/cjwasm_w82a_bin CJWASM_OUT=/tmp/conf_default.jsonl \
  python3 .compat-run/run_conformance_ext.py

# 扩展口径（额外写 extended jsonl + summary）
CJWASM_BIN=/tmp/cjwasm_w82a_bin \
CJWASM_OUT=/tmp/conf_ext_base.jsonl \
CJWASM_EXT_OUT=/tmp/conformance_extended_latest.jsonl \
CJWASM_EXT_SUMMARY=/tmp/conformance_extended_summary.json \
  python3 .compat-run/run_conformance_ext.py --extended
```

- 判定无随机数、无 HashMap 遍历；扩展结果 jsonl 按 path 排序写出。
- 复现检查：抽取 80 个 complex-main（S1–S6 等距）单独重跑，`verdict/category/first_error/compiled/run_ok/s_class` **80/80 与全量结果一致**。
- 唯一时间敏感项是 `run_ok`（wasmtime 超时）；主判定 `verdict` 只取决于确定性的编译结果。
- 单次全量耗时（8 worker，机器另有并发 agent）：single ~2.5 分钟；extended ~2.5 分钟（含 run 子指标）。

## 7. 已知局限

- 多包（S2/S4）仍按“同目录合并单包”编译，不复刻官方 `--output-type=staticlib` + `-L/-l` 链接，因此包可见性负例大多被接受（假通过 353 个）。
- 宏（S3）只做语法层合并编译，未真正展开；正例 67% 属于“未展开也能编过”。
- 并发（S5）wasm 单线程，无 `spawn/synchronized/原子` 语义，`run_ok` 仅 26.6%。
- FFI（S6）无原生 C 链接，正例 2/2 仅说明语法受理。
- `typeparam` 类别的扣减是上界估计：S1 main 中确有少量 9.4.1(4) 规则负例使用了相同报错文案，未逐文件区分；single 口径的同类拒绝不扣减（视为规则本身的真实拒绝）。

## 合并后复测（主树 5fe6dc1 = w82a 运行器 + w82b 重载感知递归，2026-11-29 17:30）

| 口径 | executed | pass | overall | 正例 | 负例 |
|---|---|---|---|---|---|
| single（守线） | 25201 | 25049 | 99.4% | 5132/5132 | 19917/20069 |
| **extended（观察）** | 28984 | **27621** | **95.3%** | 5717/5821 (98.2%) | 21904/23163 (94.6%) |
| ↳ complex-main | 3783 | 2572 | 68.0% | 585/689 (84.9%) | 1987/3094 (64.2%) |

- 相比 w82a 首测（abefe62）：extended pass 27474 → 27621（+147）；S1 正例 17/176 → **162/176（92.0%）**；S1 负例 1860/2555 不变（判定零变化）。
- 余下主要缺口：S1 负例 ~1600 个跨文件 lambda 类型参数假拒绝（→ w82c）、S2/S4 负例包/扩展可见性（假通过 ~353）、宏 S3、并发 S5（run_ok 17/64）、FFI S6。
- **新发现 P0**：CHIR 自由函数重载运行期派发 last-wins（`func_indices.insert(name$arity)` 覆盖；f(Int8)/f(UInt8) 都调用最后一个声明）——影响 w82b 新放行的 145 个 @Mode:run 正例的运行期正确性 → w82f 单独派发。

## 合并后复测 #2（主树 d84d496 = + w82c 跨文件类型解析 + `~>` + 多重赋值检查，2026-11-29 18:15）

| 口径 | executed | pass | overall | 正例 | 负例 |
|---|---|---|---|---|---|
| single（守线） | 25201 | 25049 | 99.4% | 5132/5132 | 19917/20069 |
| **extended（观察）** | 28984 | **28352** | **97.8%** | 5716/5821 (98.2%) | 22636/23163 (97.7%) |
| ↳ complex-main | 3783 | 3303 | 87.3% | 584/689 (84.8%) | 2719/3094 (87.9%) |

- 相比 5fe6dc1：extended pass 27621 → 28352（+731）；S1 负例真实拒绝 1860 → 2542/2555（假拒绝 1600 → 0，漏判 695 → 13）；S1 正例 162 → 171/176。
- 余下 extended 缺口：complex-main 正例 105（宏 S3、并发 S5、FFI S6、跨文件顶层可见性 7 等）、负例 375（S2/S4 包/扩展可见性 ~353、S3 宏 59）。
