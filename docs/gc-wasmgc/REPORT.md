# CJWasm WasmGC 轨道总结报告（G1–G9）

> 分支：`gc-wasmgc` · 基线 `compat-full` · 最终 commit `67f6fd4` + G9 性能补丁
> 数据来源：`.compat-run/gc-bench/GC_BASELINE.md`、本仓库 `git log`、`work/results_gc_g9.json`
> 读者：项目所有者。本报告不编造数据；所有 ns/op、页数、堆差均可由 §7 的命令复现。

---

## 1. 目标与路线决策

### 1.1 问题

默认 CHIR 后端把一切对象（类、结构体、字符串、集合）分配到**线性内存 bump 分配器**
（`src/memory.rs::emit_alloc_func`），上限 256 页 = 16MB，**没有回收**。一次性
`wasmtime run --invoke main` 的测试/示例能跑完，但任何“分配即弃”的长循环都会把
16MB 用尽后 trap：

| 负载 | 线性基线 trap 点 |
|---|---|
| churn（短命类对象） | ~600,000 次 |
| cycles（环形引用） | ~100,000 次 |
| mixed（类 + Array） | ~500,000 次 |
| survive（大保留集） | 构造期即触顶 |
| strings（字符串拼接） | ~200,000 次 |

### 1.2 三条候选路线（见 `.compat-run/gc-research.md` §4–5）

- **路线 A：现状加固 + 一次运行即弃**。成本最低，但不解决长运行。
- **路线 B：自研线性内存 tracing GC**（影子栈 + 标记清扫）。需自建根栈、对象类型
  描述符、写屏障、free-list 与块合并；wasm locals 对宿主不可见，根扫描要从头造。
  估算 1,500–3,000 行、2–4 周，且与路线 C 的对象模型改造重复。
- **路线 C：WasmGC 结构化对象**。用 `struct/array` GC 类型替换对象，可达性与环回收
  交给宿主（wasmtime 51 / Node V8）。`wasm-encoder 0.220.1` 与 `wasmtime 51` 已实测
  完整支持（PLAN §7 spike）。

### 1.3 决策：路线 C（混合堆）

采用**WasmGC 增量实施**：类/结构体/Option/Array/String（核心子集）迁移为 GC 类型，
集合（ArrayList/HashMap/HashSet）与 WASI 输出缓冲暂留线性内存，形成**混合堆**。
理由：

1. 目标宿主是 wasmtime（GC 完整支持），B 的根扫描/写屏障/环回收在 C 里由宿主免费提供；
2. C 的增量性允许按负载逐个里程碑交付（M1→M4），每个里程碑都有 bench 验收；
3. B 即使先做完，做 C 时对象模型仍要替换，投入基本作废。

**红线**：GC 路径只由 `--gc`（环境变量 `CJWASM_GC=1`）启用；默认路径输出必须与
`compat-full` **逐字节一致**；`third_party/` 禁止修改。

---

## 2. 里程碑表

每个里程碑对应一个 commit，下表 ns/op 为 `run_gc.py` stress 口径的 5 次中位；
“线性基线”列同时给出该负载在线性路径下的 trap 点。

| 里程碑 | commit | 负载 / N | 完成 | GC ns/op | 线性页 | 堆Δ MB | 线性基线（trap 点） |
|---|---|---|---|---:|---:|---:|---|
| **M1** | `5d9fe03` (G1) | churn / 4M | Y | **4.09** | 4 | 1.21 | 9.78（trap@600K） |
| **M2** | `bed9cfd` (G3) | cycles / 1M | Y | **8.36** | 4 | 0.14 | 43.42（trap@100K） |
| **M3** | `bed9cfd` (G4) | mixed / 4M | Y | **14.65** | 4 | 25.47 | 11.72（trap@500K） |
| **M3** | `bed9cfd` (G4) | survive / 1M | Y | **61.48** | 4 | 52.48 | 20.20（构造期 trap） |
| **M3 优化** | `b7c99f6`+`74b20b4` (G5) | churn/cycles/mixed/survive | Y | 3.92 / 7.95 / 13.83 / 54.71 | 4 | 有界 | 同上 |
| **M4** | `836ad4d` (G8) | strings / 2M | Y | **64.27** | 4 | 1.06 | trap@200K（线性 + 旧 --gc） |
| **M4 收口** | `ece222c`+`67f6fd4` (G8b/G8c) | strings / 2M | Y | 59.6 | 4 | 1.04 | 同上 |
| **G9 性能** | 本次补丁 | strings / 2M | Y | **31.76** | 4 | 0.97 | 同上 |

补充锚点：

- **M1 有界性**：churn 8M 次仍完成，堆Δ 1.41MB（4M 为 1.21MB）——堆不随分配总量线性增长。
- **M2 有界性**：cycles 8M 堆Δ 为负（≤1M 基线），环被宿主回收。
- **M3 保留集**：survive 500K→1M 堆Δ 24.5→55MB，随**活集**线性而**不随分配量**增长，
  这正是“存活对象必须占内存”的正确表现；线性基线在构造期就 trap。
- **control 红线**：25M 次标量循环全程 ~4.6–4.9 ns/op，与线性基线持平（GC 不影响纯标量路径）。

---

## 3. 测量口径（v5 统一口径）

后续所有数字都用同一脚本、同一机器、同批对照，避免跨批比较。口径细节：

1. **计算时间**：`guest_ms` = Node host 内 `main()` 前后 `process.hrtime` 的纯执行时间中位，
   **不含** wasm 编译/实例化、不含 Node 启动。`ns/op = guest_ms × 1e6 / N`。
2. **trap 行的 ns/op 不是吞吐**：它是“到 trap 为止的时间 / N”，只用于记录 trap 点，
   不能与完成行比较（GC_BASELINE §2 已明确）。
3. **内存两组互不混用**：
   - `pages / mem_mb`：guest **线性内存**页数（WasmGC 对象不在这里）；
   - `heap_delta_mb`：V8 `used_heap_size` 前后差（WasmGC 对象的观测通道）；
   - `node_rss_mb`：宿主进程峰值含 Node/V8 自身 ~48MB 基线，小负载时由宿主主导，仅作辅证。
4. **“宿主 GC 堆有界”用 N 翻倍对照**：pages/堆差/RSS 不随 N 线性增长即判有界。
5. **survive 的“宿主保留集成本”**：G5a 已定位 survive 的慢点不是分配、不是写屏障、
   不是 λ 调用，而是 V8 对**存活新对象**的晋升/扫描成本（≈30 ns/对象@1M，随活集
   超线性）。故 M3 对 survive 的判据维持“完成 + 堆有界”，不追求吞吐。
6. **cjc 参考的陷阱**：cjc 侧 `cjHeapSize` 有 4MB 下限，N 取得大时 cjc 也不是“无限堆”；
   cjc 只用于判定“完成/与 cjc 一致”，不参与 ns/op 对比。
7. **负载噪声**：本机为共享开发机，多次出现 5/15 分钟 loadavg 40+（其他任务并行）。
   G9 收尾批次 loadavg 1 分钟 5.36、5 分钟 42.88、15 分钟 52.57，survive/mixed 的
   绝对值随宿主负载在 54.5–67.6 / 12.6–17.1 ns/op 间波动；**同批内的相对变化**才是信号。

---

## 4. 对象模型覆盖清单与边界

### 4.1 已迁移（`--gc` 下为 wasm GC 类型）

| 构造 | 表示 | 阶段 |
|---|---|---|
| 叶子类（无继承/无接口） | GC `struct $C`，变量/参数/返回/`this` = `(ref $C)` | G1 |
| 类继承树 | struct subtyping：父字段展平在前，offset 0 保留 `i32` vtable 槽；子类 ref 可作父类 ref | G5 |
| 虚方法/多态派发 | 接收者为 GC ref 时按具体类**最深优先**的 `ref.test` if-链分派；线性路径不变 | G7 |
| `Option<类>` | **可空 typed ref**：`Some(x)=x`、`None=ref.null`（不装箱） | G3 |
| `Array<类>` | wasm `array (mut (ref null $T))`，含 `Array(n, λ/repeat)` 单指令 `array.new` | G4/G5 |
| `String`（核心子集） | `(ref null $Str)`，`$Str=(array (mut i8))`；字面量/concat/size/println/插值/==/compare/contains/startsWith/endsWith | G8 |
| `is` / `as` | `ref.test` / `ref.test+ref.cast`，失败 → `None` | G7 |
| 字符串字面量 | 模块级 `(ref null $Str)` 全局 + start 段一次性 `array.new_data` | G9 |

### 4.2 明确边界（保持线性 `i32`，不迁移）

- **接口类型变量/参数/字段/数组元素**：仍为线性 i32（方案 b，见 §6.1）。
  `implements` 非空的类及其整棵继承树整体排除在 GC 候选集外。
- **被闭包捕获 / 被 `throw` 的类**：保持线性（捕获值经 `__env` 线性 ABI；
  异常对象经模块级线性槽 `__exc_val` 传递，GC ref 不能写入线性槽）。
- **非核心 String 方法**：`indexOf/replace/split/toArray/pad/ascii*/byteAt/lines`
  等仍走线性助手；出现即整程序回退线性 String（与默认路径逐字节一致）。
- **`ArrayList` / `HashMap` / `HashSet`**：线性内存助手，未迁移。
- **泛型单态化类（名含 `$`）**：不迁移（字段/方法布局与特化路径耦合，迁移会产生非法 wasm）。
- **`AtomicInt64/Bool`、`Mutex/ReentrantMutex`、`Range`、元组**：保持线性。

### 4.3 安全网（混合堆边界）

- **R2 红线**：ref 绝不写入线性内存。CHIR 线性容器扫描命中某类时，
  `GcTypeMap::exclude` 连带移除其全部子类并**紧凑重排**类型索引。
- **String 安全网**：String 出现在 class/struct 字段、enum 载荷、线性容器时，
  整程序 String 回退线性（与类安全网同构）。
- **推断类型**：`HashMap<K,V>()` / `HashSet<T>()` / `ArrayList<T>()` / `Array<T>()` /
  `Some(x)` / 数组字面量 / if-match 结果等无注解容器也可被安全网捕获。
- **代码生成门控**：GC 段（类型段 rec group、String 助手、start 段、字面量全局）
  全部以 `gc_string()`/`gc_str_globals` 为非空门控，默认路径不发射任何 GC 结构。

---

## 5. 默认路径零影响证据

G9 补丁（字符串字面量去重）只改 `src/codegen/chir_codegen.rs`，且全部包在
`--gc` 门控内。门禁实跑结果：

| 门禁 | 结果 |
|---|---|
| `cargo test`（lib） | **1624 passed / 0 failed**（基线 1624）；其余 test 目标 631+14+1 全过 |
| `./scripts/system_test.sh` | **68 PASS / 0 FAIL / 2 SKIP**，WASM 验证错误 0 |
| 默认路径逐字节 | 64/64 示例 wasm **字节完全相同**（排除 2 个基线自身即非确定的泛型示例） |
| conformance | 正 **5132/5132**、负 **19913/20069**，overall 99.4% |
| `--gc` 全示例扫描 | **64 一致 / 2 允许 / 0 trap / 0 编译失败** |

两个 `--gc` 允许差异与 G8c 相同，且都是**默认路径自身就非确定**的量：

- `gc_array_methods`：打印原始堆指针（`pcloneidx/pslicedx/...`），默认路径两次运行
  也随堆布局不同；
- `std_features`：`randomInt64` / `randomFloat64` 随机数。

基线二进制 `/tmp/cjwasm_gc_base_g9`（sha256 `703312a1…`）由 `67f6fd4` 重新构建，
G9 新二进制 sha256 `829e47e0…`。

---

## 6. 已知缺口与后续路线

### 6.1 B 任务结论：接口 anyref 方案 (a) —— 维持方案 (b)

**评估结论：本轮不落地 (a)，维持 PLAN §9 决策 (b)。** 理由（阻塞点）：

1. **接口实现者可能是 struct，而 struct 不在 GC 候选集内**。现有候选集只登记
   `program.classes`（`src/chir/gc.rs`），`Rect` 等 struct 实现接口时仍是线性 i32 指针。
   若接口值一律改 `anyref`，class 实现者是 GC ref、struct 实现者是线性 i32，
   同一个接口类型无法同时表示两者——除非引入 boxing/tag 联合体（额外分配 + 解箱路径）。
2. **接口值为 `anyref` 后没有对应的安全网**。类/String 的安全网依赖“候选集中是否存在”
   来判定是否回退线性；接口不是候选集成员，接口值流入线性容器（如
   `HashMap<String, Drawable>`、闭包捕获）时没有等价的探测与回退，违反 R2 红线。
3. **接口继承链不完整**。`ClassDispatchInfo.supers` 只记录类的 `extends` 与直接
   `implements`；接口 `parents`（接口继承）未进入该图，`is_subtype` 对多级接口
   实现会漏候选，`ref.test` 链可能漏分支。
4. **泛型接口/单态化命名（含 `$`）** 与现有“含 `$` 不迁移”规则冲突，需额外处理。

G7 已经把 `ref.test` if-链派发做出来（接收者为 GC ref 且静态类型是类时可用），
所以 (a) 的**派发部分**并不缺；真正贵的是第 1/2 条的**表示与安全网**。在无 boxing
或“struct 也全部迁 GC”之前，(a) 无法在不破坏默认语义的前提下安全落地。
现网全部示例在方案 (b) 下 `--gc` 输出与默认一致，故 (b) 不构成功能缺口。

### 6.2 其他缺口

- **闭包对象 ref 字段**：被闭包捕获的类仍走线性 `__env`；后续做
  `struct { funcref, env: anyref }` 可让捕获对象进入 GC。
- **String 全 API**：非核心方法回退线性（正确但无 GC 收益）。
- **性能**：G9 已让 strings ≤45 达标；survive 的保留集成本是 V8 起点，非本编译器可控。
- **ArrayList/HashMap 迁移**：需要 GC array/struct 容器 + 哈希助手，收益中等、风险高。
- **无 finalizer**：WasmGC 无 `~init` 语义，已在 PLAN 记录为明确不支持。

---

## 7. 如何运行 / 复现

### 7.1 编译

```bash
cargo build --release
./target/release/cjwasm benches/gc/strings.cj --gc -o /tmp/strings.wasm
wasmtime run --invoke main /tmp/strings.wasm
```

`--gc` 等价于设置 `CJWASM_GC=1`；不加则完全走默认线性路径。

### 7.2 GC benchmark

```bash
cd <repo>
GC_BENCH_DIR=$PWD/benches/gc CJWASM_GC=1 \
python3 .compat-run/gc-bench/run_gc.py \
    --cjwasm $PWD/target/release/cjwasm \
    --gc-args "--gc" --workloads strings,churn,cycles,mixed,survive,control \
    --mode both --repeats 5 \
    --out .compat-run/gc-bench/work/results_gc_g9.json
```

脚本把二进制拷贝到 `work/cjwasm_gc.bin` 固定后再调用（避免与并行 `cargo build` 竞态），
结果 JSON 记录拷贝的 sha256 与每个 N 的原始样本。

### 7.3 G9 数字（本次补丁，stress 模式）

| 负载 | N | 完成 | ns/op | 线性页 | 堆Δ MB | RSS MB |
|---|---:|---|---:|---:|---:|---:|
| strings | 2,000,000 | Y | **31.76** | 4 | 0.97 | 52.5 |
| churn | 4,000,000 | Y | 3.81 | 4 | 1.19 | 52.1 |
| cycles | 1,000,000 | Y | 7.90 | 4 | 0.16 | 51.8 |
| mixed | 4,000,000 | Y | 12.63 | 4 | 25.30 | 105.6 |
| survive | 1,000,000 | Y | 67.59 | 4 | 43.38 | 143.1 |
| control | 25,000,000 | Y | 4.71 | 4 | 0.03 | 49.0 |

> 本轮 loadavg（1/5/15 分钟）= 5.36 / 42.88 / 52.57，混合/保留集负载绝对值偏高；
> 独立复跑 survive=65.22、mixed=13.00（loadavg 4.77/41.52/51.98），与 G8c 批次的
> 54.59 / 17.13 的差异属宿主噪声，不涉及 String 路径。

### 7.4 G9 优化实现（字面量去重）

- 每个唯一字符串字面量分配一个模块级 `(ref null $Str)` 可变全局；新增 `start` 段
  函数在实例化时对每个全局执行一次 `array.new_data`（passive 数据段，offset=4 跳过
  `[len:i32]` 头）。
- 字面量发射由“每次求值 `array.new_data` 分配一个新数组”改为 `global.get`。
- strings 负载每轮含 2 个字面量（`"prefix-"`、`"-suffix"`），去重后每轮 GC 分配
  从 4 个（2 字面量 + 2 次 concat）降到 2 个，`--gc` stress 由 59.6 → **31.76 ns/op**。
- 基线实测（G8c 之前）：线性/旧 `--gc` 在 strings 上 trap@200K；去重后仍 2M 完成、
  页恒 4、堆Δ <1MB。

---

## 8. 一句话总结

WasmGC 混合堆路线用五个里程碑把“分配即弃/环/保留集/字符串”四类负载从线性 16MB
trap 推进到**全部完成且宿主堆有界**（churn 4M / cycles 1M / mixed 4M / survive 1M /
strings 2M），默认路径保持逐字节不变（64/64、conformance 5132/19913）；
G9 的字面量去重把 strings 从 ~60 降到 **31.76 ns/op**（目标 ≤45）；
接口 anyref 方案 (a) 因 struct 实现者与安全网缺口评估为暂不落地，维持方案 (b)。
