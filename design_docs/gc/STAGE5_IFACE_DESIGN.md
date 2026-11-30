# STAGE 5b —— 接口类型的 WasmGC 表示评估（设计为主）

> 生成：2026-11-29 · 分支 `gc-wasmgc`（阶段 5）· 基线 `bee830c` + 同步 #16（compat@182825d）
> 结论摘要：**当前接口值保持线性表示**；迁移到 GC ref 需要「全类 GC + 共同根类型 + 接口
> 静态槽 anyref 化」三件事同时成立，风险中等偏高。建议阶段 7 以「单接口 + 单实现类 +
> 单调用点」最小原型验证后再全量，阶段 5/6 不做原型（本阶段只交设计）。

---

## 1. 现状（事实核对，源码位置）

### 1.1 值表示

- 接口类型的值 = **线性 i32 对象指针**（指向实现者对象的线性布局首地址）。
  - 类的线性布局：`[type-id:i32 @0][$vtable:i32 @?]…`（`needs_vtable` 恒真，w66b）；
  - 实现接口的类**整体排除**出 GC 候选：`src/chir/gc.rs` 定点 `group_ok` 中
    `cd.implements.is_empty()`（注释「接口（implements 非空）仍整体排除（决策 b）」）。
    因此实现类字段全部线性存放（对象/字符串/容器均按线性表示），接口变量里不可能出现
    GC ref，表示自洽。
  - 实现接口的 struct（`struct_impls`）同样是线性值（带独立 type-id 命名空间 10001+）。

### 1.2 派发

`src/chir/lower_expr.rs:build_virtual_dispatch_args`（24400+ 行）：

1. 收集静态类型（接口/基类）的全部实现候选 `(type_id, func_idx, key)`；
2. 全部候选解析到同一函数 → 直接静态调用；
3. `distinct.len() >= 2`：
   - 接收者 wasm 类型是 **GC ref** → `ref.test` 链（G7，深→浅，最浅兜底）；
   - 否则 → `load(obj+0)` 读 RTTI type-id，按 `if (tag == id)` 链静态调用各实现；
4. w89a：接口无类/struct 候选时按「唯一枚举实现者」静态回退（枚举无 RTTI 头）；
5. 缺省：静态回退到接口自身的默认方法（`build_virtual_dispatch` 返回 None → 通用路径）。

### 1.3 与 GC 的其他交互

- `Any` 装箱（`$AnyBox`）在 GC 下是 anyref；接口值进入 `Any` 槽目前按线性盒处理，
  依赖「接口实现类整体线性」这一前提。
- `Array<接口>`、`Option<接口>`、类字段为接口类型：均按线性容器/字段处理；
  `is_linear_container_of_string` 等安全网扫描到接口实现类的 String 会整程序回退 String。
- 已知缺口记录：G9/G8b 报告与 `docs/gc-wasmgc/REPORT.md §6` 均把「接口类型仍线性」
  列为最大剩余 GC 覆盖缺口。

---

## 2. 候选方案

### 方案 A：胖指针 `{ref, itable}`（2 字表示）

接口值 = `struct { obj: (ref null $Object), itable: (ref $ITable$Iface) }` 的 **值**（或
线性 2 槽）。派发 = `call_indirect(itable.slot)`。

- 优点：派发 O(1)；接口方法表可分接口生成。
- 缺点/代价：
  - 接口值不再是单 wasm 值：全部函数参数/返回/局部/字段/数组元素/元组元素都要改 2 槽约定，
    与现有「一值一 wasm 槽」的 CHIR lowering 全面冲突（`ValType` 无法表达多值）；
  - 需要新增 itable 类型族与类型索引编排（与四表同序约束冲突）；
  - 与线性代码互操作（接口变量与具体类指针互相赋值）需要拆/合包。
- 结论：**不采用**（工作量 ≫ 收益，破坏 CHIR 单值不变量）。

### 方案 B：GC 对象 + 共同根类型 + `ref.test` 派发（推荐方向）

- 前提 1：实现接口的类和 struct 允许进入 GC 候选（去掉 `implements.is_empty()` 排除）；
  实现类本身已具备「每类加 vtable 头」的线性兼容布局，GC struct 布局也恒加头（w66b），
  字段偏移已一致。
- 前提 2：所有 GC 类共享一个**共同根堆类型**（`$GObject`，空 struct 或抽象）：
  `gc_wasm_ty(接口类型) = (ref null $GObject)`。类 struct 的 `super_type` 链若已有父类
  保持不变，`$GObject` 作为**接口值的静态堆类型**而不是真实 supertype —— wasm 侧允许
  把 `(ref $Sub)` 传给 `(ref $GObject)` 仅当 $GObject 是真实 supertype 链上的祖先；
  因此更稳妥的做法是让**所有类继承树根**显式 `extends $GObject`（异常类除外，仍线性）。
- 前提 3：派发直接复用 G7 `ref.test` 链，无需 itable；接口方法的 `this` 形参类型
  从 i32 改为对应 GC ref（类方法已是如此）。
- 前提 4：接口静态槽（局部/字段/参数/返回/容器元素）统一 anyref 化，遇实现 struct
  （线性）时要么把 struct 也 GC 化，要么在接口值入槽时装箱（`$IfaceBox`）。
- 优点：不新增值形态；派发路径已实现（G7）；类型安全由 wasm 校验兜底。
- 缺点/风险：
  - `ref.test` 线性扫描候选数（大接口族退化为 O(n) 派发，可后续加 itable 字段优化）；
  - 实现 struct 与实现类混合的接口变量必须二选一表示（struct GC 化或装箱），
    这是最大的语义分叉点；
  - 「接口实现类整体线性」是现有安全网的隐含前提，放开后需要重扫全部
    `is_linear_container_of_string` / `mark_unsafe_ty` / `$AnyBox` 假设。

### 方案 C：统一装箱 `$IfaceBox { kind, payload }`

接口值 = `(ref $IfaceBox)`，payload 为 anyref（类）或 i32 盒（struct/枚举）。

- 优点：类/struct/枚举三种实现者统一表示；接口静态槽单值不变。
- 缺点：每次接口赋值至少一次分配（热点路径）；`is`/`==` 需解箱；调用多一次载荷解引用。
  作为方案 B 的兜底（仅对 struct/枚举实现者装箱）更合理。

---

## 3. 推荐路线与最小原型

**推荐：方案 B 为主，方案 C 仅用于 struct/枚举实现者的「接口值装箱」。**

最小原型（阶段 7，建议 1–2 天）边界：

1. 一个新接口 `trait Shape { func area(): Int64 }` + 一个实现类 `class Sq <: Shape`；
2. `--gc` 下该类进入 GC 候选（临时白名单，不改全局 `group_ok`）；
3. `let s: Shape = Sq(3); println(s.area())`：
   - `Shape` → `(ref null $GObject)`（仅原型内单根特殊处理）；
   - 派发走 G7 ref.test 链；
4. 验证 wasmtime 校验通过 + 输出与默认路径一致 + 默认路径字节不变。

原型通过后再评估全量迁移成本；不通过则确认阻塞点（共同根/多接口继承）并回退设计。

---

## 4. 迁移清单（全量，若原型通过）

| # | 位置 | 改动 |
|---|---|---|
| 1 | `src/chir/gc.rs` `group_ok` | 放行 `implements` 非空类（含 `struct_impls` 的 struct 策略） |
| 2 | `src/chir/gc.rs` GC 类型段 | 新增 `$GObject` 共同根；类 struct `super_type` 根挂接；异常树保持线性 |
| 3 | `gc_wasm_ty` | 接口类型 → `(ref null $GObject)`；`Option<接口>`/`Array<接口>` 相应登记 |
| 4 | `lower_expr` 变量/参数/返回 | 接口静态类型标注的局部声明/传参/返回按 ref 发射（多数已有 `gc_wasm_ty` 通路） |
| 5 | `build_virtual_dispatch_args` | 接口接收者统一走 G7 ref.test 链；删除线性 type-id 分支对接口的依赖 |
| 6 | 字段存取 `FieldGet/FieldSet` | 接口字段在 GC 类中为 anyref 槽；线性类路径不变 |
| 7 | `$AnyBox` / 容器安全网 | 接口值进入线性槽的扫描与回退规则重写（接口值不再是 i32） |
| 8 | 接口默认方法 / 泛型接口 | 默认方法 `this` 形参 ref 化；D17 泛型 itable 派发改 ref.test |
| 9 | 枚举实现接口 | 枚举仍线性（无 RTTI 头）→ w89a 静态回退保留；混合实现族需装箱 |

## 5. 风险与工作量

- 风险：中高。主要不在派发（G7 已就绪），而在**表示一致性**：接口值静态槽一旦是 ref，
  所有把它当 i32 的既有代码（安全网、Any 盒、线性容器、打印、默认方法）都要同步；
  一处遗漏即 wasm 校验失败（可测，不致命）。
- 工作量粗估：共同根 + 类放行 ≈ 1.5–2 天；接口静态槽 anyref 化 + 安全网重写 ≈ 2–3 天；
  struct/枚举装箱与 D17 泛型接口 ≈ 1–2 天；全量门禁（system_test/conformance/bench）≈ 1 天。
- **阶段 5/6 建议**：保持接口线性，先完成 String 全 GC 化与异常消息 GC 化（阶段 6 既定），
  再按 §3 最小原型启动接口迁移，避免两条表示线同时变动导致安全网不可判定。

## 6. 决策

- 本阶段（5b）**只交设计**，不做原型：接口线性表示是当前多条安全网（String/Any/线性容器）
  的隐含前提，改动窗口应与阶段 6 的 String 全 GC 化串行，而非并行。
- 阶段 7 首个动作：按 §3 最小原型验证「共同根 + G7 派发」可行性。
