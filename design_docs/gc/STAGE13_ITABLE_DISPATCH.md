# 阶段 13 —— itable O(1) 派发落地 + GC 元组评估 + 示例/bench

> 分支 `gc-wasmgc` · 基 `1ac29e1`（sync #24 ← compat-full@c1f9975） · 2026-11-30
> 运行期口径：wasmtime 51 实跑；`wasm-validate` 对 WasmGC rec group 误报，不可用于 GC 产物判定。

本阶段交付：
- **13a（已落地）**：接口虚派发由 O(实现类数) 的 `ref.test` 链切换为
  「读对象 itable 基址 → base+slot → `call_indirect`」的 O(1) 派发；`base==0`
  回落 ref.test 链兜底。proto 门控，默认路径逐字节不变。
- **13b（评估，未落地）**：`(String,Int64)` GC 元组原型延续阶段 11b/12b 评估；
  触碰 `gc.rs`+`chir_codegen.rs`+`lower_expr.rs` 三核心文件且与
  `__arr_zip`/`__hashmap_to_array` 8/16B 布局强耦合，按任务边界（单形态、≤3 文件、
  带安全网）本阶段不落地，作为阶段 14 候选项。
- **13c**：示例 `gc_iface_itable_dispatch.cj`（4 实现 × 4 方法 × 7 接收者形态，
  默认/`--gc` 实跑均 596）+ bench（阶段 13 段，`GC_BASELINE.md`）。

---

## 1. 13a —— itable O(1) 派发

### 1.1 结构（阶段 12a 基座之上）

- `$GObject` 唯一首字段 `itable: i32` 现承载**本类 thunk 块基址**（此前 init 序言
  写入的 `type_index` 在 GC 路径无人读取，属死存储，回收为基址）。
- 每个 GC 类按 `type_index` 升序分块，块宽 = `iface_slot_count`（全局接口方法槽数）。
  thunk 函数索引 = `THUNK_BASE + block*slot_count + slot`；wasm 函数表为恒等映射
  `table[i]==func i`，故 `table[base_C+slot]` 即该 (类, 槽) 的派发目标。

### 1.2 thunk 合成（codegen）

对每个 (类 C, 槽 s) 合成统一签名 thunk：
```
(func (param (ref null $GObject)) (result <槽返回 wasm 类型>)
  local.get 0
  ref.cast (ref $DeclaringClass)   ;; 实现方法声明类
  call <impl_func>)                ;; 未实现槽：unreachable 占位
```
统一接收者签名 `(ref null $GObject)` 与接口静态类型一致，解决阶段 12 设计 §2.2
实测的「call_indirect 要求精确函数类型」问题——thunk 对外统一、对内 cast 到具体类。
thunk 类型/函数声明追加在 checked_start/gc_str_init 之后，代码体顺序一致；表大小含 thunk。

### 1.3 派发构造（lowering）

GC ref 虚派发分支在满足下列条件时改走 O(1)（否则保持 ref.test 链）：
- `--gc` + 接口原型（`proto_iface`）开启，`iface_slot_count>0`；
- 静态接收者为接口类型（wasm heap == `$GObject`）；
- **零显式参数**（仅接收者）且槽返回为**标量**（i32/i64/f32/f64）；
- 槽返回类型与派发点推断返回类型一致。

生成：
```
Block {
  let recv = <接收者>;
  let base = ItableBase(recv);            ;; struct.get $GObject 0
  if (base == 0) { <ref.test 链兜底> }
  else { call_indirect (base + slot) (recv) }
}
```

**引用返回/带参方法暂回落 ref.test**：接口声明返回类型与实现方法返回类型在 wasm
表示上可能因解析归一化差异（如 `Type::Struct("String")` vs `Type::String`）
而不一致，致 thunk 签名与 call_indirect 立即类型失配（w66b_edges 实测触发
`type mismatch: expected (ref null ..) found (ref null ..)`）。本阶段把 O(1) 收敛到
标量返回 + 无参，覆盖示例目标（area/perimeter/kind 均 Int64）；引用返回与带参方法
待类型归一化统一后放开（阶段 14）。

### 1.4 兜底与安全网

- `base==0`（未登记/外部来源对象）→ ref.test 链；默认路径（gc=false）与非原型
  `--gc` 完全不进入 thunk（`itable_thunks` 为空，类型/函数/表零增量）。
- 未实现槽的 thunk 发 `unreachable`；类型系统保证不会对被派发接收者调用其未实现的槽。

### 1.5 实测

`CJWASM_ITABLE_DEBUG=1` 编译 `gc_iface_itable_dispatch.cj`：
`classes=5 slots=4 thunks=20 base=194`，`Shape.area/kind/perimeter` 共 9 处派发点
全部走 O(1)（`scale(k)` 因带参回落 ref.test）。默认与 `--gc` 实跑均 596。

---

## 2. 13b —— GC 元组原型（评估，未落地）

现状：元组为线性 8 字节槽 scratch 表示。`(String,Int64)` 迁 GC struct
`$GTuple$Str$I64` 需同步改：`gc.rs`（tuple_layouts + 尾部 GC 类型同序约束）、
`chir_codegen.rs`（`TupleNew`/`TupleGet` GC 分支 + `__arr_zip`/`__hashmap_to_array`
按 8/16B 布局读元组需新增 GC 版）、`lower_expr.rs`（元组 `gc_wasm_ty`、map for-in
解构/多返回值/catch 参数二态、安全网放开）。触碰 >3 核心文件，按任务边界本阶段不落地。

单形态试点（阶段 14 建议）：仅对 `HashMap<String,Int64>` 的 for-in `(k,v)` 与
`toArray()` 两条路径单点打开 `$GTuple$Str$I64`；`TupleNew` 发 `struct.new`、
`TupleGet` 发 `struct.get`；`__hashmap_to_array` GC 版直接返回 `$GArr$GTuple` ref。
以「≤3 文件、单形态、带安全网回退」为继续条件，否则维持线性。

---

## 3. 13c —— 示例 / bench

- `tests/examples/gc_iface_itable_dispatch.cj`：四实现（Sq/Rect/Circle/Tri）× 四方法
  （area/perimeter/kind/scale(k)），覆盖直接变量/参数/字段/数组元素/ArrayList 迭代/
  方法链/带参方法七种接收者形态；固定期望 596（默认与 `--gc` 实跑均 596），
  作为 O(1) 派发切换的正确性护栏。
- bench（`run_gc.py --mode std --repeats 2 --workloads churn,mixed,control`，
  原始数据 `work/results_stage13.json`）见 `GC_BASELINE.md`「阶段 13」段。

## 4. 门禁汇总（阶段 13）

- cargo test --lib（RUST_MIN_STACK=33554432）：1813 passed / 0 failed
- system_test 默认：172 PASS / 1 FAIL（gc_set_apis 基线既有 TRAP）/ 11 SKIP
- CJWASM_GC=1 system_test：全 PASS / 0 FAIL
- --gc 确定性：181/181
- 默认路径逐字节（vs /tmp/cjwasm_after_sync24）：181/181 一致（13a 全 gc+proto 门控）
- --gc 产物：171 不变，10 个接口派发程序增量，均实跑正确
- conformance（默认路径）：正 5132/5132、负 19917/20069 —— 不变
