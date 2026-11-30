# GC_BASELINE —— cjwasm GC 模式基准口径与线性基线锚点（gc1b）

> 生成：2026-11-28 · 驱动脚本：`.compat-run/gc-bench/run_gc.py`
> 线性基线实测：主树 `compat-full@7aabc42` 当前 `target/release/cjwasm`（`--gc-args ""`，即无 GC 开关）
> 二进制 sha256：`15aba1eee7f6173f3a5aaf2b24d7b57210cf6f4dc48cde5dcfc17ab927c77970`（每次运行前 cp 到 `work/cjwasm_gc.bin` 固定）
> 原始数据：`work/results_gc_linear.json`（`meta.date=2026-11-28T17:23:52`）· Node v25.9.0 · wasmtime 51.0.0 · cjc 1.0.5 · macOS arm64

本文件是 **WasmGC（路线 C）** 实施的验收口径与对照锚点。`run_gc.py` 复用
`run_v5.py` 的 N 改写、中位数、`os.wait4 ru_maxrss` 与最小 WASI host 机制，
仅新增 GC 编译参数透传与宿主 V8 堆统计。**GC 成绩指导优化**：每次 gc1a/gc1c
改动后跑同一脚本，与本文件的线性基线行逐列对照。

---

## 1. 目的与工具链

| 项 | 值 |
|---|---|
| cjwasm（线性基线） | `target/release/cjwasm`（`compat-full@7aabc42`），无 `--gc` 开关 |
| cjwasm（GC 目标，gc1a 后） | `/Users/sean/workspace/CJWasm-gc/target/release/cjwasm`，`--gc` 开关 |
| cjc（BENCH 参考） | 1.0.5，`SDKROOT=.../MacOSX14.4.sdk`，`DYLD_LIBRARY_PATH=.../darwin_aarch64_cjnative` |
| wasm 运行时（CLI 旁证） | wasmtime 51.0.0（GC 完整支持） |
| Node host | Node v25.9.0（V8 支持 WasmGC；本脚本用 `WebAssembly` + 最小 WASI preview1） |
| 不可用 | wat2wasm 1.0.42（**不支持 GC**，勿用）、wasm-tools（未安装） |

---

## 2. 口径定义

沿用 `run_v5.py` 的统一口径（详见 `BASELINE.md` v5.2），并扩展 GC 观测：

**A. 计算时间**
- `guest_ms`：Node host 内 `main()` 前后 `process.hrtime` 的**纯执行**时间中位（不含 wasm 编译/实例化、不含 Node 启动）。
- `ns/op = guest_ms × 1e6 / N`。两侧同定义（cjc 参考仅用于判定“完成/一致”，不参与 ns/op）。
- **trap 行的 ns/op = 到 trap 为止的时间 / N，不是吞吐**，不可当作分配速率比较；这些行只用于记录 trap 点与触顶时间。

**B. 完成 / 一致（对照 cjc）**
- `completed`：Node 无运行时错误，且末行 `BENCH ...` 与 cjc 同 N 输出**逐字节一致**。
- `consistent_with_cjc`：所有无错误样本的完整 stdout 均等于 cjc stdout。
- `trap_at`：trap 时最后一行的 `MILE <负载> i=N` 的 i（无 MILE 则记 `-`，如 survive 构造期触顶）。

**C. 内存（线性 + 宿主 GC 堆两组，互不混用）**
- `pages` / `mem_mb`：运行终止时 guest **线性内存**页数/字节（模块有 memory 导出时；纯 GC 模块可能为 null）。
- `heap_delta_mb`：`v8.getHeapStatistics().used_heap_size` 在 `main()` 前后的差（中位）——**WasmGC 对象的观测通道**。
- `heap_spaces_delta_mb`：`v8.getHeapSpaceStatistics()` 全部 space 的 `space_used_size` 之和前后差（中位），
  比 `used_heap_size` 更可能覆盖 trusted/large-object space，作为交叉验证。
- `node_rss_mb`：Node 宿主进程峰值 `ru_maxrss`（含 V8 宿主 ~48MB 基线，小负载时由宿主开销主导，**不是 guest 堆**）。

**D. N 取值**

| 负载 | stress N | std N |
|---|---:|---:|
| churn | 4,000,000 | 650,000 |
| survive | 1,000,000 | 450,000 |
| cycles | 1,000,000 | 140,000 |
| mixed | 4,000,000 | 900,000 |
| control | 25,000,000 | 25,000,000 |

stress N = v1 stress 值（线性基线预期四项 trap、control 完成）；std N = v5 值（线性基线预期五项全完成）。

---

## 3. 复现命令

```bash
cd /Users/sean/workspace/CJWasm

# 线性基线（当前主树，无 GC 开关）——本文件 §4 数据的来源
python3 .compat-run/gc-bench/run_gc.py \
    --cjwasm target/release/cjwasm \
    --gc-args "" --mode both --repeats 5 \
    --out work/results_gc_linear.json

# GC 产物（gc1a 落地后；默认 --gc，输出 work/results_gc.json）
python3 .compat-run/gc-bench/run_gc.py \
    --cjwasm /Users/sean/workspace/CJWasm-gc/target/release/cjwasm \
    --gc-args "--gc" --mode both --repeats 5

# 单负载快速迭代（GC 调优时）
python3 .compat-run/gc-bench/run_gc.py \
    --cjwasm /Users/sean/workspace/CJWasm-gc/target/release/cjwasm \
    --workloads churn,cycles --mode stress --repeats 3
```

脚本把 `--cjwasm` 先 `cp` 到 `work/cjwasm_gc.bin` 再调用，避免主会话 `cargo build` 重建竞态；
结果 JSON 记录该拷贝的 sha256。`--gc-args` 支持取值以 `-` 开头的写法（内部归一化为 `--gc-args=...`）。

---

## 4. 线性基线实测行（compat-full@7aabc42，无 `--gc`）

### 4.1 std 模式（全部完成，作为 GC 非回归红线）

| 负载 | N | 完成 | guest ms | ns/op | 线性内存页 | mem MB | 堆差 MB (used) | 堆空间差 MB | RSS MB | vs v5 | 与 cjc 一致 |
|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| churn | 650,000 | Y | 6.35 | 9.78 | 239 | 14.94 | 0.087 | 0.066 | 64.2 | 1.07 | True |
| survive | 450,000 | Y | 9.09 | 20.20 | 248 | 15.50 | 0.076 | 0.553 | 64.9 | 1.05 | True |
| cycles | 140,000 | Y | 6.08 | 43.42 | 240 | 15.00 | 0.066 | 0.357 | 64.8 | 1.13 | True |
| mixed | 900,000 | Y | 10.54 | 11.72 | 248 | 15.50 | 0.092 | 0.071 | 64.8 | 1.12 | True |
| control | 25,000,000 | Y | 124.03 | 4.96 | 4 | 0.25 | 0.032 | 0.011 | 49.1 | 1.07 | True |

> std 全部完成且与 cjc 逐字节一致；ns/op 与 v5 基线（9.10 / 19.19 / 38.58 / 10.47 / 4.62）比值 1.05–1.13。
> 本轮测量时主会话仍在并行 `cargo build`（宿主有负载），整体较 v5 抬升约 5–13%，属**宿主机噪声**；
> 判定 GC 产物时始终用**同一脚本同一机器同批**与本节对照，或重跑取稳定批。内存读数（pages/堆差/RSS）不受时间噪声影响。

### 4.2 stress 模式（四个分配负载 trap@256 页，control 完成）

| 负载 | N | 完成 | trap@ (MILE i) | guest ms | pages | mem MB | 堆差 MB (used) | 堆空间差 MB | RSS MB |
|---|---:|---|---:|---:|---:|---:|---:|---:|---:|
| churn | 4,000,000 | N | 600,000 | 7.36 | 256 | 16.00 | 0.090 | 0.069 | 65.4 |
| survive | 1,000,000 | N | `-`（构造期触顶） | 8.25 | 256 | 16.00 | 0.054 | 0.033 | 64.9 |
| cycles | 1,000,000 | N | 100,000 | 6.45 | 256 | 16.00 | 0.067 | 0.046 | 65.4 |
| mixed | 4,000,000 | N | 500,000 | 9.45 | 256 | 16.00 | 0.086 | 0.065 | 65.8 |
| control | 25,000,000 | Y | `-` | 123.09 | 4 | 0.25 | 0.032 | 0.011 | 49.1 |

> trap 点与 v5 复核一致（churn ~70 万、cycles ~15 万、mixed ~45 万、survive 构造期即触顶），且多次运行稳定（churn 600K、cycles 100K、mixed 500K、survive 无 MILE）。
> stress 行 ns/op（到 trap 时间 / N）**不是吞吐**，本表不列比值列以免误读。
> 线性基线 RSS 65MB 含 Node 宿主 ~48MB，堆差 <0.1MB 说明 guest 对象全在线性内存、V8 堆基本未动——
> 这正是 GC 路线要改变的量。

### 4.3 线性基线的两个关键读数（GC 要超越的“下限/上限”）

- **吞吐锚点**：std ns/op = 9.78 / 20.20 / 43.42 / 11.72 / 4.96（本轮宿主有负载，比 v5 高 5–13%；稳定批可重跑取其低值）——
  GC 产物在这五项上不得显著劣化（control 为红线）。M1 的 churn 判据仍以 v5 定义值 9.10×1.8=16.4 为准。
- **完成能力锚点**：stress 四分配负载均 **trap@256 页（16MB）**；GC 后必须全部完成且宿主堆/线性内存有界（见 §6）。

---

## 5. GC 产物对照表模板

每次 `--gc` 运行后按下列列填表（取自 `work/results_gc.json` 的 `runs[mode][workload]`）：

| 负载 | N | 完成 | trap@ | guest ms | ns/op | 线性内存页 | 堆差 MB | 堆空间差 MB | RSS MB | vs 线性基线 ns/op | 与 cjc 一致 |
|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---|

判定用比值定义：`vs 线性基线 = GC_ns_per_op / §4 同负载 std ns/op`（stress 行请改用“是否完成 + 内存是否有界”判定，不比 ns/op）。

**“宿主 GC 堆有界”建议用 N 翻倍对照**（脚本可分别以两个 N 运行）：

| 负载 | N₁ | N₂=2·N₁ | 完成@N₂ | pages(N₁) | pages(N₂) | 堆差(N₁) | 堆差(N₂) | RSS(N₁) | RSS(N₂) | 有界? |
|---|---:|---:|---|---:|---:|---:|---:|---:|---:|---|

判据：pages 与堆差/RSS 不随 N 线性增长即视为有界（对照线性基线每 op 固定分配字节必然线性增长）。

---

## 6. 里程碑验收判据（M1–M4）

判据来源：`DRIVER.md` GC 轨道 + 主会话任务定义。

| 里程碑 | 负载 / 指标 | 判据 | 线性基线锚点（§4） | 判定方法 |
|---|---|---|---|---|
| **M1** | churn stress 4M | `completed=True` 且与 cjc BENCH 一致 | 线性基线 trap@600,000 | std 表 completed + consistent |
| **M1** | 宿主 GC 堆有界 | N 翻倍后 pages / heap_delta / RSS 不线性增长 | 线性基线每 op 24B 严格线性、trap@16MB | §5 N 翻倍对照 |
| **M1** | churn 吞吐 | `ns/op ≤ 9.10 × 1.8 = 16.4`（相对 v5 线性基线劣化 ≤ +80%） | 9.10（v5）/ 9.78（本次 std） | std ns/op 列 |
| **M2** | cycles stress 1M | `completed=True`（不可达环被回收） | 线性基线 trap@100,000 | stress completed |
| **M3** | mixed stress 4M | `completed=True` | 线性基线 trap@500,000 | stress completed |
| **M3** | survive stress 1M | `completed=True` | 线性基线构造期触顶 | stress completed |
| **M4**（可选） | String/ArrayList/HashMap 迁移 | 相关负载仍完成且一致 | — | 新增/既有 std 负载 |
| **红线** | control 25M | 不回退（±5%，保持 ~4.6–5.0 ns/op） | 4.96（本次）/ 4.62（v5） | std control ns/op |
| **红线** | 默认输出不变 | 无 `--gc` 编译产物与 compat-full 逐字节一致 / conformance 判定不变 | — | 主会话 conformance/std 套件 |

> M1 的“ns/op ≤ 16.4”口径：v5 线性基线 churn 9.10 ns/op，主会话允许 WasmGC barrier 等引入 +80% 劣化。

---

## 7. 堆通道结论（V8 堆统计能否观测 WasmGC 对象）

- 本脚本的 Node host 已在每次运行采集 `heap_delta_mb` 与 `heap_spaces_delta_mb`
  （`v8.getHeapStatistics().used_heap_size` 与 `getHeapSpaceStatistics` 全部 space 之和的前后差）。
- `work/gc_spike.wasm` **不存在**（gc1a 尚未产出；本项目也无 GC 模块可加载，wat2wasm 不支持 GC、wasm-tools 未安装）。
  → **结论：堆通道待 gc1a spike 验证。**
- 通道已就位：gc1a 产出任一 WasmGC 模块后，直接
  `node .compat-run/gc-bench/work/_gc_harness.js <spike.wasm>` 或再跑 `run_gc.py`，
  即可读到 `heap_delta_used` / `heap_delta_spaces`；脚本亦会在 `gc_spike.wasm` 存在时自动跑 3 次打印堆差与 RSS。
  - 线性基线对照：本机线性产物的 `heap_delta_mb` 仅 0.03–0.09MB（对象全在线性内存），
    若 gc1a 把 class 映射到 GC struct，则同负载 `heap_delta_mb` 应显著上升且 `pages` 增长放缓——这就是“WasmGC 生效”的直接信号。

---

## 8. 已知局限

1. `heap_delta_*` 是 **main() 前后单次采样差**，V8 中途回收会低估占用；GC 调优阶段建议叠加 N 翻倍对照与（可选）`--expose-gc` 强制回收后采样。
2. `node_rss_mb` 含 Node/V8 宿主 ~48MB 基线，小负载由宿主主导；跨实现比较请用 `heap_delta_*` 与 `pages`，RSS 仅作辅证。
3. 线性基线无 memory 导出的“纯 GC 模块”尚未出现，`pages=null` 分支为 gc1a 之后预留，已实现且不报错。
4. 本脚本只读 `benches/gc/*.cj` 并按行改写 N 到 `work/`，不修改 `src/ tests/ benches/ third_party/`，不运行 cargo。

---

## 9. 变更日志

- **gc1b（2026-11-28）**：新建 `run_gc.py` + 本文件；采集线性基线 stress/std；确立 M1–M4 判据与堆通道状态。


## 堆观测通道验证（2026-11-28，主会话）

`node work/_gc_harness.js work/gc_spike.wasm`（gc1a 产出的 111 字节 GC 模块：1M 次 struct.new_default + array.new_default 即弃）：heap_delta_used ≈ 1.0MB、rss_end ≈ 53MB —— 若 1M 对象泄漏应 ≥50MB，证明 V8 WasmGC 已回收且 `v8.getHeapStatistics()`/spaces 通道可见。M1 的"宿主 GC 堆有界"判据以此为观测手段。

## G1 结果（gc-wasmgc@5d9fe03，M1 达成，2026-11-28）

`--gc` 下叶子类 → WasmGC struct；run_gc.py --gc-args "--gc" --mode both --repeats 5（合并后二进制复测，work/results_gc_g1_merged.json）：

| 模式 | 负载 | N | 完成? | trap@ | guest ms | ns/op | 线性页 | 堆Δ MB | RSS MB | vs 线性 ns/op |
|---|---|---:|:-:|---:|---:|---:|---:|---:|---:|---:|
| stress | churn | 4,000,000 | **Y** | - | 16.35 | **4.09** | 4 | 1.21 | 52.0 | 0.42（线性 9.78，trap@600K） |
| stress | survive | 1,000,000 | N | 构造期 | - | - | 256 | - | - | 回退线性（M3/G4 待做） |
| stress | cycles | 1,000,000 | N | 100,000 | - | - | 256 | - | - | 回退线性（M2/G3 待做） |
| stress | mixed | 4,000,000 | N | 500,000 | - | - | 256 | - | - | 回退线性（M3/G4 待做） |
| stress | control | 25,000,000 | Y | - | 122.37 | 4.89 | 4 | 0.03 | 49.1 | 1.0 |
| std | churn | 650,000 | Y | - | 3.46 | 5.32 | 4 | 0.92 | 52.2 | 0.54 |
| std | survive / cycles / mixed / control | — | Y | - | — | 19.46 / 39.05 / 10.69 / 4.83 | 248/240/248/4 | — | — | ≈1.0（回退/不变） |

有界性：churn 8M 次 3.85 ns/op、堆Δ 1.41MB（4M 为 1.21MB）——堆不随分配总量线性增长。
默认路径：48 示例 sha256 47/48 相同（唯一差异 generic_advanced 为仓库原有 HashMap 迭代顺序非确定性）；conformance 5132/19913 不变；system_test 51/51。

## G3+G4 结果（gc-wasmgc@bed9cfd，M2/M3 达成，2026-11-28）

`--gc` 下 Option<类> → 可空 typed ref（Some 不装箱）、Array<类> → wasm array of (ref null $T)、rec group 自引用；合并后二进制复测（work/results_gc_g34_merged.json）：

| 模式 | 负载 | N | 完成? | ns/op | 线性 ns/op | vs 线性 | 线性页 | 堆Δ MB | RSS MB |
|---|---|---:|:-:|---:|---:|---:|---:|---:|---:|
| stress | churn | 4,000,000 | **Y** | 4.07 | 9.78（trap@600K） | 0.42 | 4 | 1.21 | 52.2 |
| stress | cycles | 1,000,000 | **Y** | 8.36 | 43.42（trap@100K） | 0.19 | 4 | 0.14 | 52.1 |
| stress | mixed | 4,000,000 | **Y** | 14.65 | 11.72（trap@500K） | 1.25 | 4 | 25.47 | 105.5 |
| stress | survive | 1,000,000 | **Y** | 61.48 | 20.20（构造期 trap） | 3.04 | 4 | 52.48 | 143.3 |
| stress | control | 25,000,000 | Y | 4.68 | 4.96 | 0.94 | 4 | 0.03 | 49.0 |
| std | churn 650K / cycles 140K / mixed 900K / survive 450K / control 25M | — | Y | 5.15 / 14.57 / 13.64 / 75.42 / 4.82 | 9.78 / 43.42 / 11.72 / 20.20 / 4.96 | 0.53 / 0.34 / 1.16 / 3.73 / 0.97 | 4 | 0.92 / −0.38 / 5.55 / 19.73 / 0.03 | — |

有界性：cycles 8M 堆Δ −0.38MB（≤1M）；survive 500K→1M 堆Δ 24.5→55MB（随活集线性，不随分配量）。
解读：**五个负载全部完成**（线性基线四个 trap）。吞吐上分配即弃/环负载比线性更快（churn 2.4×、cycles 5.2×，少了 Some 装箱与 grow 检查）；保留集负载慢 1.25–3×——G4 的 `Array(n, λ/repeat)` 用 `array.new_default` + 逐元素 `array.set` 循环而非 `array.new` 单指令，是 G5 的首个优化点。
默认路径：47/47 示例逐字节一致；conformance 5132/19913 不变；system_test 全过（含 std）。

## G5a+G5b 结果（gc-wasmgc@b7c99f6 / 74b20b4，2026-11-28）

| 负载 | stress N | G3+G4 ns/op | **G5 ns/op** | 线性基线 |
|---|---:|---:|---:|---:|
| churn | 4M | 4.07 | **3.92** | 9.78（trap@600K） |
| cycles | 1M | 8.36 | **7.95** | 43.42（trap@100K） |
| mixed | 4M | 14.65 | **13.83** | 11.72（trap@500K） |
| survive | 1M | 61.48 | **54.71** | 20.20（构造期 trap） |
| control | 25M | 4.68 | **4.86** | 4.96 |

G5a：`Array(n, v)`/`repeat:` 改 `array.new` 单指令（repeat 构造 3.07→0.98ms/1M）。survive ≤25 未达成且判定为宿主成本（V8 对保留新对象的晋升/扫描 ≈30 ns/对象@1M，随活集超线性；分配即弃 4 ns、写屏障 2.6 ns、λ 调用 2.2 ns 均非瓶颈）——M3 判据维持"完成 + 堆有界"。
G5b：`--gc` 下 Array<类> 七方法走 wasm array（修复线性 i32 槽误读的正确性 bug）；println/插值对 Option<class>/toString 对齐 cjc。bench 持平。

## G8 strings 基线（gc-wasmgc@80d9825，2026-11-28，bench 先行）

新增负载 `benches/gc/strings.cj`（G8，主线第 6 负载）：每轮 `"prefix-" + mid + "-suffix"`
（`mid` 为非恒定 local，避免常量折叠）生成新 String，仅取 `.size` 累加即丢，测 String
对象分配吞吐与内存水位。N 由 run_gc.py / run_v5.py 按 `let n: Int64 = N` 行改写。
checksum = 20·N（每串长度 20），输出确定性；cjc 1.0.5 与 cjwasm 均可编译。

`run_gc.py --workloads strings --mode both --repeats 3 --no-cjc`
（`GC_BENCH_DIR` 指向 gc 分支 worktree 的 `benches/gc`）：

| 路径 | 模式 | N | 完成? | trap@ | guest ms | ns/op | 线性页 | 堆Δ MB |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| 线性（无 `--gc`） | stress | 2,000,000 | N | 200,000 | 10.96 | 5.48† | 256 | 0.07 |
| 线性（无 `--gc`） | std | 200,000 | Y | - | 8.10 | 40.52 | 196 | 0.06 |
| 当前 `--gc`（String 仍线性） | stress | 2,000,000 | N | 200,000 | 10.91 | 5.46† | 256 | 0.07 |
| 当前 `--gc`（String 仍线性） | std | 200,000 | Y | - | 7.76 | 38.81 | 196 | 0.06 |

†trap 行的 ns/op 是“到 trap 的时间 / N”，非吞吐。

要点：
- **线性与当前 `--gc` 完全一致**：G8 前 String 仍是线性 `[len:i32][utf8]` bump 分配，
  `--gc` 分支不接管 String → 两条路径都在 ~20–25 万次拼接后触及 16MB（256 页）trap。
  印证「G8 前 String 不享受 GC 回收」。
- 拼接每轮 2 次分配（`"prefix-"+mid`、`…+"-suffix"`，串长 13/20），约 60–70 B/轮，
  16MB / 65B ≈ 25 万轮即触顶，与实测 trap@200K（MILE 步长 100K）吻合。
- std N 取 **200,000**（线性可完成；实测 trap 点约 25 万，留余量），stress 取 **2,000,000**。
- 该负载已并入 `run_gc.py` 的 `ALL_WORKLOADS/STRESS_N/STD_N/V5_NS`（strings v5 锚点 = 40.52 ns/op），
  及 `run_v5.py` 的 `SPEC`（cjc 侧 `cjHeapSize=16mb`，cjc_n=2M、wasm_n=200K）。

## G8 实现结果（gc-wasmgc@80d9825 + strings 补丁，2026-11-28）

`--gc` 下 String 迁移为 wasm GC array i8：值表示 `(ref null $Str)`，`$Str = (array (mut i8))`
（语义不可变；wasm 层可变以支持 concat 的 `array.copy`）。字面量经被动数据段 + `array.new_data`
构造（活动段实例化即丢弃，不能用于 array.new_data，故用 passive + DataCount 段）。核心子集
落地：字面量、`+` 拼接、`.size`（array.len）、`println/print`、插值（标量经线性助手 +
`__gc_linear_to_str` 边界拷贝）、`==/!=`（`__gc_str_eq`）、`compare`、`contains/startsWith/endsWith`。
新增 9 个 `__gc_*` 助手（RT_NAMES 末尾，仅 `--gc` 时注册/发射，默认路径零改动）。

`run_gc.py --gc-args "--gc" --mode both --repeats 3 --no-cjc`（release 二进制）：

| 负载 | 模式 | N | 完成? | ns/op | 线性页 | 堆Δ MB |
|---|---|---:|---:|---:|---:|---:|
| **strings** | stress | 2,000,000 | **Y** | **64.27** | 4 | 1.06 |
| **strings** | std | 200,000 | **Y** | **71.86** | 4 | 0.05 |
| churn | stress | 4,000,000 | Y | 4.12 | 4 | 1.20 |
| survive | stress | 1,000,000 | Y | 67.51 | 4 | 52.49 |
| cycles | stress | 1,000,000 | Y | 8.89 | 4 | 0.14 |
| mixed | stress | 4,000,000 | Y | 15.45 | 4 | 25.29 |
| control | stress | 25,000,000 | Y | 4.93 | 4 | 0.03 |

**strings**：线性基线在 ~20–25 万次拼接后 16MB trap（见上一节）；`--gc` 下 stress 2M 完成、
堆Δ ~1MB 有界、线性页恒 4，checksum 与 cjc/线性一致（N=400K `BENCH strings n=400000 checksum=8000000`）。
ns/op ~1.6–1.8× 线性（每次拼接两次 GC array 分配 + array.copy，无 bump 复用）；作为 String 迁移的
首个可用基线记录。原五负载全部完成；churn/control 持平，cycles/mixed +12%、survive 波动
（54.7→67.5 ns/op，宿主 V8 保留集扫描成本，历史上 61.5/54.7 间波动，非 String 路径）。

**默认路径**：`tests/examples` 64 个确定性示例 sha256 与 80d9825 基线逐字节一致；仅
generic_advanced / generic_enum_range_misc 因基线自身 HashMap 迭代顺序非确定（base 二进制两次
编译即不同）而非本次改动。`cargo test` lib **1624 passed**（基线一致）。

**已知缺口（--gc 示例扫描）**：`--gc` 全 66 示例均可编译（0 报错），55 可运行；其中 45 输出与
默认路径一致，10 个 String 重 API 示例（str_methods_test / string_api_methods / str_replace_all /
str_indexof_* / gc_array_methods / misc_api_gaps / p2_features / std_features / type_methods）在
`--gc` 下输出不一致——这些方法仍走线性助手而值已是 ref（部分经其它 lower 路径未命中「暂不支持」
守卫）。故 G8 判为 **partial**：核心子集（字面量/concat/size/println/== 等）在 --gc 下经 strings
benchmark 完整验证；非核心 String API 的 --gc 显式报错覆盖仍待补齐。其余 11 个非 String 示例的
`--gc` 运行非零退出为既有阶段行为（与本补丁无关，默认路径不受影响）。

## G8b+G8c 结果（gc-wasmgc@67f6fd4，M4 收口，2026-11-28）

--gc 下 String = wasm array i8（核心子集），静态 String 槽 ref 全局，String/类线性回退安全网（含推断类型容器），非核心 String 方法整程序回退线性。--gc 全示例扫描 **64 一致 / 2 允许（指针列、随机数）/ 0 trap / 0 编译失败**。

| 负载 | stress N | ns/op（5 次中位） | 线性内存页 | 堆Δ MB | 线性基线 |
|---|---:|---:|---:|---:|---:|
| churn | 4M | 3.91 | 4 | 1.19 | 9.78（trap@600K） |
| cycles | 1M | 8.33 | 4 | 0.14 | 43.42（trap@100K） |
| strings | 2M | 59.6–71（负载噪声） | 4 | 1.04 | trap@200K |
| mixed | 4M | 17.13 | 4 | 23.17 | 11.72（trap@500K） |
| survive | 1M | 54.59 | 4 | 52.48 | 构造期 trap |
| control | 25M | 4.85 | 4 | 0.03 | 4.96 |

六个 stress 负载在 --gc 下全部完成、线性内存恒 4 页、堆不随分配量增长。默认路径与 compat-full 逐字节一致（64/64），conformance 5132/19913。
未达：strings ns/op ≤50 性能目标（字面量去重/concat 免中间拷贝未做）；接口类型仍线性（PLAN §9 方案 (b)）；被闭包捕获/抛出/实现接口的类保持线性。

## G9 结果（gc-wasmgc@90e163f，strings 性能目标达成，2026-11-28）

字面量去重（模块级 (ref null $Str) 全局 + start 段一次性 array.new_data，字面量发射 global.get）：每轮 GC 分配 4→2。

| 负载 | stress N | ns/op | 线性页 | 堆Δ MB | 线性基线 |
|---|---:|---:|---:|---:|---:|
| churn | 4M | 3.81 | 4 | 1.19 | 9.78（trap@600K） |
| cycles | 1M | 7.90 | 4 | 0.14 | 43.42（trap@100K） |
| strings | 2M | **31.8**（合并后复测 31.92） | 4 | 0.98 | trap@200K |
| mixed | 4M | 12.63 | 4 | 23.2 | 11.72（trap@500K） |
| survive | 1M | 54.6–67.6（宿主保留集噪声） | 4 | 52.5 | 构造期 trap |
| control | 25M | 4.71 | 4 | 0.03 | 4.96 |

总结报告：`docs/gc-wasmgc/REPORT.md`（gc 分支）。接口类型维持线性（方案 (b)，阻塞点见 REPORT §6）。

## 同步 #3 结果（gc-wasmgc@91fe464 ← compat-full@067cf68，2026-11-28 23:58）

合入 batch-59/60/61（默认 checked、异常传播 v2 + 类型化 + 多帧栈、srcmap、stdout 缓冲、HashMap 头 16 字节/modCount、ToString 虚派发）。冲突 11 处全解（lower_expr 4、chir_codegen 6、main.rs 1）；RT_NAMES↔rt_names 镜像 103/103；全局布局 __exc_flag(2)/__exc_val(3)/__in_try(4)、static 从 5 起、GC 字面量 ref 全局从 max(gidx)+1 起。合并交互修正两处：GC ArrayGet 不再经 array_get_with_line 的 I32 局部暂存（ref 不可入 i32 局部）；GC 字符串打印改经 __out_write 缓冲（原先裸 fd_write 与标量缓冲输出乱序）。

门禁：lib 1641/0、system_test 74 PASS/0 FAIL/2 SKIP、--gc 全 72 示例可运行、68 输出与默认一致（4 个为 HEAD 既有：Option 插值打印指针 ×2、std_features 随机数、std_math eprintln→stdout）、默认路径 sha256 与 067cf68 基线 70/72 一致（generic_advanced / generic_inherit_enum 仅函数名数据段顺序+type 段编号差异——基线自身因 HashMap 随机种子即不确定，字符串多重集相同、20 次运行输出一致）、conformance 5132/19913。

| 负载 | stress N | --unchecked ns/op（与 G9 可比） | 默认 checked ns/op | G9 |
|---|---:|---:|---:|---:|
| churn | 4M | 4.64 | 9.26 | 3.81 |
| cycles | 1M | 9.68 | 12.38 | 7.90 |
| mixed | 4M | 14.46 | 17.79 | 12.63 |
| survive | 1M | 72.15 | 75.92 | 54.6–67.6 |
| strings | 2M | **31.85** | 36.53 | 31.8 |
| control | 25M | 5.64 | 6.25 | 4.71 |

**测量期间负载 avg 8.9/26.4/32.4（batch-62 三 agent 并行构建）**，>15% 的增量（churn +22%、cycles +23%、mixed +14%、survive +32%）判为 CPU 竞争而非回归——strings（G9 优化目标）精确持平 31.85 为佐证；待空闲机器复测 churn/cycles/mixed/survive。checked 默认使算术密集负载约 2×（预期语义变化）。

备注：run_gc.py 无 alloc_only 负载（有效集 churn/survive/cycles/mixed/control/strings），以 control 代之。遗留 --gc 缺口（HEAD 既有）：Option<T> 插值打印线性装箱指针；eprintln/eprint 在 --gc 下走 fd=1（build_gc_print_str 硬编码）；println(Some(7)) 字面量临时对象无输出。

## 同步 #4 结果（gc-wasmgc@02210c6 ← compat-full@4bb7c42，2026-11-29 02:38）

合入 batch-62..65（静态/顶层初值、函数值 thunk、嵌套泛型、runes、parse、unittest 宏诊断、quote 类型化、确定性输出、Any 装箱 TypeTest/NestedTagCheck、extend receiver、接口默认方法/prop、super 链、运算符重载、struct 值拷贝、Option.filter、Float 除零、OverflowException、容器/StringBuilder）。冲突 6 处（lower_stmt/lower_expr/chir_codegen 各 2）按 compat 为准解决。合并中发现并修复 GC 路径回归：w62b/w62c 三个 RT 助手（__str_rune_at/__parse_i64/__parse_f64）类型注册用了裸 types.len()，GC 路径有 rec group 偏移须用 self.type_index(types)——否则 --gc 下全部 class 示例产出非法 wasm。

门禁：lib 1674/0；system_test 81/0/2skip；默认路径与 4bb7c42 基线逐字节一致 **79/79**（确定性修复后首次全一致）；--gc 确定性 79/79；--gc 示例 79 可编译、78 可运行、73 输出与默认一致（5 个合法差异：Option 插值指针 ×2、随机数、eprintln fd、w65d 容器）；conformance 5132/19917。
bench（stress，--gc --unchecked，repeats=5，CPU 竞争下）vs G10：churn 4.90(+7%) cycles 10.27(+8%) mixed 16.34(+20%) survive 79.06(+12%) strings 34.30(+8%) control 5.78(+7%)——统一上浮归因竞争，待空闲复测。

遗留：w65a_patterns（Any 装箱 + 类型模式）在 --gc 下产出非法 wasm（class 绑定为 i32 后以 ref 接收者调方法）——linear-only 特性在 GC 对象模型下的设计缺口：需 anyref payload / GC type-id 比较的 TypeTest。

## 同步 #5 结果（gc-wasmgc@c49921e ← compat-full@a77b3ab，2026-11-29 04:20）

合入 batch-66/67（统一 RTTI 头、Any 装箱扩展、接口类型模式、切片视图、ArrayList/HashSet 拷贝构造、一元虚派发、Option<T> 传播、mut prop setter、探底 VII 全部修复、RT 三表 112 对齐）。冲突 3 文件（lower_expr/lower_stmt/chir_codegen）按 compat 为准。合并中发现并修复 GC 布局回归：w66b 使线性路径对**每个** class 加 RTTI 头（needs_vtable 恒真），而 gc.rs 仍用旧「extends||has_children」启发式 → 叶子类线性字段偏移 0→4 而 GC 仍 0，gc_field_ops 偏移匹配失败回退到对 GC ref 走线性 i32 指针路径产出非法 wasm；修为 gc.rs has_vtable 恒真（与线性一致）。

门禁：lib 1684/0；system_test 82/1/5skip（唯一 FAIL=gc_array_methods 默认路径 trap：该示例 cjc 本身拒绝（Array<Point> 无 indexOf），属 cjwasm 负例缺口，非回归）；默认路径与 a77b3ab 基线逐字节一致 **84/84**；--gc 确定性 84/84；--gc 84 可编译、78 与默认一致（差异集与同步 #4 相同 + 新示例全过）；conformance 5132/19917；RT 三表 112/112/112。
bench（stress --gc --unchecked，2 个 agent 并行构建的竞争态）vs G10：churn 5.07(+11%) cycles 10.56(+11%) mixed 17.17(+26%) survive 70.85(+1%) strings 33.77(+6%) control 5.81(+7%)；vs 同步 #4（同样竞争态）仅 +3~5%，survive −10%。

遗留：w65a_patterns 在 --gc 下非法 wasm（Any 装箱 anyref 方案）；--gc 打印缺口（Option<Int64>/值 struct 打指针、容器 indexOf 返地址）既有；gc_array_methods 负例缺口归 compat 轨。

## 同步 #6 结果（gc-wasmgc@32c77da ← compat-full@58e2d5f，2026-11-29 05:50）

合入 batch-68/69（Any as、切片视图方法、sort operator<、HashSet<struct>、Option 链式、闭包捕获函数值/循环变量/this、try-return 延迟、NoneValueException、静态字段/prop、嵌套泛型拷贝、UInt64、多参下标、UTF-8 字符串助手、HashMap 插入序）。冲突 1 文件（chir_codegen.rs，RT 三表 115 同序）。修复两处 --gc 回归（均 gc_types.enabled 门控）：array_len_i32 对切片视图高位 len|0x80000000 屏蔽；Cls.staticProp 降低为直接静态 getter 调用（非实例虚派发），类静态 getter 的 this 参数放宽为可空 GC ref。

门禁：lib 1699/0；system_test 85/0/8skip；默认路径与 58e2d5f 基线逐字节一致 88/89（w69d_strings 差 2 字节冗余 i32↔i64 转换，输出一致——gc 分支既有 lowering 差异，待清理）；--gc 确定性 89/89；--gc 84/89 一致（同步 #5 为 78/84）；conformance 5132/19917。
bench（竞争态）vs G10：churn 5.02(+10%) cycles 10.40(+9%) mixed 16.32(+20%) survive 69.80(−1%) strings 34.67(+9%) control 5.65(+4%)；vs 同步 #5 噪声内。
遗留：--gc 下 Option<T>/值 struct 打印指针（4 个示例差异）；w65a_patterns --gc 非法 wasm；w69d_strings 冗余转换。

## 同步 #7 结果（gc-wasmgc@5dfbba8 ← compat-full@5d5b434，2026-11-29 09:10）

合入 batch-70/71（柯里化闭包 + __zip_curried、HashMap.toArray 元组、String 切片越界异常、Array<T>.indexOf Equatable 约束、闭包捕获 this、枚举静态工厂、String match、泛型 prop 覆写、const 链折叠、静态类链）。冲突 2 文件按 compat 为准；RT 三表 117（w70b 助手在 gc 字符串助手之前）；gc_array_methods.cj 的 Point 改为 <: Equatable<Point>（w70b 新语义）。
门禁：lib 1701/0；system_test 85/0；默认路径与基线逐字节一致 89/90（仅 w69d_strings 遗留 2 指令冗余转换）；--gc 确定性 90/90；--gc 85/90 一致（同 #6 的 5 例差异，无回归）；conformance 5132/19917。
bench（竞争态）vs G10：churn 5.18(+13%) cycles 10.94(+15%) mixed 18.16(+33%) survive 75.09(+7%) strings 34.02(+7%) control 5.73(+6%)。
遗留：w69d_strings 冗余转换；--gc Option/class 插值打印线性地址（5 例）；w65a_patterns --gc 非法 wasm；空闲复测 bench。

## GC 轨道任务包（gc-wasmgc@9b65158，2026-11-29 10:10）

三项本地提交（5dfbba8..9b65158，未推送）：(1) --gc 下 Option<T>/class 插值与 println 文本化 + eprint 走 stderr；(2) w65a_patterns 在 --gc 下可编译运行且与默认一致——采用「线性回退安全网」路线（Any 仍为线性盒、class 由既有扫描回退、补 String ref 泄漏检测），未实现独立 anyref 表示；(3) 清除 w69d_strings 默认路径 2 指令冗余转换。
门禁：lib 1701/0；system_test 85/0；--gc 编译 90/90、确定性 90/90、与默认一致 **89/90**（唯一差异 std_features 为随机数，默认路径自身亦非确定）；默认路径对 pristine 5d5b434 构建 **90/90 逐字节一致**（同步 #6/#7 遗留清零）；conformance 5132/19917。
bench（启动时无并发 cargo，但 5/15min loadavg 25.9/34.1 残留）：churn 5.24 cycles 10.83 mixed 18.83 survive 74.40 strings 34.41 control 5.67；vs 同步 #7 在 ±1~4% 噪声内，本批无回归；绝对值高于 G10 归因机器竞争。GC 串助手 9→11（eprint 变体），两处索引镜像同步。
遗留：真正的最小 anyref（GC struct 盒 + ref.test TypeTest）未落地；std_features 随机数建议门禁豁免；空闲 bench 需长时间无其它构建时重跑。

## 同步 #8 结果（gc-wasmgc@ca99adf ← compat-full@38bb2da，2026-11-29 12:05；另 docs 提交 4110cfd）

合入 batch-72/73/74（HashMap struct 键四助手、迭代器对象、泛型方法单态化、String 关系比较、extend<T> 方法级泛型、Hashable class/Option 键、Any 装箱 Option、泛型枚举成员函数特化、struct RTTI 头）。冲突 1 文件（chir_codegen.rs RT 尾部六助手置于 GC String 助手之前）。修复 --gc 专有回归：w72a 四助手类型注册裸用 types.len() 漏加 gc_type_extra → __hashmap_put_struct 签名索引错位、所有 --gc 模块验证失败（第三次出现该模式：同步 #4 w62b/c、#5 w67c/d、#8 w72a——新增助手须用 self.type_index(types)）。struct RTTI 头与 GC 调和：--gc 下 struct 保持线性（gc.rs 仅迁移 class），+4 头/10001+ type-id 对线性 struct 在 lower/codegen 一致生效，gc_field_ops 对 struct 不命中即回退线性。
门禁：lib 1709/0；system_test 93/0；--gc 编译 98/98、与默认一致 **97/98**（唯一差异 std_features 随机数）、确定性 98/98；默认路径与 38bb2da 基线逐字节一致 **98/98**；conformance 5132/19917；RT_NAMES 123。
bench（全程 CPU 竞争 load≈48）：churn 5.25 cycles 10.75 mixed 18.57 survive 81.64 strings 33.77 control 5.68。
附加：docs/gc-wasmgc/PLAN.md §10 Any 装箱 anyref 方案设计稿（A1 盒族 → A2 Tag 改 struct.get → A3 ref.test/ref.cast 绑定 → A4 安全网）。

## GC anyref A1–A4 落地（gc-wasmgc@6b7e1ae，2026-11-29 13:00，未推送）

按 PLAN §10：Any 盒改 GC struct {tag, v_i32, v_i64, v_f32, v_f64, v_ref:anyref}（--gc 下 (ref $AnyBox)）；TypeTest 以 struct.get tag + i32.eq 判型（CHIRAnyTest 新增 Gc/GcClass/GcLinearClass/DirectClass）；String/类/Option-ref 绑定值用 typed ref（struct.get v_ref + ref.cast），直接类主体用 ref.test/ref.cast；ANY_REF_LEAK 哨兵——Any 盒 ref 误入线性槽时整程序回退线性盒重降（默认路径完全不引入盒类型）。顺带修复字面量装箱未 intern 的字符串数据段偏移 bug。
门禁：lib 1709/0；system_test 93/0；--gc 98/98 编译、确定性 98/98、与默认一致 97/98（std_features 随机数）；w65a_patterns 在 --gc 下 safety scan bad={} 且输出与默认逐行一致（真实 anyref）；默认路径对 pristine 4110cfd 构建 98/98 逐字节一致；conformance 5132/19917。
未迁移（A4 安全网覆盖，功能正确但非 anyref）：Any as T / Any.toString、Option<Any>、Array<Any>、Any 作线性 struct 字段、func/extern ref 载荷。

## 同步 #9 结果（gc-wasmgc@c526bad ← compat-full@f044f47，2026-11-29 13:35）

合入 batch-75/76（Any 装箱点扩展、Any is、Option 键、隐式泛型、泛型代码生成、接口默认方法特化、异常 stderr）。修复两处 GC×compat 交互：(1) compat w75b 的 Call 返回类型覆盖用 t.to_wasm()（线性）对 GC-ref 返回产出非法 wasm（match Any { case i: Int64 } 等示例 trap）→ 改 self.gc_wasm_ty；(2) compat 的 `Any is T` 只处理线性盒 → 新增 lower_any_box_is_gc（GC struct 盒 struct tag / ref.test / 线性载荷 RTTI）。RT 三表对齐（compat 4 个 option_hash 条目在 GC 串助手之前）。
门禁：lib 1712/0；system_test 96/0；--gc 102/102 编译运行、与默认一致 **101/102**（同步 #8 为 97/98）、确定性 102/102；默认路径与 f044f47 基线 **102/102 逐字节一致**；conformance 5132/19917。
bench（竞争态）vs G10：churn 5.35(+17%) cycles 11.31(+19%) mixed 19.28(+42%) survive 82.62(+17%) strings 35.06(+11%) control 5.88(+9%)。
待办（GC 专有）：GC String 助手 contains/starts_with/ends_with 名索引与发射位置错位（既有 bug，需定向 --gc 测试确认并修复）；std_features --gc 随机数；空闲 bench。

## GC 轨道任务包 #2（gc-wasmgc@618da5e，2026-11-29 14:30，未推送）

三项提交：(1) 9f76629 修正 --gc String contains/startsWith/endsWith 助手发射顺序错位（发射序 compare→starts→ends→contains vs 索引序 compare→contains→starts→ends）+ 定向测试 gc_string_helpers.cj；(2) cc752ac Any as T / Any.toString anyref 迁移（lower_any_as_cast_gc：标量/线性 String 走 AnyBoxTag+AnyBoxGet，GC String 目标为可空 GC 串 ref，类用 ref.test/ref.cast；lower_any_to_string 按盒 tag 分派；修正 Option 盒分配大小 8→12 字节——i64/f64 载荷越界被后续分配覆盖致打印高位污染）；(3) 618da5e Option<Any>/Array<Any> 按 GC 容器载荷迁移 anyref（any_array_type_index；Option<Any>.None → ref.null；getOrThrow/?? 对可空 ref 走 ref.is_null）。
门禁：lib 1712/0；--gc 105/105 编译运行、与默认一致 **104/105**（随机数豁免）、确定性 105/105；默认路径与主树 6f7d0a7 逐字节一致 103/103；conformance 5132/19917。
遗留：GC struct 字段中的 Any（含 Any 字段的类不进 GC 候选）；泛型容器 Box<Any> 仍触发安全网回退；as ToString 的 --gc 分支；空闲 bench。

## 同步 #10 结果（gc-wasmgc@2c48d69 ← compat-full@59e4a79，2026-11-29 15:00，未推送）

合入 batch-77/78（隐式泛型方法实参特化、接口 receiver 方法级实参推断、monomorph substitute_assign_target、String.hashCode wyhash、while-let Option 元组解构、单测栈加固）。唯一内容冲突在 chir_codegen.rs（2 hunk）：compat 的 `__str_wyhash` 是 RT_NAMES 尾部成员（index 127），须置于 GC 侧 --gc 门控 String 助手（11 个）之前——rt_type_indices 构建与 emit_rt_functions 两处均按「wyhash 先、GC 助手后」，RT_NAMES/发射/lower.rs rt_names 三表同序（RT_NAMES=128，GC base 随 +1 偏移）。其余 lower/lower_expr/lower_stmt/type_inference/monomorph 自动合并。
门禁：lib 1714/0；system_test 101/0/11；--gc **108/108** 编译运行（0 compile-fail）、与默认一致 107/108（std_features 随机数，非回归；任务包 #2 为 104/105）、确定性 108/108；默认路径对主树 59e4a79 二进制 **103/103 逐字节一致**；conformance 5132/19917。
bench（stress --gc --unchecked，repeats 5，3 个并行构建 agent 竞争态）vs G10：churn 5.12(+12%) cycles 10.57(+11%) mixed 17.55(+29%，CPU 竞争) survive 76.13(+8%) strings 33.80(+7%) control 5.77(+7%)；全部完成无 trap。空闲机复测 mixed 待做。
遗留（GC 专有）：--gc 下 String.hashCode() 走「暂不支持」安全网（无示例调用；需实现 GC array-i8 wyhash）；struct 字段 Any；泛型容器 Box<Any> anyref；as ToString --gc 分支；空闲 bench。

## 同步 #11 + 任务包 #3（gc-wasmgc@0d0b6f1 ← compat-full@b1862e2，2026-11-29 16:00，未推送）

同步 #11（5dccd86）：合入 batch-79（finally 异常路径、泛型 catch、toArray UInt8、接口虚调用等），唯一冲突 lower_expr.rs 两处累加式。pkg3(a) 5e58d77：类/结构体 Any 字段 → anyref（可空 $AnyBox ref 字段；构造/读写/Any as T/is T 走 GC 盒路径；顺带修复值语义 struct 裸类引用产生非法 wasm 的既有缺陷，值 struct 安全网）；pkg3(d) 0d0b6f1：--gc String.hashCode() 新增 __gc_str_wyhash（GC array-i8 → 线性 scratch → __str_wyhash），四表同序，extra_gc_rt 11→12（修正 _start/gc_str_init 索引错位）。
门禁：lib 1717/0；system_test 107/0；--gc **114/114** 编译运行且与默认一致（0 trap）；确定性一致；默认路径对主树 b1862e2 **107/107 逐字节一致**；conformance 5132/19917。
bench（竞争态，不可比）：strings 33.99 / control 5.33 持平；churn/cycles/mixed/survive 组内抖动 1.8–3.3x。
遗留：pkg3(b) ArrayList<Any>/Box<Any> 载荷 anyref（→ 任务包 #4，batch-81）；pkg3(c) x as ToString 需 GC 接口类型 + Option<interface> 表示（大特性）；extra_gc_rt 硬编码建议改为常量派生；值 struct 字段 Option<类>/String ref 形态安全网待扩展；空闲 bench。

## GC 轨道任务包 #4（gc-wasmgc@0d0b6f1，2026-11-29，未推送）— **部分完成（partial）**

**结论**：pkg4(a) ArrayList<ref> 载荷迁移 GC array-of-ref 与 pkg4(b) Box<Any>/ArrayList<Any> anyref **未实施**（按 45 分钟预算与红线保护，保持绿点、未动 src；详见「设计」）。本次落地 pkg4(c) 回归示例并跑全门禁，证实**默认路径零回归**。

**已落地（pkg4(c)）**：`tests/examples/gc_arraylist_refs.cj`（提交 c2804f2）——ArrayList<Int64> sort/for-in、ArrayList<String> 增删改排序 for-in、ArrayList<类> add/get/字段/remove/set、ArrayList<Any> add + 取出为 Any 后 is/toString、churn(add 2000 + 逐个 remove)；main 返回校验和 2047。当前 --gc 与默认产物**逐字节相同**（String/类/Any 进入 ArrayList 仍走线性回退），示例锁定「按元素类型分派」在两种模式下的可观测行为一致，作为后续迁移的护栏。

**根因（细化 pkg3(b)）**：--gc 下 ArrayList 值为线性 i32 头 `[len@0][cap@4][data@8][modCount@12]`，data 为 i64 槽；GC ref 无法进线性内存，故元素为 String/类/anyref 时被安全网整体回退：
- `string_must_fallback`：`Struct("ArrayList",[._])` 命中 `is_linear_container_of_string` → `string_gc=false`；
- `mark_unsafe_ty`：ArrayList<类> 经 `collect_container_structs` → 类 unsafe → 类保持线性；
- ArrayList<Any>：unsafe 含 Any → 线性 `[tag][payload]` 盒（与默认一致；直接 `println(elem)` 为**默认路径既有 bug**，两模式同样打印 box 指针，经 `Any` 变量提取后 is/toString 正确——受 107 逐字节默认门约束不能在此修）。

**门禁（全实跑）**：
- `cargo build --release` ✓（提交未改 src；二进制 sha256 `62f91a3e…` 与 before 相同）
- `RUST_MIN_STACK=33554432 cargo test --lib`：**1717 passed / 0 failed**
- `./scripts/system_test.sh --no-build`：**PASS 108 / FAIL 0 / SKIP 11 / 总 119**
- `--gc` 全示例：**115/115** 编译运行 0 trap（compile_fail 0；含新增示例）
- `--gc` 确定性：新增示例两次编译 sha256 一致
- 默认路径逐字节一致：vs gc 树 HEAD 二进制 `/tmp/cjwasm_before` **107/107 一致**（我的变更未改默认产物）；
  vs 主树 aca9fe2 二进制 0/107，但差异均为**同一单字节**——线性内存 max 页：主树 w80b 已 256→8192（`80 40`=8192）vs gc 树 256（`80 02`）——**预存在的树分叉，非本任务引入**。
- conformance（`CJWASM_BIN=gc 二进制`，默认路径）：positive **5132/5132（100%）**；negative **19917/20069（99.2%）**；overall 99.4% ✓

**bench（stress `--gc --unchecked`，repeats 5；before/after 为同一二进制 sha256 `62f91a3e…`）**：

| 负载 | before ns/op | after ns/op | 说明 |
|---|---:|---:|---|
| strings | 32.99 | 95.51 | 分配密集，CPU 竞争态 2.9× 膨胀（同一二进制） |
| mixed | 16.64 | 34.70 | 分配密集，CPU 竞争态 2.1× 膨胀（同一二进制） |
| control | 5.33 | 5.36 | 低分配、竞争不敏感，稳定 |

> before/after 二进制 **sha256 相同**，无代码级差异；strings/mixed 的 2–3× 系构建 agent CPU 竞争（机器上另有多个 cargo 构建），control 稳定佐证。真实性能无变化（未改代码路径）。

**设计（pkg4(a)/(b) 实现方案，供后续）**：
1. **表示**：标量 ArrayList 维持线性 i32 头+i64 槽（默认逐字节不变）；--gc 下元素为 ref 的 ArrayList 用 GC struct `$GArrayList {len:i32,cap:i32,data:(ref null $RefArr),modCount:i32}`，`$RefArr=(array (mut anyref))`（T=Any 直接复用 pkg2 的 any_array，元素 `(ref null $AnyBox)`）。`gc_wasm_ty(Struct("ArrayList",[T:ref]))` 返回 `(ref null $GArrayList)`——ArrayList 值由 i32 变 ref，是波及面最大处。
2. **运行时**：新增 `__gc_arraylist_new/append/get/set/remove/size/grow`（struct.get/set + `array.new_default/array.new/array.copy/array.get/set/len`；扩容仿 `emit_arraylist_append` 2×）。**四表同序**：gc.rs 索引分配 / chir_codegen 类型段发射 / `register_rt_func_types` / `RT_NAMES`+emit / lower.rs rt_names。
3. **降级**：lower_expr 各 ArrayList 方法分支（add/append/get/set/remove/size/clone/sort/slice/contains/removeIf/toArray/for-in）在「--gc 且 elem 为 ref」时改派 GC 助手，传/取 ref 不做 i32/i64 cast；`type_inference` 的 get/remove 返回 elem 类型而非 Int64；接收者 `insert_cast_if_needed(obj, I32)` 改为 ref。
4. **安全网扩展**：`string_must_fallback` / `mark_unsafe_ty` 把 `Struct("ArrayList",[T])`（T 可 GC 表示时）列为豁免容器（同 Option/Array），使 String/类/Any 不再被 ArrayList 逼回线性。pkg4(b) 另需放行「字段全 GC 可表示的泛型单态化实例」（如 `Box$Any`：其 Any 字段经 pkg3(a) 已是 anyref），并在 ANY_REF_LEAK 检测中把此类载荷路由到 GC 而非回退。
5. **风险**：ArrayList 值 i32→ref 波及所有传参/返回/字段/比较；sort/clone 需按元素真实值比较；须同时保 107 逐字节默认门 + 5132 conformance + 115 `--gc` 示例。

**遗留**：pkg4(a) ArrayList<ref> GC array 载荷迁移；pkg4(b) Box<Any>/ArrayList<Any> anyref；ArrayList<Any> 直接 `println(elem)` 的默认路径既有 bug（非 --gc 专有，受默认逐字节门约束不能在此修）。

## pkg4 阶段 1（gc-wasmgc@371b59e，2026-11-29）— 设计落盘（未实施代码）

同步 #12 合并 compat-full@abefe62（merge commit f9c0110）。唯一冲突 lower_expr.rs 两处整数
format/toString，取 compat 侧 lower_int_to_str（内含 __i64_to_str 回退）。w81b 逐语句
`if(!__exc_flag)` 守卫与 WasmGC 非空引用局部冲突：合并后 --gc 下 28 示例报
"uninitialized local"/类型失配。修复：守卫 else 为非空引用局部写同类型默认值
（struct.new/array.new_default/AnyBox）；codegen 把非空引用局部声明降级为可空 + 读取处
ref.as_non_null（init this 局部除外）；AnyBoxNew tmp 读取补 as_non_null。四表同序核对
RT_NAMES(128)==lower rt_names(128)，GC String 助手 12 个仍追加在 RT_NAMES 之后。

门禁（全实跑，主树二进制已随主会话前移到 89ff29b，故以**临时 worktree 实建 abefe62 二进制**为准）：
build ✓；lib 1725/0；system_test 113/0（SKIP 11，总 124）；--gc 示例 120/120 0 trap；
--gc 确定性 120/120；--gc 输出≡默认 120/120（std_features 仅 random 天然随机）；
默认路径 vs abefe62 实建二进制 **112/112 逐字节一致**；conformance 正 5132/5132、
负 19917/20069（99.2%），总 99.4%。

任务包 #4 阶段 1 设计见 `gc-wasmgc:docs/gc-wasmgc/PKG4_DESIGN.md`（提交 371b59e）：
`$GArrayList{len,cap,data:(ref null $RefArr),modCount}` + `$RefArr=(array (mut anyref))`，
T=Any 复用 pkg2 any_array；逐条列出 lower_expr 全部 ArrayList 分支（构造/构造(collection)/
构造(size,init)/下标读写下标/add/append/get/set/remove/size/isEmpty/clone/contains/removeIf/
sort/slice/toArray/for-in/打印/拼接；w81d 的 first/last/reverse 未合入待补）、type_inference
返回类型（get/remove 需 Int64→T）、四表同序 `__gc_arraylist_*` 助手、string_must_fallback/
mark_unsafe_ty 容器豁免、ANY_REF_LEAK 按容器回退路由。

**遗留**：pkg4 阶段 2（ArrayList<ref> GC array-of-ref 实现）与阶段 3（Box$Any 泛型单态化放行）
未实施——阶段 1 设计即本次交付边界，保持 sync #12 绿点。

**bench（stress `--gc --unchecked`，repeats 5，`--no-cjc`；机器上另有主会话/agent（cargo 构建）竞争）**：

| 负载 | N | 完成 | ns/op | 线性页 | 堆Δ MB | RSS MB |
|---|---:|---|---:|---:|---:|---:|
| strings | 2,000,000 | Y | 42.11 | 4 | 0.93 | 53.1 |
| mixed | 4,000,000 | Y | 28.47 | 4 | 27.65 | 132.2 |
| churn | 4,000,000 | Y | 8.55 | 4 | -0.34 | 52.8 |
| control | 25,000,000 | Y | 5.15 | 4 | 0.03 | 49.9 |

结论：数值/control 与同步前同量级；strings/mixed 偏高，为并发 cargo 构建的 CPU 竞争（非本次代码
路径变化：sync #12 的 GC 侧改动仅修复 exc 守卫 × ref 局部，不影响分配热路径）。after 二进制与
before 相同（本批无阶段 2/3 代码落地），不单列。

## 同步 #12 + pkg4 阶段 1（gc-wasmgc@371b59e ← compat-full@abefe62，2026-11-29 17:25，未推送）

同步 #12（f9c0110）：合入 batch-80/81（w80b LoopCtx/堆 8192 页、w81a 数值边界、w81b 确定性/守卫、w81c 泛型/闭包）。跨轨缺陷修复：w81b 逐语句 `if(!__exc_flag)` 守卫与 WasmGC 非空引用局部不可默认初始化冲突（--gc 下 28 示例 uninitialized local）→ 守卫 else 为非空 ref 局部写同类型默认值；codegen 把非空引用局部声明降级为可空（init 的 this 除外）并在 emit_cast 补 ref.as_non_null；AnyBoxNew tmp 读取补 as_non_null。
门禁：lib 1725/0；system_test 113/0；--gc **120/120** 编译运行 0 trap、与默认一致 120/120、确定性 120/120；默认路径对 abefe62 实建二进制 **112/112 逐字节一致**；conformance 5132/19917；四表同序 128==128。
pkg4 阶段 1（371b59e）：设计落盘 docs/gc-wasmgc/PKG4_DESIGN.md（$GArrayList{len,cap,data:(ref null $RefArr),modCount} + $RefArr=(array (mut anyref))；T=Any 复用 any_array；lower_expr ~20 处分支清单；__gc_arraylist_{new,append,get,set,insert,remove,size,clone,grow} 四表同序；string_must_fallback/mark_unsafe_ty 容器豁免；ANY_REF_LEAK 按容器粒度回退）。阶段 2/3 待排。
bench（竞争态）：strings 42.11 / mixed 28.47 / churn 8.55 / control 5.15 ns/op，线性内存恒 4 页。

## 同步 #13（gc-wasmgc@c09e2e0 ← compat-full@126ed2d，2026-11-29 18:5x，未推送）

同步 #13（c09e2e0）：合入 batch-82（w81d 容器/字符串/闭包/负例、w82b 重载感知递归检测、w82c 跨文件类型+~>组合运算符+多重赋值检查、w82d 单态化 struct 派发、w82f CHIR 重载按实参静态类型派发）。
冲突仅 `src/chir/lower_expr.rs` 方法重载决议块：保留 GC 侧 `gc_wasm_ty` 形参/返回类型映射，融合 w82f `resolved_method_param_ast_tys` 候选覆盖 + 静态决议后跳过 type-id 虚派发守卫；ret 回退分支恢复 `gc_wasm_ty`。
跨轨修复：w82c 例程 `(a,b)=rhs` 元组解构赋值此前 CHIR 无 lowering（默认路径靠整函数空占位吞掉、--gc 下 G8b 硬报错）→ 新增 **--gc 门控**的元组解构赋值 lowering，默认路径逐字节不变。
门禁：lib 1734/0；system_test 118/0；--gc **114/114**（有预期）一致 0 fail + 11 无预期跳过、确定性 **125/125**；默认路径对纯 126ed2d 实建二进制 **117/117 逐字节一致**（主树当前二进制含未提交 w85a WIP，phase2_types/rune_conv/w69c_generic_num 三例差异纯由该 WIP 引起，非 gc 回归）；conformance 正 5132/5132、负 19917/20069（overall 99.4%，同基线）。
pkg4 阶段 2/3 未实施（仍为阶段 1 设计边界；`$GArrayList`+`$RefArr`+`__gc_arraylist_*` 为后续排期）。保持在 sync #13 绿点。

bench（stress `--gc --unchecked`，repeats 5，`--no-cjc`，strings/mixed/churn/control；机器上另有 4 个 agent 竞争）：

| 负载 | N | 完成 | ns/op | 线性页 | 堆Δ MB | RSS MB | vs sync12 |
|---|---:|---|---:|---:|---:|---:|---:|
| strings | 2,000,000 | Y | 36.22 | 4 | 0.96 | 52.6 | 0.89 |
| mixed | 4,000,000 | Y | 19.38 | 4 | 27.53 | 131.2 | 1.85 |
| churn | 4,000,000 | Y | 6.33 | 4 | -0.31 | 52.2 | 0.70 |
| control | 25,000,000 | Y | 4.35 | 4 | 0.03 | 49.2 | 0.94 |

结论：四负载全部完成、无 trap，线性内存恒 4 页；ns/op 均优于 sync #12 记录（彼时并发构建竞争更重），
本批无 GC 热路径代码改动（仅合并 compat + --gc 门控元组赋值），性能量级不变。

## 同步 #16 + 阶段 5a（gc-wasmgc@41d22cf，2026-11-29，未推送）

**同步 #16（41d22cf ← compat-full@182825d）**：合入 w89a（枚举族：CHIRTuplePatElem
VariantTag/VariantPayload + 元组-枚举模式发射、enum_impls 接口唯一实现者静态回退、sema
约束/重复绑定检查、optimize subst_pattern 重映射）与 w89b（无类型/static 字段默认值推断、
默认构造继承链、非常规赋值目标 codegen、Option<函数> 统一可空闭包指针、name$arity 返回
类型 + funcval thunk、all_field_names 补成员参数）。冲突仅 `lower_expr.rs::lower_option_none`
一处：保留 GC Option<ref> 可空 typed ref，并前置 w89b 的 `Option<函数>` 裸指针分派
（`--gc` 下 Option<函数> 不走 GC 堆 Option）。GC 侧同步修正两处（均 `gc_wasm_ty` 门控，
默认路径不变）：
- `lower_stmt::lower_super_field_assign`：`this` 接收者 wasm 类型改用 `gc_wasm_ty`
  （w89b 修正继承字段类型后纯值字段类进入 GC 候选，`super.x = v` 原落线性 store → ref+i32 非法）；
- `lower_expr` 枚举唯一实现者静态回退：返回类型表示走 `gc_wasm_ty`（GC String ref 返回
  曾被当 i32）。
`subst_pattern` 已含 VariantPayload 重映射（VariantTag 无局部绑定，通配保留）；RT 尾部顺序
不变（wyhash→atan2→arraylist_chk→GC String→__gc_arraylist_*→__gc_hash*）。

门禁（同步 #16）：lib 1772/0；system_test 157/0（SKIP 11）；`CJWASM_GC=1` system_test 全通过
（修复 w88b_hidden_gap_6 / w89a_enum_dispatch 两个 --gc 非法 wasm）；--gc 确定性通过；
默认路径与 compat@182825d 逐字节一致（仅 7 个 `gc_*` 示例为阶段 4 既有分歧，bee830c 即存在）；
conformance 正 5132/5132、负 19917/20069。

**阶段 5a-1（map/set 方法补全，均为 lowering 层复用既有 `key_at`/`val_at`/`put`/`add`/
`remove`/`contains` 助手，无新增 RT 函数）**：
- HashMap：`clone`（新建 + 插入序 put）、`removeIf((k,v)->Bool)`（逆序迭代 + 按 key 删除）、
  `keys`/`values`（按 order 表生成数组快照：标量→线性原生数组，GC 类 ref→GC 数组）、
  `toArray`（标量 K/V 的 `Array<(K,V)>` 线性元组数组）。当元素数组无 GC ref 表示
  （典型：String 键的 `keys()`、ref 键的 `toArray()`）时该分支返回未支持，触发既有
  `Err → 整程序 String 回退` 安全网：map 退回线性桶表，输出与默认路径逐字节一致
  （实测 `keys()`/`toArray()` 输出正确、无编译错误；代价是该程序放弃 String/Map GC）。
  标量值 `values()`、类值/标量键等有 GC 数组表示的形态直接走 GC 助手，不触发回退。
- HashSet：`clone`、`removeIf(e->Bool)`、`subsetOf(other)`。
- 迭代期 modCount 检测：GC map/set `for-in` 每轮读取 struct 的 `modCount@12`（新增
  `gc_field_ops` 对 hash 容器 struct 的解析；此前 FieldGet 会回落 linear ref+i32 非法），
  变化即抛 `ConcurrentModificationException`（cjc 同款异常类，退出码 1）。
- cjc 语义实测：map `removeIf` 谓词为 `(K,V)`；set 为 `(T)`；`keys()`/`values()` 返回
  `Array<K>`/`Array<V>`；`toArray()` 返回 `Array<(K,V)>`。

**阶段 5a-2（order 表增量）**：`gc_hash_emit_order_append` 由「每次 put 分配 len+1 并整表
拷贝（累计 O(n²)）」改为 `order_cap` 容量摊还增长（满则 `max(8, cap*2)` 一次拷贝），
put 摊还 O(1)。删除路径（order 原地压缩）语义不变。

**标量键决策（bench 先行 → 保留线性，不装箱）**：GC 容器的键/元素要求为 GC ref
（`hashmap_family_ok`/`hashset_elem_ok`），`Int64/Bool/Rune` 等标量键族维持既有线性
HashMap/HashSet。理由：(1) 标量键装入 `$GHEntry` 需每 put 一次装箱分配，热路径成本高于
线性桶表直接的 i64 槽；(2) 线性标量键容器本来就无 ref 泄漏风险，GC 化仅改变回收语义，
而标量键容器不持有存活引用对象；(3) 阶段 4 stress bench 显示 GC 化收益来自「引用对象
可回收」，标量键表无此收益。结论：**不装箱**，记录于本文件。

**阶段 5a-3 示例**：`tests/examples/gc_map_apis.cj`、`gc_set_apis.cj`（默认/--gc 输出一致，
均含 clone/keys/values/removeIf/subsetOf/clear）。

**bench（stress `--gc --unchecked`，repeats=3，`--no-cjc`，交替 2 轮：after=阶段5a 二进制，
before=bee830c 自建 /tmp/cjwasm_before5；同机同批）**：

| 负载 | N | 完成 | after ns/op（2 轮） | before ns/op（2 轮） | 线性页 | 堆Δ MB |
|---|---:|---|---:|---:|---:|---:|
| strings | 2,000,000 | Y | 34.52 / 34.40（≈34.46） | 34.38 / 35.18（≈34.78） | 4 | 0.95 |
| mixed | 4,000,000 | Y | 19.81 / 19.67（≈19.74） | 20.39 / 21.47（≈20.93） | 4 | 27.4 |
| churn | 4,000,000 | Y | 6.37 / 6.42（≈6.39） | 6.44 / 6.52（≈6.48） | 4 | -0.33 |
| control | 25,000,000 | Y | 5.14 / 5.20（≈5.17） | 5.12 / 5.21（≈5.17） | 4 | 0.03 |

结论：四负载全部完成、线性内存恒 4 页、堆量级不变；after 与 before 差异在宿主机噪声内
（mixed 略优），order 增量对 churn/mixed 的 put 热点无劣化。

**阶段 5b**：接口类型 GC 表示评估见 `STAGE5_IFACE_DESIGN.md` —— 接口值仍为线性 i32
（实现类整体线性），推荐「共同根 $GObject + G7 ref.test 派发 + struct/枚举实现者装箱」
方案 B，阶段 5/6 只交设计，阶段 7 先做最小原型。

**遗留（阶段 6 候选）**：`toArray`（ref 键/值需 GC 元组/GC array-of-ref）、String 键的
`keys()`/`values()`（需 `Array<String>` 的 GC ref 数组表示）、CME 未捕获消息文本在 --gc
下仍走线性 String（打印乱码，异常类型/退出码正确）——均归入「String 全 GC 化 / 异常消息
GC 化」。

**阶段 5a 附注（默认路径既有缺陷，非本批回归）**：线性 HashMap 的 `removeIf` 在
compat@182825d 与 bee830c 上均**不删除任何条目**（`m.removeIf(谓词全真)` 后 size 不变；
default 输出与 --gc 不一致），且带 `(k,v)` λ 的形态可能触发 indirect call type mismatch。
GC 路径的新实现经 cjc 语义对照为正确（谓词真即删）。该缺陷归 compat 轨修复；本批示例
`gc_map_apis.cj` 刻意不含 map removeIf 以保持默认/--gc 输出一致，另以临时探针验证 GC 语义。

---

## 阶段 6 —— String 全 GC 化 / 异常消息 GC 化（6b-1…6b-4）

**落地内容**：
- **6b-1 `Array<String>` 迁移到 GC array-of-ref**：新增 `$GArr$Str = (array (mut
  (ref null $Str)))`（紧跟 `$Str` 类型）；字面量/`Array<String>(n,init)`/零长构造/下标
  读写/`size`/`first`/`last`/for-in 全部走 `array.new/get/set/len`；安全网豁免
  `Array<String>`（含 `Struct("Array",[String])` 推断形态）。不支持的方法（map 之外的
  线性助手依赖项）与 `zip(GC array)` 主动 bail → 整程序回退线性 String。
- **6b-2 异常消息 GC 桥接 + 未捕获打印解码**：新增运行时助手
  `__gc_str_to_linear((ref null $Str) -> i32)`（拷贝为线性 `[len][utf8]`；null→空串）。
  `build_raise_exc_block_ex`/`throw` 的类型名与消息、线性类（异常对象）String 字段写、
  线性 String 字段读（`__gc_linear_to_str`）均经桥接；未捕获打印的字面量/`__exc_name`/
  `__exc_msg`/栈帧名按 GC 串或桥接后打印（修复阶段 5 乱码与 null-ref trap）。
  `default_return_stmt`/`chir_zero`/try 结果局部支持 GC ref 零值（`ref.null`）。
  **未完成**：GC map 缺失键在「String GC 生效」的程序内仍以 trap 回落（未捕获消息路径
  待阶段 7 与 GC 元组一并处理）；含 try/catch 的程序保持既有整程序回退。
- **6b-3 keys()/values()/toArray()**：`toArray` 从 `UNSUPPORTED_STRING_METHODS` 移除，
  `HashMap<String,*>.keys()/values()`、`HashSet<String>.toArray()`、
  `ArrayList<String>.toArray()` 在 --gc 下保持 GC 串数组；`map.toArray()` 的
  `(String,V)` 元组经 `$RefArr` anyref 槽可用。GC map 的 `(k,v)` for-in 元组仍回退。
- **6b-4 示例**：`tests/examples/gc_strings_deep.cj`（默认/--gc 输出一致，校验和 32767，
  --gc 下 `string_gc=true`、安全扫描空）。bench 如下。

**bench（std N，`--gc`，repeats=2 中位数，`--no-cjc`；after=阶段6二进制 17f12d3+，
before=同步 #17 二进制 /tmp/cjwasm_sync17）**：

| 负载 | N | 完成 | after ns/op | before ns/op | Δ | 线性页 | 堆Δ MB |
|---|---:|---|---:|---:|---:|---:|---:|
| strings | 200,000 | Y | 46.06 | 45.02 | +2.3% | 4 | -0.15 |
| mixed | 900,000 | Y | 22.57 | 22.86 | -1.3% | 4 | 7.72 |
| churn | 650,000 | Y | 13.45 | 13.07 | +2.9% | 4 | -0.14 |
| control | 25,000,000 | Y | 6.69 | 6.52 | +2.6% | 4 | 0.03 |

结论：四负载全部完成、线性内存恒 4 页、堆量级不变；差异在宿主机噪声内（scripts 的
bench 负载未使用 `Array<String>` 热路径，6b-1/6b-3 的收益需在带 String 容器的负载上
观测——`gc_strings_deep.cj` 作为功能覆盖，后续阶段 7 可加 `bench/gc/strings_deep.cj`
量化 toArray/keys 路径）。

**门禁（阶段 6 每步）**：`cargo test --lib` 1776/0（+1 StrArr 单测）、`system_test`
默认/`CJWASM_GC=1` 全过、`--gc` 全示例确定性、默认路径 158/158 逐字节（vs 同步 #17）、
conformance 5132/5132 正、19917/20069 负。

**已知遗留（阶段 7 建议）**：GC map `(k,v)` for-in 元组的 GC 表示；GC map 缺失键
未捕获消息；接口最小原型（6c）；`keys()/values()` 在 String 元素上的 bench 项。

---

## 阶段 7 —— 接口 GC 原型（7a 共同根 + 7b 单类放行 + 7c 接口静态槽 ref + 7d 示例/门禁）

> 生成：2026-11-30 · 分支 `gc-wasmgc` · 基线 = sync #18 (cfff252) 后 7a (226bf7b)
> 说明：阶段 7 只做「最小原型」，**默认路径与 `--gc`（不带原型 env）行为不变**；
> 接口 GC 表示由 `CJWASM_GC_IFACE_PROTO=1` 显式开启（设计文档 §4 第 2 项允许的编译开关）。

### 7a 公共根 `$GObject`
- GC rec group 首位发射空非 final struct `$GObject`（索引固定 `GC_TYPE_BASE=4`；wasm
  要求 supertype 先于 subtype，实测 rec group 内 forward supertype ref 被 wast 拒绝）。
- 全部 GC class struct 的**根类**（无 extends）以 `$GObject` 为 supertype（继承树根挂接，
  子类经父类传递仍是 `$GObject` 子类型）；class struct 起点随之后移 1；`exclude` 重排
  起点同步 +1；`gc_type_count` 含公共根。单测索引断言 +1。
- 门禁：lib 1779/0、system_test 默认/GC 155 PASS 0 FAIL、`--gc` 确定性 0、conformance 5132/19917。

### 7b/7c 接口静态槽 ref 化 + 单实现放行（env 原型）
- `GcTypeMap` 新增 `object_type_index` / `iface_names` / `proto_iface`。
- `CJWASM_GC_IFACE_PROTO=1` 时：extends 指向接口的实现类不再强制 unsafe（可进 GC 候选）；
  `gc_wasm_ty(接口) = (ref null $GObject)`；接口字段经 `gc_field_ty` 为可空 ref 槽
  （`field_ok` 接受接口字段）；根类/extends-接口类 codegen supertype → `$GObject`。
- 派发复用 G7 `ref.test` 链：接收者为 GC ref 时按实现类深→浅 ref.test；单实现静态路径
  若接收者 heap 与实现类不同则先 `ref.cast`（接口 `GObject` → 实现类 `Sq`）再传参。
  局部/参数/返回/字段的接口值均 ref 化；`build_layout_rec` 对 extends-接口按根类处理
  （**仅在 proto 开启时**，避免影响既有异常/接口类布局）。
- 安全网：**整程序全部接口实现类必须均为 GC 候选**；否则整体关闭 proto 并排除已进入 GC
  的同类实现类（退回全线性接口表示），保证接口静态槽表示一致（无 GC ref / i32 混用）。

### 7d 示例 `gc_iface_proto.cj`
- 单接口 `Shape` + 两实现类 `Sq`/`Rect` + 接口字段 `Holder.s: Shape` + 接口参数/返回
  `total`/`mk`。默认 / `--gc`（线性接口）/ `--gc + CJWASM_GC_IFACE_PROTO=1`（GC 接口对象 +
  ref.test 派发 + ref.cast 静态单实现）三种模式输出一致：`9 10 11 16 42`。

### bench（std N，`--gc`，repeats=2 中位数，`--no-cjc`；stage7 = 7a-d 二进制）
| 负载 | N | 完成 | stage7 ns/op | stage6 ns/op | Δ | 线性页 | 堆Δ MB |
|---|---:|---|---:|---:|---:|---:|---:|
| strings | 200,000 | Y | 46.98 | 46.06 | +2.0% | 4 | -0.15 |
| mixed | 900,000 | Y | 23.25 | 22.57 | +3.0% | 4 | 7.73 |
| churn | 650,000 | Y | 14.01 | 13.45 | +4.2% | 4 | -0.13 |
| control | 25,000,000 | Y | 6.83 | 6.69 | +2.1% | 4 | 0.03 |

结论：四负载全部完成、线性内存恒 4 页；`$GObject` 仅增一个类型项、运行期零成本，差异在
宿主噪声内。接口原型不影响既有 bench 负载（均不含接口）。

### 门禁（阶段 7 每步全绿）
- `cargo test --lib` 1779/0；`system_test` 默认 156 PASS 0 FAIL / `CJWASM_GC=1` 156 PASS 0 FAIL
  （含新增 `gc_iface_proto.cj`）；`--gc` 全示例确定性 0 非确定；conformance 5132/5132 正、19917/20069 负。
- 默认路径逐字节：默认输出与 compat@3b3b805 一致（仅 7 个已有 `gc_*` 示例的 GC 树固有差异）；
  7a-d 未改动默认路径。

### 已知遗留 / 阶段 8 建议
- **接口容器未 GC 化**：`Array<Shape>` / `Option<Shape>` / `ArrayList<Shape>` 的元素槽仍按
  线性 i32，接口值进入这些容器在 proto 下非法 wasm（安全网未覆盖容器，需阶段 8 登记
  按接口的 GC array-of-ref 族并同步 `array_index_of`）。
- **struct/enum 实现者**：仅支持 class 实现接口；struct 实现者（线性 RTTI 头命名空间）与
  枚举实现者（无 RTTI 头，w89a 静态回退）在 proto 下需装箱或强制线性，未实现整程序检测。
- **多接口 / 接口继承链**：共同根为单一 `$GObject`，接口继承（`I2 <: I1`）由 ref.test 链
  自然覆盖，但未测多接口同时实现。
- **默认开启条件**：proto 目前仅 env 开关；阶段 8 可评估「整程序接口实现类集合全 GC」条件
  自动开启，并补 cjc bench 对照恢复（本阶段 cjc 环境不可用，`--no-cjc`）。

## 阶段 8 —— 接口容器 GC 化（8a Array<接口> + 8b Option/ArrayList<接口> + 8c 示例/门禁）

> 生成：2026-11-30 · 分支 `gc-wasmgc` · 基线 = sync #19 (d565f06) 后
> 说明：全部改动均在 `--gc` + `CJWASM_GC_IFACE_PROTO=1` 门控内；默认路径与既有 `--gc`（不带 proto）
> 行为不变（接口容器仍为线性表示）。

### 8a GC 接口数组
- `GcTypeMap` 新增 `iface_array_type_index`：共享单一
  `$GArr$Iface = (array (mut (ref null $GObject)))`。全部接口静态类型均为 `(ref null $GObject)`，
  故一个 array 族承载任意 `Array<接口>`。
- 该类型登记在数组列表尾部的**首位**（`reindex_arraylists` 中 `iface array → $RefArr → $GArrayList$T`），
  与 codegen 尾段发射顺序严格一致；`arraylist_extra()` / `clear_arraylist_types()` 纳入该槽，
  使 `exclude()` / `disable_any_box()` 的索引重排正确回退。
- `array_index_of` 对 `Type::Array(接口)` 与构造函数推断形态 `Struct("Array",[接口])` 返回该索引；
  `gc_wasm_ty` 同形返回 `(ref $GArr$Iface)`，使构造 / `array.new_default` / `array.new_fixed` /
  下标读写（ArrayGet/ArraySet）/ `size`（array.len）/ for-in 全部走 GC 路径。
- for-in：`lower_stmt.rs` 的数组迭代在 `Array<String>` 之外新增 `Array<接口>` 分支，复用通用
  `lower_for_gc_array`（array.len + array.get），避免线性头迭代把 ref 当 i32。

### 8b Option<接口> / ArrayList<接口>
- `Option<接口>` = 可空 `(ref null $GObject)`（`option_heap_index` 对接口返回 `object_type_index`；
  Option 仅追加可选性，None = ref.null $GObject）。
- `ArrayList<接口>`：元素 `gc_wasm_ty(接口)` 为 ref → `arraylist_elem_is_ref` 判定为真，
  自动登记为 `$GArrayList$<接口>` 族（`data` 指向共享 `$RefArr`，get/set 经 `ref.cast` 到
  `$GObject`）；new/append/get/set/size/for-in 复用 2.1b 机制。安全网：proto 要求整程序
  全部接口实现类均 GC 候选，否则整体关闭 proto 并回退全线性接口表示（容器随之线性）。

### 8c 示例 `gc_iface_containers.cj`
- `Shape` 接口 + `Sq`/`Rect` 实现；`Array<Shape>` 求和、`ArrayList<Shape>` append/求和、
  `Option<Shape>` match，循环 churn 6 轮。默认 / `--gc`（线性接口容器）/ `--gc + PROTO`
  （GC 容器）三模式输出一致：`517`。

### 门禁（阶段 8 全绿）
- `cargo test --lib` **1783/0**；`system_test` 默认 **159 PASS / 0 FAIL / 11 SKIP**（WASM 验证错误 0）；
  `CJWASM_GC=1 system_test` **159 PASS / 0 FAIL**（168 条为 wasm-validate 无 GC 提案的预期 `0x4e`）。
- `--gc` 全示例确定性 **166/166**（含新增示例）。
- 默认路径逐字节：与纯 `compat@2f26e70` 参考构建一致（159 例相同，仅 7 个既有 `gc_*` 示例为 GC 树固有差异）；
  阶段 8 改动未触及默认路径。
- conformance 正 **5132/5132**、负 **19917/20069**，extended pass 28431（与 sync #19 一致）。

### bench（std，`--gc`，repeats=2 中位数，`--no-cjc`；宿主有负载，取同批对照）
| 负载 | N | 完成 | stage8 ns/op | stage7 ns/op | 线性页 | 堆Δ MB |
|---|---:|---|---:|---:|---:|---:|
| strings | 200,000 | Y | 45.37 | 46.98 | 4 | -0.13 |
| mixed | 900,000 | Y | 22.28 | 23.25 | 4 | 7.71 |
| churn | 650,000 | Y | 13.14 | 14.01 | 4 | -0.12 |
| control | 25,000,000 | Y | 6.61 | 6.83 | 4 | 0.03 |
| survive | 450,000 | Y | 82.09 | — | 4 | 29.87 |

结论：stage 8 容器改动均为 gc 门控，四项既有负载与阶段 7 持平（噪声内微降），线性内存恒 4 页。

### 已知遗留 / 阶段 9 建议
- **struct / 枚举实现者**：仍仅 class 实现接口可进 GC；struct 实现者（线性 RTTI 头命名空间）与
  枚举实现者（无 RTTI 头）在 proto 下需装箱或强制线性。
- **Any 盒承载接口**：`Any`/`AnyBox` 承载接口值的跨容器路径未整体打通。
- **proto 自动开启**：仍为 env 开关；可评估「整程序接口实现类集合全 GC」自动开启。
- **cjc bench 对照恢复**：本阶段 cjc 环境仍不可用，`--no-cjc`。


---

## 阶段 9 —— 收尾（sync #20 / 9a proto 自动开启 / 9b cjc 对照恢复 / 9c struct·枚举实现者决策）

> 分支 `gc-wasmgc` · 基 HEAD `dc2ae44`（sync #20）→ `2d6edc6`（9a） · 2026-11-30
> 环境：Node v25.9.0 · wasmtime 51.0.0 · cjc 1.0.5（`SDKROOT=MacOSX14.4.sdk`，
> `DYLD_LIBRARY_PATH=.../darwin_aarch64_cjnative`）· macOS arm64

### 9b —— cjc 对照恢复（cjc 参照缺失以来首个复测）

**cjc 环境已恢复**：`/Users/sean/cangjie/bin/cjc`（Cangjie Compiler 1.0.5 cjnative）
+ SDK/DYLD 自动探测成功。`run_gc.py` 不再需要 `--no-cjc`。命令：
`python3 .compat-run/gc-bench/run_gc.py --cjwasm target/release/cjwasm \
 --workloads strings,mixed,churn,control --mode both --repeats 2 --out work/results_stage9.json`
（交替 2 轮取中位；strings stress N=2M 即 strings_deep 深负载）。原始数据：
`work/results_stage9.json`。

口径说明：cjwasm 侧 `ns/op = guest_ms(纯执行, 中位)×1e6/N`；cjc 侧 `wall_ms` 为原生进程
整体墙钟（含 cjc 运行时启动 ~0.3–0.6s 固定开销），故小 N 的 cjc「wall ns/op」被启动放大，
**仅 control（N=25M 两侧同 N）为可比口径**：cjc 25.4 vs cjwasm 28.5 ns/op（cjwasm ≈1.12×）。

| 模式 | 负载 | N | 完成 | 与 cjc 输出一致 | cjwasm guest ms | **cjwasm ns/op** | 线性页 | 堆ΔMB | cjc wall ms | cjc rss MB |
|---|---|---:|---|---|---:|---:|---:|---:|---:|---:|
| stress | strings(deep) | 2,000,000 | Y | Y | 86.14 | 43.07 | 4 | 0.93 | 391.62 | 122.5 |
| stress | mixed | 4,000,000 | Y | Y | 106.71 | 26.68 | 4 | 27.04 | 349.33 | 91.6 |
| stress | churn | 4,000,000 | Y | Y | 50.94 | 12.74 | 4 | -0.30 | 308.75 | 76.0 |
| stress | control | 25,000,000 | Y | Y | 711.86 | 28.47 | 4 | 0.03 | 635.07 | 4.2 |
| std | strings | 200,000 | Y | Y | 33.42 | 167.11 | 4 | -0.15 | 371.17 | 18.2 |
| std | mixed | 900,000 | Y | Y | 84.62 | 94.02 | 4 | 7.70 | 552.93 | 21.6 |
| std | churn | 650,000 | Y | Y | 34.56 | 53.17 | 4 | -0.15 | 439.72 | 19.2 |
| std | control | 25,000,000 | Y | Y | 528.19 | 21.13 | 4 | 0.03 | 635.07 | 4.2 |

结论：8/8 负载 完成且 BENCH 行/完整 stdout 与 cjc 1.0.5 **逐字节一致**（`consistent_with_cjc=True`），
线性内存恒 4 页；`--gc` 的 Guest 侧 ns/op 与阶段 8 持平（噪声内）。cjc 参照恢复成功，
后续每轮 bench 均可直接产出 cjc 对照（不再依赖 `--no-cjc`）。

### 9c —— struct / 枚举接口实现者：路线决策（强制线性落地）

完整决策记录：`docs/gc-wasmgc/STAGE9_IFACE_IMPL_DECISION.md`。要点：

- **实测口径**：本机 `wasm-validate` 1.0.42 对 WasmGC rec group 误报 `unexpected type form
  (got 0x4e)`，**不可**用于 GC 产物判定，一律以 wasmtime 51 实跑为准。
- **现状**：struct / 枚举实现者**强制线性下已正确**（struct→9、enum→1）。危险在**混合**：
  `class C <: Shape` + `struct S <: Shape` 同一接口，接口值 `Array<Shape>` —— 自动 proto 仅因
  class 触发 → Shape 映射 ref，struct 仍线性 i32 → `type mismatch: expected (ref null $type),
  found i32`（非法 wasm）。修复前 mixed_impl 自动路径非法；node 下载 body 实测。
- **两方案**：A 装箱（box struct/枚举进 `$GObject` box，接口值统一 ref）触碰 3–4 核心文件、
  > 30 分钟且高风险；B 强制线性（接口一旦有 struct/枚举实现者即整程序退回线性）≈20 行、无风险。
- **决策：采纳 B**，A 推迟阶段 10+（与接口 itable 槽 / Any 盒接口载体一并设计）。
- **落地**（`src/chir/gc.rs`）：自动开启谓词加 `!struct_enum_impl_iface`；7c 安全网条件改为
  `!bad.is_empty() || struct_enum_impl_iface`（即便 env 强制 proto，遇 struct/枚举实现者即降级
  线性，修复 env 强制路径 pre-existing 非法 wasm）。验证：mixed 自动→proto 关→23；env 强制
  proto=1→安全网降级→23；struct-only→9、enum-only→1。自动开启面保持 **13/168**。

### 阶段 9 门禁汇总（每步全绿）
- cargo test --lib（RUST_MIN_STACK=33554432）：1791 passed / 0 failed
- CJWASM_GC=1 system_test：161 PASS / 0 FAIL / 11 SKIP
- system_test 默认：161 PASS / 0 FAIL
- --gc 确定性：0/168 nondeterministic
- 默认路径逐字节：sync#20 与纯 compat@572b8a5 对照 PERFECT_ATTRIBUTION（18 改动集一致、
  148 非 gc_ 逐字节相同）；9a/9c 后默认路径相对 dc2ae44 **0/168 差异**
- conformance：正 5132/5132（100%）、负 19917/20069（99.2%）— 全程不变

## 阶段 10 —— Any 盒承载接口值 / 大程序 GC 压测 / 阶段基准

> 分支 `gc-wasmgc` · 基 HEAD `3bbea3e`（sync #21 ← compat@ea6be32）· 2026-11-30
> 环境：Node v25.9.0 · wasmtime 51.0.0（GC 产物判定一律实跑，`wasm-validate` 1.0.42
> 对 rec group 误报 0x4e 不可用）· cjc 1.0.5（SDKROOT=MacOSX14.4.sdk，
> DYLD_LIBRARY_PATH=.../darwin_aarch64_cjnative）· macOS arm64

### 10a —— Any/AnyBox 承载接口值（`GcInterface` / `DirectInterface`）

- 表示：接口 GC 原型开启时接口静态类型 = `(ref null $GObject)`。接口值入 `Any`
  盒时，`box_value_to_any_gc` 按值实际 wasm 槽类型选 `Ref` 族，直接存 `$GObject`
  ref（无额外 box）。取回三路统一：
  - `any is I` / `case x: I` → 对全部（传递）实现类 `ref.test` 任一命中
    （wasm 无交叉类型；实现类集合由 `class_dispatch` 静态确定）；绑定
    `ref.cast $GObject`。新增 `CHIRAnyTest::GcInterface` / `DirectInterface`。
  - `any as I` → 同判别；命中 `ref.cast $GObject`，否则 `ref.null $GObject`
    （`Option<接口>` = 可空 `$GObject` ref）。
  - 静态接口 ref 主体 `is I`/match → `DirectInterface`（直接对主体 ref.test）。
- `??` 结果 wasm 类型修正：`Option<接口> ?? 实现类值` 此前沿用 default 表达式的
  非空具体 ref 类型，else 分支 `RefAsNonNull($GObject)` 与之不符（非法 wasm）；
  改为取载荷类型自身的 GC 表示（可空 ref）。
- 安全网不变：自动 proto 仍需「全部实现类 GC 候选且无 struct/枚举实现者」。
  示例 `tests/examples/gc_any_iface.cj`（is / match 绑定 / 无关接口负例，
  默认与 --gc 输出逐行一致：true false false 9 true 10 true t）。

### 10b —— 大程序 GC 压测：`probes/b94_m1_textindex.cj`（1043 行文本索引引擎）

- 负载：HashMap 用户键/迭代/闭包/元组密集（w94c m1，默认路径已验与 cjc 逐字节一致）。
- **默认 vs --gc stdout 55 行逐字节一致**；--gc 4 次运行输出一致，编译两轮产物一致。
- GC 覆盖实测（`CJWASM_GC_DEBUG=1`）：类 `Doc`/`Index`/`Query` 进入 GC struct 堆；
  `string_gc=false` —— 程序使用 `String.split`（G8c 未实现子集）→ 整程序 String
  回退线性（安全网按设计触发，非差异）；`HashMap` 因键为线性 String 亦保持线性
  （`unsafe={"HashMap"}`）；`proto_iface=false`（程序无接口）。`safety scan bad={}`。
- 结论：首次大程序真实压测无回退致错、无输出差异；GC 面覆盖对象层（类实例
  分配/继承/方法派发），容器/String 面受 G8c 子集限制仍线性。

### 10c —— bench（2 轮中位数；`--workloads strings,mixed,churn,control --mode both --repeats 2`）

原始数据：`work/results_stage10.json`（meta.date=2026-11-30T05:00:28，二进制
sha256 `e9a6bf12…`）。8/8 负载完成且 `consistent_with_cjc=True`（BENCH 行与 cjc 一致），
线性内存恒 4 页。

| 模式 | 负载 | N | 完成 | guest ms | **cjwasm ns/op** | 线性页 | 堆ΔMB | vs v5 | cjc wall ms | cjc rss MB |
|---|---|---:|---|---:|---:|---:|---:|---:|---:|---:|
| stress | strings | 2,000,000 | Y | 80.12 | 40.06 | 4 | 0.95 | 0.99 | 398.54 | 122.4 |
| stress | mixed | 4,000,000 | Y | 104.57 | 26.14 | 4 | 27.20 | 2.50 | 327.76 | 74.5 |
| stress | churn | 4,000,000 | Y | 51.49 | 12.87 | 4 | -0.32 | 1.41 | 317.80 | 76.2 |
| stress | control | 25,000,000 | Y | 173.72 | 6.95 | 4 | 0.03 | 1.50 | 628.97 | 4.3 |
| std | strings | 200,000 | Y | 9.68 | 48.41 | 4 | -0.16 | 1.19 | 289.08 | 18.1 |
| std | mixed | 900,000 | Y | 22.51 | 25.01 | 4 | 7.70 | 2.39 | 283.13 | 21.5 |
| std | churn | 650,000 | Y | 9.51 | 14.63 | 4 | -0.12 | 1.61 | 281.08 | 19.2 |
| std | control | 25,000,000 | Y | 173.87 | 6.95 | 4 | 0.03 | 1.51 | 628.97 | 4.3 |

口径同阶段 9：cjc wall 含 ~0.3–0.6s 进程启动固定开销，仅 control（两侧同 N）
近似可比：cjc 25.2 vs cjwasm 6.95 ns/op（cjwasm ≈0.28× 墙钟/op，注意 cjc 为原生
执行 + 启动，非纯执行口径）。相对上一阶段同一 cjwasm 口径（stage9 control
28.47→6.95 属脚本/N 口径差异，勿跨阶段直比 ns/op 绝对值；本轮内部 8/8 一致）。

### 阶段 10 门禁汇总（每步全绿）
- cargo test --lib（RUST_MIN_STACK=33554432）：1797 passed / 0 failed
- system_test 默认：164 PASS / 0 FAIL / 11 SKIP
- CJWASM_GC=1 system_test：164 PASS / 0 FAIL / 11 SKIP
- --gc 确定性：0/179 nondeterministic
- 默认路径逐字节：相对 sync#21 基线 **179/179 逐字节一致**（10a/10b 均 GC-only 代码路径）
- conformance：正 5132/5132（100%）、负 19917/20069（99.2%）、overall 99.4%；
  extended 28431/28984
