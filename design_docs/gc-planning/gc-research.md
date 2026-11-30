# CJWasm WASM 目标内存垃圾回收处理方案研究报告

> 研究范围：只读调查 `src/`、`scripts/`、`.compat-run/`、`third_party/cangjie_test/`，配合 wasmtime 51 实测。
> 结论先行：**当前默认后端（CHIR）是"只进不出的 bump 分配器"，没有任何实际执行的 free / RC / GC；但 5132 正测试与 1413 std 红线都是"只编译不运行"，所以 GC 缺失对红线零影响。冲刺期最务实的是"每进程一次运行即弃"模型 + 少量加固；中期如需长运行，建议直接走 WasmGC，而不是先在线性内存里手写 GC。**

---

## 0. 摘要（TL;DR）

| 问题 | 结论 |
|---|---|
| 当前 class/struct 实例怎么分配？ | 两个后端都调用 `__alloc`；CHIR（默认）是纯 bump，**永不回收** |
| 有 free-list 吗？ | `src/memory.rs` 有实现，但**只被 `__rc_dec`/`__gc_collect` 调用，而这两个函数从未被生成代码调用**（CHIR 根本不发射它们） |
| 长运行会耗尽内存吗？ | **会，而且比预期更早**：CHIR 内存 `initial=4 pages (256KB)`、`max=64`，但全项目**没有任何 `memory.grow` 指令**，所以实际可用上限就是 256KB（旧 AST 后端 64KB）；实测 100 万次结构体分配在 `0x40000` 处 OOB trap |
| 为什么 5132 正测试 / 1413 std 全过？ | 这两套红线都是**编译期判定**（正测试只要求"编译成功"，std 只做编译）；wasmtime 只在 system_test 的 36 个示例和少量 `@Mode:run` 负测试上运行，且**每次运行是一个全新进程，跑完即退出**，堆随进程回收 |
| 官方 cjc 用什么策略？ | tracing GC（与 LLVM **GC statepoints** 集成），**无引用计数**；多线程/并发 GC；`std.runtime.GC()` 显式触发、`WeakRef`+`CleanupPolicy`、`~init` finalizer、`cjHeapSize` 堆配置 |
| 冲刺期（~4 天）建议 | 路线 A：保持 bump + 每调用/每进程一次运行即弃；补 `memory.grow` 和文档诚实化；不动对象模型 |
| 中期建议 | 直接评估 WasmGC（wasmtime 51 已完整支持、wasm-encoder 0.220 已能发射），而不是先做线性内存 GC |
| 长期建议 | WasmGC 结构化迁移（混合：字符串/集合暂留线性内存） |

---

## 1. 现状调查（读代码 + 实测）

### 1.1 编译管线：两个后端，只有 CHIR 是活的

- `src/main.rs:60` `let mut use_chir = true;`，`src/main.rs:313-320` 默认走 `CHIRCodeGen`；`--no-chir` 才回退旧 AST 后端。
- **实测：旧 AST 后端目前对所有文件都产出非法 wasm**（`function signature count != function body count`），`hello.cj` / `class.cj` / `memory_management.cj` 均如此。因此旧后端里的 RC 代码是**死代码**，不应作为"当前已有回收"的证据。
- CHIR 后端主文件：`src/codegen/chir_codegen.rs`（6568 行）、`src/chir/lower_expr.rs`（4414 行）、`src/chir/lower_stmt.rs`（1367 行）。旧后端：`src/codegen/mod.rs`（8982 行）+ `src/codegen/expr.rs`（8434 行）。运行时内存助手：`src/memory.rs`（491 行）。

### 1.2 分配路径

**CHIR（默认，唯一有效后端）：**

- 内存段：`src/codegen/chir_codegen.rs:37-38`
  ```rust
  const MEMORY_PAGES_MIN: u64 = 4;   // 256KB
  const MEMORY_PAGES_MAX: u64 = 64;  // 4MB
  ```
  `chir_codegen.rs:646-652` 用这两个常量建 memory；`chir_codegen.rs:654-665` 建两个全局：`global0=heap_ptr`、`global1=free_list_head(恒 0)`。
- 运行时只发射 `__alloc`：`chir_codegen.rs:1028-1029`
  ```rust
  // 7: __alloc
  codes.function(&crate::memory::emit_alloc_func(0));
  ```
  **没有发射 `__free` / `__rc_inc` / `__rc_dec` / `__gc_collect`，也没有导出它们。**
- 对象分配点（全项目 CHIR 侧 `Call(alloc_idx)` 共 21 处）：
  - 类/结构体：`chir_codegen.rs:4807-4852`（`StructNew`）——`__alloc(obj_size)` 后逐字段 store，返回指针；
  - 数组字面量：`chir_codegen.rs:4858-4890`（`ArrayLiteral`）；
  - 元组：`chir_codegen.rs:4587` 起；
  - 字符串/集合/原子类型等运行时助手：`__i64_to_str`、`__str_concat`、`__str_repeat`、`__str_trim`、`__str_replace`、`__str_to_array`、`Array<T>(n,init)`、`AtomicInt64/Bool`、`Mutex` 等，均调用 `__alloc`。
- `__alloc` 本体：`src/memory.rs:53-176`。逻辑是"先线性扫描 free_list 找够大的块，找不到就 bump 推进 `global0`"，返回 `block+8`（8 字节头：`[block_size:i32][refcount:i32]`）。
  - **不做块切分**：命中大块时整块返回，剩余空间不拆出；
  - **不做 grow**：`heap_ptr + size` 直接写内存，没有 `memory.size`/`memory.grow` 判断。

**旧 AST 后端（已坏，仅作历史参考）：**

- 内存段 `src/codegen/mod.rs:1439-1441`：`minimum: 1, maximum: Some(16)`（64KB / 1MB）。
- 发射全部 5 个助手并导出：`mod.rs:1507-1515`、`mod.rs:1542-1547`。
- `StructInit` 分配：`src/codegen/expr.rs:6765-6773`。
- **RC 只 dec 不 inc**：
  - 函数退出时对堆类型局部变量 `rc_dec`：`mod.rs:2011-2039`；
  - 赋值覆盖旧值时 `rc_dec`：`expr.rs:3703-3711`；
  - 但全项目**没有任何 `__rc_inc` 调用点生成**（只有导出）。
  - 后果：任何别名（两个变量/字段/实参指向同一对象）都会被提前 free → use-after-free / double-free。该路径随旧后端一起失效。

### 1.3 释放 / 回收路径的真相

- `__free`（`memory.rs:184-213`）：把块头插到 free_list，**无合并（coalescing）**，长期会碎片化。
- `__rc_inc` / `__rc_dec`（`memory.rs:223-315`）：基于 8 字节头 refcount；归零调用 `__free`。
- `__gc_collect`（`memory.rs:330-412`）：名字叫 Mark-Sweep，**实际只是按块遍历，释放 `refcount==0` 的块**，没有根集、没有标记遍历、没有 finalizer。而且它**从未被调用**。
- **结论：默认后端等价于"bump 分配 + 永不回收"。** free-list / RC / GC 是"已实现但未接线"的库存代码。

### 1.4 内存上限与 `memory.grow`

- **全项目 `grep MemoryGrow` 为零**。memory 声明了 `maximum`，但既然从不 grow，实际容量 = `minimum`：
  - CHIR：4 页 = **256KB**；
  - AST：1 页 = **64KB**。
- 一旦 `heap_ptr` 越过 `minimum`，下一次 store 就是 **out-of-bounds trap**，不是"内存不足"的友好错误。

### 1.5 实测证据（wasmtime 51.0.0，本机）

```text
# 结构体分配 100 万次（默认 CHIR）
Heap: initial=4 max=64 (256KB)
wasmtime: memory fault at wasm address 0x40000 in linear memory of size 0x40000
          wasm trap: out of bounds memory access

# 结构体分配 1 万次 -> 正常返回 0
# class 分配 1 万次 -> 正常返回 0；2 万次 -> trap
# 字符串拼接 2000 次 -> trap
```

即：**约 256KB 分配量即触发 trap**。examples 里的程序普遍只分配几百字节到几 KB，所以从未暴露。

### 1.6 测试运行模式：为什么 GC 缺失"隐身"

- `scripts/system_test.sh:212`：`wasmtime run -W timeout=10s --invoke main "$wasm_file"` —— **一个测试一个全新进程，跑完退出**，堆由 OS 回收。
- `.compat-run/run_conformance.py`：
  - 正测试（`@Negative: no`）判定式：`verdict='pass' if compiled and not negative` —— **只编译，不运行**；
  - 只有 `@Negative: yes && @Mode: run` 才用 wasmtime 执行，并期望**运行失败**。
- `scripts/std_test.sh`：全程只有 `"$CJWASM" "$file" -o "$out_wasm"`，**从不运行 wasmtime**。
- 统计（`.compat-run/conformance_latest.jsonl` / `std_latest.json`）：
  - Conformance 正测试 **9636**，通过 **5132**（即项目口径的"5132 红线"）；`mode=run` 的**正**测试 5189 个**也并未被执行**。
  - std：**1441** 个文件，通过 **1413**（"1413 红线"），仅编译。
- 因此：**GC 行为对两套红线完全不敏感**；任何"编译通过 + wasm 合法"的路线都能保住红线。

### 1.7 文档与实现不一致（需要在冲刺期修正，避免误导）

- `README.md:77`、`README_EN.md:77`、`docs/spec.md:125-126/1064-1065/1374-1375/1593`、`AGENTS.md:146-147` 均宣称"Free List + RC + Mark-Sweep GC 已实现，赋值/离开作用域自动 inc/dec"。
- 实际：CHIR 只有 bump；旧后端的 RC 缺 inc 且整个后端已坏；`__gc_collect` 从未被调用。
- 额外：`GC()`、`WeakRef`、`~init` 目前都是**空壳**——实测 `import std.runtime.*; GC()` 可编译可运行（返回 0，无任何效果）；`WeakRef<D>(d, CleanupPolicy.EAGER)` 编译为惰性对象；parser 认 `~init`（`src/parser/decl.rs:3794` 等）但 codegen 中没有 finalizer 发射逻辑。

---

## 2. 官方仓颉运行时策略

> **资料可得性说明**：`third_party/cangjie_compiler` 与 `third_party/cangjie_runtime` 两个 submodule **未初始化（目录为空）**，无法直接读 runtime 源码。以下结论来自：① 项目内 `docs/spec.md` 的对比表；② 官方测试套件（10.5 万 `.cj`）的行为线索；③ 仓颉运行时公开语义常识。凡不确定处已标注。

### 2.1 策略结论

- **tracing GC，不是 ARC/引用计数**。`docs/spec.md:125-126` 明确写：
  - "GC (标记-清除) … cjc: **LLVM GC statepoints**；cjwasm: 自实现 mark-sweep"；
  - "引用计数 … cjc **纯 GC，无引用计数**"；`spec.md:1593` 重复。
- **多线程/并发 GC**：测试 `HLT/Runtime/cjnative/static_runtime/gc_concurrency_16.cj` 起 20 个线程反复分配并调用 `GC()`，说明 GC 在并发线程下工作。
- **显式触发**：`std.runtime.GC()`（测试套件 818 个文件使用）。
- **弱引用 + 清理策略**：`std.ref.WeakRef`，`CleanupPolicy.EAGER/DEFERRED`（21 个文件使用 `CleanupPolicy`）。
- **finalizer**：`~init()` 在实例被回收时调用（Conformance 测试 `06_class_and_interface/01_class/02_class_members/05_finalizer/a01/test_a01_01.cj`，断言 "finalizer gets invoked when an instance of a class gets garbage collected"）。
- **堆配置**：`cjHeapSize`（如 `"2GB"`）作为运行时/bench 环境变量，测试中 85 处。
- **C 互操作受 GC 约束**：`spec14.txt` 指出仓颉对象由 GC 管理，这是与 C 互操作时限制的来源（对应 Wasm 里就是把 GC 对象与线性内存/extern 边界分开）。

> 无法逐字确认的细节：是否分代、是否并发标记/压缩。可以确定的只是"tracing + statepoints + 可达性标记 + finalizer/weak + 显式 GC()"这一族。

### 2.2 运行时对内存的接口约定（概念模型）

官方 native 运行时需要编译器配合提供：
1. **分配快速路径 + 类型元数据**（对象头/类型描述符，供后续扫描字段）；
2. **GC safepoint / statepoint + 栈映射（stack maps）**：让 collector 能枚举线程栈上的根；
3. **写屏障（write barrier）**：并发/增量标记时需要；stop-the-world 全量标记可省；
4. **根集来源**：线程栈、全局/静态区、寄存器（statepoint 处理）；
5. **finalizer / weak 引用注册与回收队列**；
6. **显式回收入口 `GC()`** 与堆大小配置 `cjHeapSize`。

**这正是把 Cangjie 语义映射到 Wasm 目标时必须逐项落实的东西**，也是下面比较三条路线的标尺：WasmGC 由宿主运行时免费提供 2/4/5，线性内存方案则要自己实现全部。

### 2.3 官方测试套件对 GC 的依赖

- 测试总数 105181；与 GC 直接相关：
  - `WeakRef` 23 个文件、`CleanupPolicy` 21 个；
  - `GC()` 818 个文件（多数在 `HLT/Runtime`、`HLT/API/std/runtime`）；
  - `testsuites/**/runtime/**` 429 个、`**/ref/**` 35 个；
  - Conformance（红线来源）里**只有 1 个** GC/finalizer 相关测试，且是 `@Mode:run` 正测试——**红线只编译不运行**。
- `scripts/std_test.sh` 的 `SUPPORTED_MODULES` **明确排除** `runtime`、`ref`、`objectpool` 等模块。所以 1413 std 红线也**不覆盖** GC 相关模块。
- 结论：**当前任何红线都不依赖 GC 运行时行为**；只有将来主动加入 `runtime/ref` 模块与 `@Mode:run` 正测试执行，才会真正压到 GC。

---

## 3. WASM 生态调研

### 3.1 WasmGC 提案：可用性已成熟（本机已实测）

- **wasmtime 51.0.0**（本机）：完整支持 `struct/array/i31/ref.cast/br_on_cast/rec 组/subtyping`。实测：
  - `struct.new` + `struct.set` + `struct.get` + `array.new` + `array.get` 的 `.wat` 运行返回 `24`（3+10 + 4 + 7），退出码 0；
  - `i31` 用新语法 `(i31.get_u (ref.i31 (i32.const 41)))` 返回 `41`。
  - 注：`struct.set` 无返回值；`i31.new` 旧助记符已改为 `ref.i31`。
- **依赖零升级**：`Cargo.lock` 中 `wasm-encoder 0.220.1` 已包含全部 GC 编码能力（`src/core/code.rs` 的 `StructNew/StructNewDefault/ArrayNew/ArrayNewFixed/ArrayNewData/ArrayGet/ArraySet/RefI31/I31GetS/I31GetU/RefCastNonNull/RefCastNullable/BrOnCast/BrOnCastFail`，`types.rs` 的 `SubType/CompositeInnerType/StructType/ArrayType/StorageType/HeapType/RefType::I31REF`、`TypeSection::rec/subtype`）。
- **其他宿主**：浏览器（Chrome 119+ / Firefox 120+ / Safari 18+）、Node 22+ 已支持；wasmer / wasm3 / WAMR 支持不完整。CJWasm 的目标宿主是 wasmtime CLI，**不存在支持缺口**。
- **WasmGC 的硬限制（影响路线 C）**：
  - **没有 finalizer**（`~init` 需另设法，如宿主侧 finalization registry；wasmtime 无 JS `FinalizationRegistry`，需自己用 WeakRef 语义模拟或明确降级）；
  - ref 值不可指针运算、不可直接写进线性内存的普通字段（需 `anyref`/`externref` 或 typed field）；
  - 字符串/WASI `fd_write` 仍需要线性内存（要用 `array.new_data`/`memory.init` 或在边界处拷回线性内存）；
  - 哈希（HashMap 需要对象的 hash）需自行定义，GC 不提供。

### 3.2 无 WasmGC 时的替代路线

| 方案 | 机制 | 对 Cangjie 的适配问题 |
|---|---|---|
| **每进程一次运行即弃（现状）** | 进程退出回收 | 单测/CLI 场景完美；长驻模块不行 |
| **线性内存 bump + memory.grow** | 只增不减 | 会一直涨到 `max` 后 trap；不是 GC |
| **线性内存 RC** | 赋值/别名 inc，覆盖/离开作用域 dec | 循环引用必泄漏（Cangjie 类图有环，测试 `MM0007-function-Cycle` 就是环）；每个别名点都要 inc（漏一个就 UAF）；字段需要写屏障；实现极易错 |
| **影子栈 + 标记-清除** | 显式把根压栈；分配阈值触发标记；free-list 清扫 | 需要精确对象布局/类型描述符（当前 CHIR 对象**无 type tag**）；需要把 wasm locals 的根溢出到线性内存（wasm 无法扫描 locals）；需要块合并防碎片；工作量大 |
| **宿主 externref 托管** | 对象放宿主，wasm 只持 externref | 需要宿主 API/GC，CJWasm 是纯编译器，无宿主运行时配套；WASI 不提供 |
| **WasmGC（宿主 GC）** | `struct.new/array.new`，ref 类型 | 需重写对象模型与类型系统；无 finalizer；字符串/IO 需混合线性内存 |

### 3.3 关键适配障碍（对 B/C 都成立）

- **对象无类型元数据**：CHIR 的 `StructNew`（`chir_codegen.rs:4807`）只写字段，**没有任何 type tag / vtable**（仅"有继承的类"在 offset 0 写 `0` 占位，见 `chir_codegen.rs:3996-3999`）。线性内存 tracing GC 必须先给所有分配加类型描述符（把 8 字节头的 refcount 槽改成 type_id/type_ptr），涉及 21 个 CHIR 分配点 + 运行时助手。
- **根不可直接扫描**：wasm 的 locals/操作数栈对宿主不可见，必须自建影子栈，或在每个 `__alloc` safepoint 前把活跃堆指针溢出到线性内存。CHIR/AST 都没有活跃变量分析可用（type inference 只有类型，没有 liveness）。
- **字符串/集合仍在线性内存**：即使走 WasmGC，`String` 和 `ArrayList/HashMap` 也大概率要继续用线性内存以兼容 WASI 输出与现有运行时助手，形成"混合堆"。

---

## 4. 三条路线对比

> 代价量级为代码行数估算（基于现有 3 万行 codegen 的密度与 21+31 个分配点/助手数量）；工期按本项目当前单人/小队产出速度估计。

| 维度 | **路线 A：现状加固 + 每运行一次即弃** | **路线 B：线性内存 tracing GC（影子栈 + 标记清扫）** | **路线 C：WasmGC 结构化** |
|---|---|---|---|
| 机制 | bump（+可选 memory.grow）；一个 wasm 实例只跑一次 main，进程退出全回收 | 自建根栈；分配阈值触发 mark（根栈+全局+数据段，按类型描述符递归）；sweep 回收 free-list 并合并；stop-the-world | 用 `struct/array` GC 类型替换对象；`struct.new/get/set`；宿主 GC 处理可达性与环 |
| 主要改动文件 | `src/memory.rs`、`src/codegen/chir_codegen.rs`（常量/导出）、`src/codegen/mod.rs`、文档 | `src/memory.rs`（重写 GC）、`src/codegen/chir_codegen.rs`（21 分配点加 type_id、safepoint 溢出根、`__gc_collect` 接线）、`src/chir/*`（可选 liveness）；新增类型描述符表 | 几乎所有 codegen：`src/codegen/chir_codegen.rs`、`src/chir/types.rs`、`type_inference.rs`、`lower_expr.rs`、`lower_stmt.rs`、`src/memory.rs` |
| 估算行数 | **50–150 行** | **1,500–3,000 行**（不含调试） | **5,000–15,000+ 行**（本质是第二个对象模型/后端） |
| 估算工期 | **0.5–1 天** | **2–4 周** | **1–3 个月**（可分阶段：先类/结构体，字符串/集合暂留线性内存） |
| 对 5132 正测试红线 | **无影响**（仍是编译期判定） | 低-中风险：新增指令必须通过 wasm-validate；编译期不应失败 | 高风险：类型段/指令全面变化，任何 verifier 不通过都会掉红线 |
| 对 1413 std 红线 | **无影响** | 同上（低-中） | 高风险（同上） |
| 对 36 个运行示例 | 无影响；若加 `memory.grow` 反而更稳 | 中-高风险：GC 根漏了会 UAF/trap，示例可直接失败 | 高：对象模型重写，运行语义需全面回归 |
| 循环引用 | 不需处理（不回收） | **原生支持**（可达性标记） | **原生支持** |
| finalizer `~init` | 不实现（空壳） | 需自建 finalizer 队列 | **WasmGC 无 finalizer**，需宿主侧模拟或明确不支持 |
| 长运行/长驻模块 | ❌ 会耗尽（256KB 即 trap） | ✅（需块合并防碎片） | ✅ |
| 内存效率 | 只增不减 | 可回收但有碎片/标记开销 | 宿主 GC，通常最好 |
| 依赖风险 | 无 | 纯自研，长期维护负担重 | 依赖宿主 WasmGC（wasmtime 51 已验证；wasmer 等不支持） |
| 收益 | 立即、零风险 | 解决长运行，但仍是"自己造 GC" | 一劳永逸、与官方 tracing GC 语义最接近 |

> 补充：**路线 B0（线性内存 RC，不做环回收）不推荐**——Cangjie 类图天然有环（官方 `MM0007` 测试就是环），RC 必泄漏；且"所有别名点 inc"极易漏，风险高于收益。

---

## 5. 推荐路线与理由

### 冲刺期（~4 天）：路线 A —— 明确"每运行一次即弃"，只做低风险加固

**理由：**

1. **红线是编译期判定**：5132 / 1413 都不执行 wasm，GC 与它们无关；任何大改只会增加掉红线的风险，收益为 0。
2. **运行场景是一次性进程**：`wasmtime run --invoke main`，测试/示例跑完即退，堆由 OS 回收；36 个示例分配量远小于 256KB。
3. **现状已能"工作"，只是没被压测**：唯一真实缺陷是"长循环会 trap"，而当前测试集不触发。

**冲刺期建议动作（按优先级）：**

1. **修正文档口径**（`README.md` / `README_EN.md` / `docs/spec.md` / `AGENTS.md`）：把"RC + Mark-Sweep 已生效"改为"已实现未接线 / 默认 CHIR 为 bump，长运行需先解决内存回收"。
2. **给 `__alloc` 补 `memory.grow`**（强烈建议，成本极低）：在 `src/memory.rs::emit_alloc_func` 的 bump 分支前，判断 `heap_ptr + actual_size > memory.size*65536` 时执行 `memory.grow`（按需多页），失败则 trap；同时把 `chir_codegen.rs:37-38` 的 `MEMORY_PAGES_MAX` 调大（如 256 页 = 16MB）。这样至少把"256KB 即炸"提升为"可长到上限再炸"，且对红线零风险。
3. **提供实例复用契约**：新增导出 `__heap_reset()`（`global0=heap_start; global1=0`），供嵌入方在同一实例上重复调用；或明确"每次运行新建实例"。
4. **加一条运行期冒烟测试**：编译并运行"分配 ~512KB 的循环"，验证 grow 生效（在动作 2 之后；否则会红）。
5. **不要把旧 AST 后端的 RC 路径当资产**：它缺 `rc_inc` 且后端已坏；若将来修复后端，要么补全 inc（含别名/字段/实参），要么直接删除 RC，避免误用导致 UAF。

### 中期：决策门 —— 优先 WasmGC，而非先写线性内存 GC

- 目标宿主是 wasmtime（GC 完整支持），`wasm-encoder 0.220` 已可直接发射 GC 类型/指令 → **路线 B 的大部分工作（根扫描、类型描述符、写屏障、finalizer）在路线 C 里由宿主免费提供**。
- 如果中期就投入 2–4 周自研 B，等到做 C 时这部分基本作废（对象模型仍要换）。因此建议：**若"长驻 wasm 模块 / 多实例复用 / 大内存程序"是真实需求，直接启动路线 C 的增量版本（先类/结构体，字符串/集合暂留线性内存）；仅当必须支持无 WasmGC 的宿主（wasmer/旧浏览器）时，才退而做 B。**
- 若短期必须支持长运行但还不能上 WasmGC，可先做 B 的**最小子集**：影子栈 + stop-the-world 标记清扫 + 块合并，不做并发/增量/写屏障。

### 长期：路线 C —— WasmGC 全结构化

- 与官方 cjc 的 tracing GC 语义最接近（可达性、环、弱引用可在宿主层配合）。
- 需要正视 WasmGC 无 finalizer：`~init` 要么用宿主侧弱引用/finalization registry 模拟（wasmtime 场景需自建），要么在语言子集里明确"不保证 finalizer"。

---

## 6. 实施步骤清单

### 路线 A（冲刺期，建议立即做）

- [ ] **A1 文档诚实化**：`README.md:77`、`README_EN.md:77`、`docs/spec.md:125-126/1064-1065/1374-1375/1593`、`AGENTS.md:146-147`。
- [ ] **A2 `__alloc` 加 `memory.grow`**：`src/memory.rs::emit_alloc_func`（bump 分支前加 `memory.size` 比较 + `memory.grow`，失败 trap）。
- [ ] **A3 调整页上限**：`src/codegen/chir_codegen.rs:37-38`（`MEMORY_PAGES_MIN/MAX`）；如需兼容旧后端，同步 `src/codegen/mod.rs:1439-1441`。
- [ ] **A4 `__heap_reset` 导出**（可选）：`src/memory.rs` 新增函数 + `chir_codegen.rs` 导出段（`chir_codegen.rs:566-768` 附近）。
- [ ] **A5 运行冒烟测试**：新增"分配 >256KB 循环"示例或 `tests/compile_test.rs` 的运行断言，验证 grow。
- [ ] **A6 记录契约**：在 `docs/` 写明"一个模块实例对应一次 main 生命周期；跨调用复用需 `__heap_reset` 或重建实例"。

### 路线 B（仅在确需长运行且不能上 WasmGC 时）

- [ ] **B1 对象头升级**：`[size:i32][type_id:i32]`（或 `type_ptr`）；修改 `src/memory.rs` 分配器与所有 `__alloc` 调用点的写入布局（CHIR 21 处 + 运行时字符串/集合助手）。
- [ ] **B2 类型描述符表**：为 class/struct/enum/tuple/array 生成字段偏移、字段是否为引用、数组元素种类；放入数据段/只读段。
- [ ] **B3 影子栈**：新增全局 `root_sp` 与根段；在 `__alloc` safepoint 前把活跃堆类型局部变量压栈（无 liveness 时可保守地压"当前作用域全部堆类型局部"）。
- [ ] **B4 标记**：从影子栈 + 全局 + 数据段根出发，按类型描述符递归标记；`__gc_collect` 重写为 mark-sweep。
- [ ] **B5 清扫与合并**：free-list 回收 + 相邻块合并，降低碎片。
- [ ] **B6 触发策略**：`heap_ptr` 超过阈值（如 70%）时在下次分配前触发；增长仍用 `memory.grow`。
- [ ] **B7 finalizer**：`~init` 入终结队列（需先让 codegen 真正编译 finalizer）。
- [ ] **B8 语义测试**：环（`MM0007` 风格）、长循环、碎片、`WeakRef`/`CleanupPolicy`、`GC()` 显式触发。

### 路线 C（长期，增量实施）

- [ ] **C1 类型段**：用 `TypeSection::rec/subtype` 为 class/struct/enum/tuple/array 生成 struct/array 类型；`extends`/接口映射为 subtyping；泛型 `T` 用 `anyref`/`externref`（或单态化后具体化）。
- [ ] **C2 CHIR 类型映射**：`src/chir/types.rs` 增加 ref/HeapType 表示；局部变量从 `i32` 指针改为 typed ref。
- [ ] **C3 构造/访问改写**：`StructNew/ArrayLiteral/TupleNew/FieldGet/FieldSet/ArrayGet/ArraySet` → `struct.new/struct.get/struct.set/array.new/array.get/array.set`。
- [ ] **C4 类型判断/转换**：`is`/`as` → `ref.test`/`ref.cast`/`br_on_cast`；空值 → `ref.null`/`ref.is_null`。
- [ ] **C5 方法派发**：vtable 表的 `call_indirect` 可保留（字段存 funcref）；或改 `call_ref`。
- [ ] **C6 混合边界**：`String` 与 `ArrayList/HashMap` 初期继续线性内存；WASI `fd_write` 前把字符串拷到线性内存。
- [ ] **C7 finalizer**：明确不支持或宿主侧模拟。
- [ ] **C8 回归**：wasmtime 51 + `wasm-validate` + 36 示例 + 新增运行期套件。

---

## 7. 风险与红线影响汇总

| 路线 | 编译成功率（5132/1413） | wasm 合法性 | 运行示例（36） | 长运行 |
|---|---|---|---|---|
| A（不改对象模型，仅 grow/文档） | 无影响 | 无影响（grow 指令合法） | 无影响 | 到新上限前可运行，之后仍 trap |
| B（线性内存 GC） | 低风险（仅在发射错误时） | **中风险**（新指令/类型段需验证） | **高风险**（漏根 → UAF/trap） | 解决 |
| C（WasmGC） | 高风险（类型/指令全面变化） | 高风险 | 高风险（对象模型重写） | 解决，且最彻底 |

**关键判断：GC 不是当前红线的约束条件。** 冲刺期任何为了"补 GC"而大改 codegen 的行为都是净负收益；把资源放在正确性（编译）与少量加固（grow、文档、运行冒烟）上更划算。

---

## 8. 附：证据索引（便于复核）

- 分配/内存：`src/memory.rs:53-176,184-213,223-315,330-412`；`src/codegen/chir_codegen.rs:37-38,646-665,1028-1029,4807-4852,4858-4890`；`src/codegen/mod.rs:1439-1441,1507-1515,1542-1547,2011-2039`；`src/codegen/expr.rs:6765-6773,3703-3711`。
- 后端选择：`src/main.rs:60,313-320`；旧后端失效实测（本报告 §1.1）。
- 运行模式：`scripts/system_test.sh:212`；`scripts/std_test.sh`（仅编译）；`.compat-run/run_conformance.py`。
- 计数：`.compat-run/conformance_latest.jsonl`（9636 正 / 5132 过）、`.compat-run/std_latest.json`（1441 / 1413）。
- 官方策略：`docs/spec.md:125-126,1593`；`third_party/cangjie_test/testsuites/HLT/Runtime/cjnative/static_runtime/gc_concurrency_16.cj`；`testsuites/HLT/API/std/runtime/ref/WeakRef_01.cj`；`Conformance/.../05_finalizer/a01/test_a01_01.cj`；`cjHeapSize` 85 处。
- WasmGC：wasmtime 51 实测（struct/array 返回 24；i31 返回 41）；`wasm-encoder 0.220.1` 的 `StructNew/ArrayNew/RefI31/TypeSection::rec` 等。

---

*报告日期：2026-11-27；调查方式：只读代码 + wasmtime/wasm-validate 实测，未修改 `src/` 任何文件。*
