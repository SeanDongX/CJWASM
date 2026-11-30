# 阶段 11 —— 通用 itable 槽 + GC 元组评估

> 分支 `gc-wasmgc` · 基 `175d094`（sync #22 ← compat-full@ca06a84） · 2026-11-30
> 运行期口径：wasmtime 51.0.0（`wasm-validate` 1.0.42 对 WasmGC rec group 误报，不可用）。
>
> 本阶段交付：11a 落地「`$GObject` itable 槽」结构基座（proto/--gc 门控，默认路径零改动），
> O(1) 派发（call_indirect 方法表）留作下一小步；11b 产出 GC 元组方案评估（原型触碰 >3
> 核心文件，按任务边界只交评估）；11c 记 bench 与示例。

## 1. 现状回顾（接口虚派发）

- `src/chir/lower_expr.rs::build_virtual_dispatch_args`：静态类型为接口/基类时收集
  `(type_id, func_idx)` 候选。`distinct == 1` → 直接静态 `Call`；`distinct >= 2` 且接收者
  wasm 类型为 GC ref → **G7 `ref.test` 链**：候选按继承深度降序，`if (ref.test $Ci) {
  call Ci.m } else …` 最浅候选兜底。复杂度 O(候选数)。
- 接口实现类契约（阶段 7/9）：接口静态类型 = `(ref null $GObject)`；`$GObject` 是全部
  GC class/struct 的（传递）根 supertype（`src/codegen/chir_codegen.rs` rec group 首位，
  `GC_TYPE_BASE=4`）。

## 2. 11a —— 通用 itable 槽

### 2.1 已落地（步骤 1：结构基座，行为不变）

目的：为「读 itable 槽 → 方法表索引」的 O(1) 派发建立容器槽位，先保证全门禁绿、默认
路径零改动，再在下一步填充并切换派发。

- **槽位**：`$GObject` 由空 struct 改为单字段 `itable: i32`（mutable）。全部 GC class/struct
  均以 `$GObject` 为（传递）supertype，wasm struct subtyping 自动继承该字段。
- **重声明**：wasm 要求 subtype 字段以 supertype 字段为前缀，故每个 class struct 在自身
  布局字段（`GcStructLayout.fields`，首项为 offset 0 的 `$vtable` 伪字段）**之前**重声明
  `itable: i32`。`fields` 声明 = `[itable, $vtable, <flatten 字段…>]`。
- **字段下标前移**：`gc_field_ops` 对 class 布局返回 `position + 1`；`FieldGet`/`FieldSet`
  经该单一漏斗取 wasm 字段下标与字段类型（`fields[(field_idx-1)]`）。
- **构造**：`StructNew`（GC 路径）在压入布局字段前先 `i32.const 0`（itable 默认 0 = 未登记）；
  `StructNewDefault`（`__X_init` 的 this）天然零填。
- **派发不变**：itable 恒为 0 时虚调用继续走 ref.test 链（保留为兜底，符合任务「语义偏差则
  保守保留 ref.test」）。故本步为**纯结构增量**：`--gc` 产物语义不变，默认路径（gc=false）
  完全不进入该分支，逐字节不变。

触碰面：仅 `src/codegen/chir_codegen.rs` 4 处（GObject 字段、class struct 前缀、StructNew
压栈、`gc_field_ops` +1 与两处字段类型反查）。不含 `gc.rs`/lowering 结构改动。

### 2.2 待落地（步骤 2：O(1) 派发，设计）

把多候选虚调用从 ref.test 链改为「读 itable → 方法表索引 → call_indirect」：

1. **方法表**：每个「接口 × 方法签名」一条 `(table funcref)`：`funcref` 表段按接口方法
   槽位排列；同接口全部实现类共享槽位布局（缺失实现填 ref.null）。CHIR 侧新增 per-interface
   method-slot 映射（`iface_methods` 已存接口方法集，可直接派生稳定槽位）。
2. **itable 值**：构造时把类 C 的 itable 槽写为「C 的方法表基址/索引」（i32）。因 itable 槽
   在 `$GObject` 首字段，`struct.new`/`struct.set(field 0)` 即可写；需要一张类→表基址的
   静态映射（codegen 侧按候选类顺序分配）。
3. **派发**：`obj.ref → struct.get $GObject.itable → +slot → table.get → call_indirect`。
   复杂度 O(1)，与实现类数量无关（多实现场景由 O(n) 降到 O(1)）。
4. **兜底**：itable==0（未登记，如 extern/异常类或安全网降级）→ 回落现有 ref.test 链。
5. **风险**：call_indirect 的 type 签名须与方法的 `(recv, args…)→ret` 完全一致（含 GC ref
   形参/返回）；接口继承/默认方法体（阶段 9 已排除默认方法体的自动 proto）需保证槽位在
   继承链上一致。估时核心 lowering+codegen 2–3 文件，下一小步独立落地，每步全门禁。

## 3. 11b —— GC 元组评估

### 3.1 现状（源码事实）

- 元组是**线性 8 字节槽**表示：`TupleNew`（`chir_codegen.rs`）把元素写入固定 scratch 内存，
  每个元素 8 字节槽；`TupleGet` 固定 8 字节步长读取低 4/8 字节。4 字节元素按零扩展存入。
- 承载面：`map` for-in `(k,v)`、多返回值、`catch` 参数、`zip`（`__arr_zip` 16 字节
  `[a@0][b@8]`）、`HashMap.toArray()` `Array<(K,V)>` 均依赖该布局。
- 含 String/ref 的元组：String 在默认路径是 i32 线性指针；在 `--gc` 下 String 可为 GC ref，
  但元组槽仍是线性 scratch——**ref 不能写进线性内存** 的边界规则导致「含 GC ref 的元组」
  目前只能整体回退线性（安全网），这是剩余线性位置的大头。

### 3.2 GC 元组方案（设计）

- 表示：`(T0,…,Tn) → GC struct $GTuple$T0$…$Tn { t0: <T0 GC 表示>, … }`；值 = 非空 ref。
  单态化为具体类型（现有 monomorph 已产出具体元组类型）。
- `TupleNew`：GC 路径发 `struct.new`（元素按序压栈，各按 `gc_wasm_ty` 转换）；
  `TupleGet`：`struct.get $GTuple field=index`。
- 触碰面（>3 核心文件，按任务边界只交评估）：
  1. `src/chir/gc.rs`：`tuple_layouts` 登记 + 类型索引分配（须并入既有「尾部 GC 类型」顺序，
     与四表同序约束一致）；
  2. `src/codegen/chir_codegen.rs`：`TupleNew`/`TupleGet` GC 分支；`__arr_zip`/`__hashmap_to_array`
     等按 8/16 字节布局读元组元素的助手需新增 GC 版本或改为返回 struct ref；
  3. `src/chir/lower_expr.rs`：元组类型 `gc_wasm_ty` 映射；HOF `map` for-in 解构、多返回值、
     `catch` 参数的 ref/线性二态处理；安全网（`is_linear_container_of_string` 等）对「元组」的
     回退判定需放开。
- 估时：核心 3–4 文件、且与 `zip`/`toArray` 助手布局强耦合，>30 分钟且高风险；
  建议作为阶段 12 独立小步，先做**单形态原型** `(String,Int64)`（`HashMap<String,Int64>`
  for-in 与 `toArray` 的最小场景）验证后再全量。

## 4. 11c —— 示例 / 门禁 / bench

- 11a 为结构基座、派发未切换，故不新增 `gc_iface_itable.cj`（O(1) 派发落地时再加）；现有
  `gc_iface_proto.cj` / `gc_any_iface.cj` 作为回归锚点。
- 门禁与 bench 数据见 `.compat-run/gc-bench/GC_BASELINE.md`「阶段 11」段。
