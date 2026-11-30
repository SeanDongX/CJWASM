# 阶段 17a：线性默认路径「接口默认方法 + 多实现者」静态误派发（诊断）

> **状态**：仅诊断，本阶段不修复（属 compat 轨道缺陷；GC 分支默认路径有逐字节红线，
> 禁止在 `gc-wasmgc` 上改 `src/` 的该行为）。建议在 compat 轨道以 batch-103 P1 修复。
>
> 复现用例：`tests/examples/gc17_default_misdispatch.cj`（因默认路径会失败，不加入
> `scripts/system_test.sh` 的示例段）。

## 1. 现象

接口 `I` 提供默认方法 `f()`（无覆写时返回 100）。两个 **struct** 实现者：

- `struct Sq <: I` **不覆写** `f`，应走接口默认实现 `I.f` → 100；
- `struct Rect <: I` **覆写** `f` → 返回字段 `w`。

经接口静态类型 `I` 的值分别调用 `a.f()`（`a: I = Sq(7)`）与 `b.f()`（`b: I = Rect(5)`）。

### cjc（正确，本机版本）

```
100
5
105
```

### 线性默认路径 `cjwasm gc17_default_misdispatch.cj`（实际，错误）

```
7
5
```

`a.f()` 被**误派发到 `Rect.f`**：把 `Sq` 值当作 `Rect` 传入，`Rect.f` 读字段 `w` 的偏移
（`Rect` 首字段），而 `Sq` 首字段是 `s`=7，于是读出 7。第二行 `b.f()`（接收者恰为 `Rect`）
偶然正确。返回 105 在正确路径。

### 三模式实测（`/tmp/gc17_target/release/cjwasm`）

| 模式 | `a.f()` | `b.f()` | 结论 |
| --- | --- | --- | --- |
| 默认（无 `--gc`） | 7 | 5 | **错误**（误派发到 Rect.f） |
| `--gc` | 7 | 5 | **错误**（普通 `--gc` 同样未挂 supers） |
| `CJWASM_GC_IFACE_PROTO=1 --gc` | 100 | 5 | 正确（proto 路径已挂 supers） |
| cjc（参考） | 100 | 5 | 正确 |

即：缺陷存在于 **默认路径与普通 `--gc`**；仅接口 GC 原型（`proto_iface`）正确。
与 `MIGRATION_MATRIX.md` §6 第 3 条一致。

### 触发条件（精确）

误派发需要 **≥2 个 struct 实现者，且其中至少一个覆写了该方法**：

- 若只有 `Sq`（无覆写者），`cands` 为空 → 走静态回退 `resolve_class_method("I","f")`
  命中 `I.f` → **正确**；
- 若另一实现者是 **class**（如 `class A <: I` 覆写 / 不覆写），class 的 supers 在
  `src/chir/lower.rs:2933` **无条件**登记接口 → 两候选都在 → 走 type-id if-chain → 正确；
- 只有当「未覆写的实现者是 struct」且「另有实现者覆写」时，struct 的 supers 缺接口
  → 该 struct 无候选 → 只剩覆写者候选 → 单 distinct 静态直调 → 误派发。

## 2. 根因（file:line）

调用链：接口静态类型上的方法调用 → `build_virtual_dispatch_args` 收集候选 →
单 distinct 优化为静态直调。

1. **接口未并入 struct 的 `supers`（默认路径门控）**
   `src/chir/lower.rs:3006`
   ```rust
   // 阶段 16a（仅接口 GC 原型）：把实现接口并入 struct 的 supers …
   if gc_types.proto_iface {
       for (sname, iface) in &struct_impls {
           let ss = class_dispatch.supers.entry(sname.clone()).or_insert_with(Vec::new);
           …
       }
   }
   ```
   默认路径 / 普通 `--gc` 下 `gc_types.proto_iface == false`，`supers["Sq"]` **不含 `I`**。
   （对比：class 的接口登记在 `src/chir/lower.rs:2933` 处无条件执行。）

2. **struct 候选解析对 `Sq` 返回 `None`**
   `src/chir/lower_expr.rs:26841` 起，接口静态类型的 struct 候选合并循环在
   `src/chir/lower_expr.rs:26891` 调用：
   ```rust
   if let Some((fi, key)) = self.resolve_class_method(s, method, arity) {
       struct_cands.push((sid as i64, fi, key));
   }
   ```
   `resolve_class_method`（`src/chir/lower_expr.rs:26492`）自 `Sq` 起沿
   `class_dispatch.supers` BFS，`supers["Sq"]` 无 `I` → 查不到 `I.f` → 返回 `None`
   → `Sq` **不产生候选**，只有 `Rect.f` 一个候选。

3. **单 distinct 优化把虚派发降为静态直调**
   `src/chir/lower_expr.rs:27023`
   ```rust
   if distinct.len() == 1 {
       // 所有候选解析到同一实现：直接静态调用（无需读 tag）。
   ```
   此时 `cands` 只剩 `Rect.f` → `distinct.len()==1` → 直接静态调用 `Rect.f`，不再按
   运行期 type-id 分派。运行期值为 `Sq` 时仍以 `Rect.f` 处理 → 读错字段偏移 → 输出 7。

## 3. 与 GC 路径 16a-0 修复的对照

16a-0 的修复点在 **默认方法合成函数的接收者表示**（不是本缺陷的同一处）：
`src/chir/lower_expr.rs:6311-6320`（`receiver_target`：合成函数 `I.f` 不在 sema
`type_ctx.functions`，`param_tys` 为空；此时若接收者已是 GC typed ref 则保持 ref，
否则被默认标成 I32 → 后续虚派发按线性 tag 读头部 → 非法 wasm）。该修复让 **proto
路径下经接口值调用默认方法** 的 wasm 合法并正确派发。

本 17a 缺陷发生在 **更上游的候选收集**：struct 的 `supers` 未挂接口导致候选缺失，
与 16a-0 的接收者类型修正互不重叠。16a 的 `proto_iface` supers 挂接（`lower.rs:3006`）
从根上修好了 proto 路径；默认路径因为字节级门禁保留了缺陷。

`supers` / `struct_impls` / 默认方法合成函数的关键登记点：

- `src/chir/lower.rs:2983-3002`：`struct_impls` 由 `program.structs` 的 constraints 收集、排序去重后存入 `class_dispatch.struct_impls`（无条件）。
- `src/chir/lower.rs:3003-3013`：**仅在 `proto_iface` 下**把接口并入 struct `supers`（缺陷门控）。
- `src/chir/lower.rs:2933`：class 的接口并入 `supers`（无条件，故 class 实现者不受影响）。
- `src/chir/lower.rs:1273-1330`：接口默认方法 `I.f` 合成为顶级函数（首参 this）——这是 struct 候选缺失时必须能解析到的目标。
- `src/chir/lower_expr.rs:26492`：`resolve_class_method` 沿 `supers` BFS 解析（本缺陷由此处找不到 `I.f`）。

## 4. 修复方案草案（compat 轨道，batch-103 P1）

**方案 A（推荐，最小改动）**：把 `src/chir/lower.rs:3006` 的 `if gc_types.proto_iface`
门控去掉，使 struct→接口并入 `supers` 与 class **同样无条件**执行。语义上这只影响
「struct 实现接口」时 `resolve_class_method` 的可达性：让未覆写者能解析到接口默认方法，
候选集齐全 → 恢复 type-id 分派。

- 改动面：`src/chir/lower.rs` 一处（删除条件包裹，约 8 行缩进）；无新函数。
- 风险点：`is_subtype(struct, iface)` 变真会影响 `is`/`as` 与部分 dispatch 选择——
  需在 compat 侧跑全量 system_test + conformance 复核（struct 的 `is I` 语义本就应为真，
  但历史上依赖其为假的路径需逐一确认，重点 `is/as` 与唯一实现者静态回退）。

**方案 B（更保守，局部兜底）**：保留门控，在 `src/chir/lower_expr.rs:26891` struct 候选
循环内，当 `resolve_class_method(s, …)` 为 `None` 时，检查 `s` 是否直接/间接实现
`static_cls` 且 `static_cls` 声明了该方法默认体，命中则以 `I.method` 作为候选。
改动局限在派发候选收集，不改变全局 `is_subtype`；但需要在 lowering 内复制一部分
接口继承链遍历逻辑。

**字节门禁影响（必然）**：两种方案都会改变默认路径字节——只对「struct 实现者依赖接口
默认方法」的程序生效（当前为误派发程序）。这些程序正确性由 cjc 对照保证；其余程序
字节不变。因此该项修复 **属 compat 轨道**，应在 compat 树完成并跑 compat 的
conformance/system_test 字节门禁，再由 GC 侧 sync 带入（届时 GC 侧对应地去掉
`proto_iface` 特判，使默认与 proto 行为趋同）。

**建议**：batch-103 P1；优先方案 A（根因最小），以方案 B 作回退。

## 5. 结论

- 缺陷真实存在且可稳定复现（struct 实现者 + 接口默认方法 + 另一覆写实现者）。
- 根因单一：`src/chir/lower.rs:3006` 的 `proto_iface` 门控使默认路径 struct 缺接口
  supers，叠加 `src/chir/lower_expr.rs:27023` 的单 distinct 静态直调优化。
- GC 侧无回归：本阶段不改 `src/`，默认路径逐字节门禁不受影响（见 GC_BASELINE 阶段 17 段）。
- 该缺陷为 compat 轨道问题，修复方案与字节影响已给出，移交 batch-103。
