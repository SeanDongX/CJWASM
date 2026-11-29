# 阶段 12 —— itable O(1) 派发（结构基座 + 落地设计）与 GC 元组原型评估

> 分支 `gc-wasmgc` · 基 `927fed3`（sync #23 ← compat-full@7695cbb） · 2026-11-30
> 运行期口径：wasmtime 51 实跑；`wasm-validate` 对 WasmGC rec group 误报，不可用于 GC 产物判定。
>
> 本阶段交付：
> - 12a **结构基座（已落地）**：接口方法 → 全局 itable 槽映射（确定性、排序稳定），
>   为 O(1) `call_indirect` 派发建立共享槽布局；本步**不改派发行为**（虚调用仍走 G7
>   ref.test 链兜底），默认/`--gc` 产物逐字节不变。O(1) 切换的完整设计经 WAT 实测
>   验证后列为阶段 13 落地（见 §2.2）。
> - 12b **评估（未改码）**：GC 元组 `(String,Int64)` 单形态原型触碰 >3 核心文件，按任务
>   边界只交评估（§3）。
> - 12c 示例 `gc_iface_itable.cj`（多实现 × 多方法派发正确性）+ bench（§4）。

---

## 1. 现状回顾（接口虚派发与 itable 槽）

- 接口静态类型 = `(ref null $GObject)`；`$GObject` 是全部 GC class/struct 的传递根
  supertype（rec group 首位，`GC_TYPE_BASE`）。
- 阶段 11a 已给 `$GObject` 加 `itable: i32` 首字段；每个 class struct 在自身布局字段前
  **重声明**该字段（wasm struct subtyping 前缀要求），`gc_field_ops` 对 class 布局字段
  下标统一 +1。
- 阶段 11 的虚调用仍是 G7 `ref.test` 链：`build_virtual_dispatch_args`
  （`src/chir/lower_expr.rs`）对多候选按继承深度降序 `ref.test $Ci ? call Ci.m : …`，
  复杂度 O(实现类数)。itable 槽恒 0，作为「未登记」标记。

## 2. 12a —— itable O(1) 派发

### 2.1 已落地（结构基座）：接口方法全局槽映射

- 新增 `GcTypeMap.iface_method_slots: HashMap<String,u32>` 与 `iface_slot_count`
  （`src/chir/gc.rs`），键 = `"<iface>.<method>$<arity>"`，值 = 全局槽索引。
- 分配口径（`assign_iface_slots`）：按 `(接口名, 方法名, arity)` **字典序**排序 + 去重后
  顺序编号 → 同接口全部实现类共享同一槽布局；同名不同 arity 分槽；不同接口同名方法分槽；
  多次编译槽位完全一致（确定性）。
- 在 `GcTypeMap::build` 末尾按 `program.interfaces` 派生登记；`enabled=false`（默认路径）
  提前返回，映射恒空。`--gc` 下亦仅登记、不参与代码生成 → 产物不变。
- 单元测试 `chir::gc::tests::iface_slots_are_deterministic` 覆盖：确定性、去重、
  异接口同名分槽、同名异 arity 分槽。

本步类比阶段 11a：先把「共享槽布局」这一 O(1) 派发的前置结构做正确，再在下一步切换派发，
保证每一步全门禁绿、默认/`--gc` 产物零改动。

### 2.2 切换设计（阶段 13 落地；关键结论已 WAT 实测）

把多候选虚调用从 `ref.test` 链改为「读 itable 槽 → 方法表索引 → `call_indirect`」。
本阶段以下述 3 个最小 WAT 实验先行验证核心假设（全部用 `wasmtime run` 实跑）：

1. **`call_indirect` 要求精确函数类型**。表元素为 `(func (param (ref $sq)) -> i32)`
   （接收者具体类），以统一签名 `(func (param (ref $obj)) -> i32)` 对其 `call_indirect`
   **trap: `indirect call type mismatch`**。→ 不能用「接口统一签名」直接调实现方法。
2. **thunk 方案可行**。为每个（类, 槽）合成一个**统一签名** thunk：
   `(param (ref $obj)) -> i32 { local.get 0; ref.cast (ref $sq); call $impl }`。
   `call_indirect (type $u)` 命中 thunk → **返回正确结果**。thunk 内部 `ref.cast` 到该类，
   对外签名与接口静态类型一致。
3. **表已全函数映射**。产物 `Table` 元素段为 `Functions(0..total_funcs)`，即
   `table[i] == func i`。故 thunk 的 **wasm 函数索引即其表索引**，无需新增表段/Elem 段——
   只需把 thunk 追加进函数索引空间，并按「类块连续、槽序」排列，使
   `table[base_C + slot]` 恰为该（类, 槽）thunk。

**落地步骤（阶段 13）**：

1. **字段 0 归属修复**：当前 `$GObject` 首字段 = itable，但 `init` 序言在 `has_vtable`
   时 `struct.set field 0 = type_index`（原 `$vtable` 语义，与 itable 槽冲突）。切换派发前
   须明确字段 0 = itable 基址，vtable（若仍需要）迁移到字段 1。`StructNewDefault`（init 的
   this）当前留 itable=0，须补写本类 thunk 块基址。
2. **thunk 合成（codegen）**：在全部 RT/GC 助手之后追加 thunk 函数：每个「派发候选类 C ×
   全局槽 s」一个，类型 = 槽 s 的统一签名（接收者 `(ref null $GObject)` + 接口方法形参 +
   返回），体 = `local.get 0; ref.cast (ref $C); local.get 1..n; call impl_fi`。每类块长度 =
   `iface_slot_count`，槽序排列，未实现槽填 `unreachable` 占位（同签名，永不调用）。
   `base_C` = 该类块首函数索引。仅 proto + 派发候选集内生成。
3. **写入基址**：`StructNew` 的 itable 槽由 `i32.const 0` 改为 `i32.const base_C`；
   `init` 序言 `StructNewDefault` 后补 `struct.set itable = base_C`。
4. **读取 itable**：`gc_field_ops` 现按布局偏移映射（偏移 0 = `$vtable` → wasm 字段 1），
   读不到 itable 字段 0。需新增一个 CHIR 操作（如 `ItableGet`）或在 codegen 中按
   `field_index = 0` 直发 `struct.get`。
5. **派发表达式**：`recv → get itable(base) → base + slot → call_indirect(统一签名)`。
   参数须按接口方法声明类型（`gc_wasm_ty`）逐一对齐到 thunk 签名，避免实参发散导致
   `call_indirect` 类型不符。
6. **兜底**：保留 `ref.test` 链作为 `base == 0` 分支（非 GC 构造 / 外部来源对象），
   运行期 `if base == 0 { ref.test 链 } else { call_indirect }`。默认路径（gc=false）与
   不满足 proto 安全网的程序完全不进入该分支。

**触碰面**：`chir_codegen.rs`（type/function/code/table 追加 + StructNew/init + struct.get +
call_indirect）、`chir/lower_expr.rs`（派发表达式）、`chir/gc.rs`（基址映射）、
`chir/types.rs`（若新增 `ItableGet`）——4 文件、含函数索引空间与类型段协同，风险中等偏高，
估时一个独立小步。故本阶段只落 §2.1 结构基座并交此可执行设计，遵循「每步全门禁绿、红则停
在上一绿点」。

## 3. 12b —— GC 元组单形态原型评估

现状与方案见阶段 11b（`docs/gc-wasmgc/STAGE11_ITABLE_TUPLE.md` §3）：元组为线性 8 字节槽
scratch 表示；`(String,Int64)` 迁 GC struct `$GTuple$Str$I64` 需改
`chir/gc.rs`（tuple_layouts + 类型索引并入尾部 GC 类型同序约束）、`chir_codegen.rs`
（`TupleNew`/`TupleGet` GC 分支；`__arr_zip`/`__hashmap_to_array` 助手按 8/16B 布局读元组
元素需新增 GC 版）、`chir/lower_expr.rs`（元组 `gc_wasm_ty`、map for-in 解构/多返回值/catch
参数二态、安全网放开）——**>3 核心文件**，按任务边界只交评估。

单形态试点落地要点（阶段 13）：先仅对 `HashMap<String,Int64>` 的 for-in `(k,v)` 与
`toArray()` 两条路径单点打开 `$GTuple$Str$I64`，其 `TupleNew` 发 `struct.new`、`TupleGet`
发 `struct.get`；`__hashmap_to_array` 的 GC 版直接返回 `$GArr$GTuple` ref 而非线性 8B 槽。
以「触碰 ≤3 文件、单形态、带安全网回退」为继续条件，否则维持线性。

## 4. 12c —— 示例 / 门禁 / bench

- 新增 `tests/examples/gc_iface_itable.cj`：3 实现类（Sq/Rect/Circle）× 3 方法
  （area/perimeter/kind），覆盖**参数、字段、数组元素、容器迭代、直接变量**五种接收者
  形态，固定期望总分 **237**（默认与 `--gc` 实跑均 237）。作为 itable 派发的回归锚点：
  阶段 13 切换 O(1) 派发后此值必须不变。
- `gc_tuple_proto.cj` 未加（12b 未落地，按规则不造示例）。
- bench 与门禁汇总见 `.compat-run/gc-bench/GC_BASELINE.md`「阶段 12」段。
