# 阶段 10 —— Any/AnyBox 承载接口值 + 大程序 GC 压测

> 分支 `gc-wasmgc` · 基 HEAD `3bbea3e`（sync #21 ← compat-full@ea6be32） · 2026-11-30
> 运行期口径：wasmtime 51.0.0（本机 `wasm-validate` 1.0.42 对 WasmGC rec group 误报
> `unexpected type form (got 0x4e)`，不可用于 GC 产物判定，一律实跑）。

## 1. 10a —— 接口值经 Any 盒存放/取回

### 表示
- 接口 GC 原型开启（`proto_iface`）时，接口静态类型 = `(ref null $GObject)`。
- `Any` 值在 `--gc` 下是 `$AnyBox` GC struct（`tag` + `v_i32/v_i64/v_f32/v_f64/v_ref`）。
  `box_value_to_any_gc` 按值的实际 wasm 槽类型择族：接口值 `wasm_ty` 为 Ref →
  存 `v_ref`（`$GObject` ref）**直存，无额外装箱**。
- 取回（`is` / `as` / match 类型模式）统一按「全部（传递）实现类 `ref.test` 任一
  命中」判别——wasm 无交叉类型，接口无独立运行期类型；实现类集合由
  `ClassDispatchInfo` 静态确定（自动 proto 安全网保证实现类均为 GC 候选）。
  绑定 `ref.cast $GObject`（接口静态表示）。

### 新增 CHIRAnyTest 变体
- `GcInterface { heap_indices, cast_idx }`：选择子是 Any 盒；盒 `v_ref` 载荷对
  `heap_indices` 逐一 `ref.test`，任一命中；绑定 `ref.cast $GObject`。
- `DirectInterface { heap_indices, cast_idx }`：选择子本身是接口静态 ref
  （`(ref null $GObject)`，非 Any 盒）。
- 消费点：`lower_any_box_is_gc`（is/match 判别）、`lower_any_as_cast_gc`
  （`as` → `Option<接口>` = 可空 `$GObject` ref）、`lower_is_type`（静态接口 ref
  主体的 is）、`chir_codegen` match 绑定/条件发射。

### 配套修正
- `??` 的 GC ref 分支：结果 wasm 类型改取**载荷类型自身的 GC 表示**（可空 ref），
  而非 default 表达式的类型。`(any as Shape) ?? Sq(0)` 的 default 是实现类非空
  具体 ref，旧逻辑会让 else 分支 `RefAsNonNull($GObject)` 与结果类型不符
  （`expected (ref $type), found (ref $type)` 非法 wasm）。默认路径不受影响
  （该分支仅在 wasm_ty 为 Ref 时触发）。
- 示例：`tests/examples/gc_any_iface.cj`。默认与 `--gc` 输出逐行一致
  （`true/false/false/9/true/10/true/t`），覆盖 `is`、match 绑定、无关接口负例。

### 安全网不变
自动 proto 仍要求：全部接口实现类为 GC 候选、无 struct/枚举实现者、无接口默认
方法体（详见 `STAGE9_IFACE_IMPL_DECISION.md`）。

## 2. 10b —— 大程序压测：`probes/b94_m1_textindex.cj`

1043 行文本索引引擎（HashMap 用户键/迭代/闭包/元组密集；默认路径已由 w94c
验证与 cjc 逐字节一致）。

| 项 | 结果 |
|---|---|
| 默认 vs `--gc` stdout | **55 行逐字节一致** |
| `--gc` 多轮确定性 | 4 次运行输出一致；2 轮编译产物一致 |
| GC 覆盖 | 类 `Doc`/`Index`/`Query` → GC struct；`safety scan bad={}` |
| 安全网回退 | `string_gc=false`（程序用 `String.split`，G8c 未实现子集 → 整程序 String 线性）；`HashMap<String,_>` 随键线性；`proto_iface=false`（无接口）。均属设计内回退，非差异 |

结论：首次大程序真实压测通过（输出无差异、无回退致错）；GC 覆盖对象层（类实例
分配/继承/方法派发），容器/String 面仍受 G8c 子集限制。阶段 11+ 可扩展
`String.split` 等 G8c 子集以提升容器 GC 覆盖率。

## 3. 10c —— bench

2 轮中位数，`run_gc.py --workloads strings,mixed,churn,control --mode both
--repeats 2`；原始数据 `.compat-run/gc-bench/work/results_stage10.json`。
8/8 负载完成且与 cjc 一致，线性内存恒 4 页。完整表格见
`.compat-run/gc-bench/GC_BASELINE.md`「阶段 10」段。
