# GC 阶段 22 评估：G2 打包方案（值 struct / 枚举 GC 迁移 + `Option`/`Result` 搭乘）

> 分支 `gc-wasmgc` · 阶段 22b · 2026-11-30
> 口径：默认路径 = 无 `CJWASM_GC`；`--gc` = `CJWASM_GC=1`（自动安全网）；
> `proto` = 额外 `CJWASM_GC_IFACE_PROTO=1`。本文为**只评估、不改 `src/`** 的打包方案；
> 结论基于源码路径梳理与既有阶段实测（wasmtime 51，`wasm-validate` 1.0.42 对 WasmGC
> rec group 误报不可用）。

## 0. 结论摘要

- **G2 现状**：`gc.rs` 的迁移候选只遍历 `program.classes`（类），**值 struct 与枚举
  一律保持线性表示**（值 struct 为线性字段块 / i32，枚举为线性 tagged 盒，见
  `MIGRATION_MATRIX.md` §1）。`Option<值类型>` / `Result` 因此也只能是线性盒
  （阶段 21b 已论证）。
- **打包范围**：把「值 struct GC 化（G2）」「枚举 GC 化」与「`Option<值类型>` /
  `Result` GC 化」合为一个主题，因为它们共享同一个前置条件——**值语义类型的运行期
  表示从线性块迁到 GC struct ref**。任一单独迁移都会引入第三种混合表示，收益递减。
- **迁移分档建议**：**先值 struct（无引用字段）→ 无载荷枚举 → 单载荷枚举 →
  混合/嵌套枚举 → 引用载荷（String/类/接口/Any）→ 接口实现者（`$IBox$`）与
  `Option`/`Result` 搭乘**。不建议「先枚举后 struct」——枚举变体的载荷布局决策
  （无 union）比 struct 布局复杂，且 `Option<枚举>` 需要两者都就绪。
- **当前不建议立即启动**：动手前必须先闭合三项前置（见 §6）：GC 深拷贝统一抽象、
  容器族 `family_ok/*_gc_shaped` 收敛、`emit_match_gc` 的 Enum/Struct 类型模式
  完整化；否则 G2 会把 17b 深拷贝、G4 容器、proto 装箱的语义缺口放大。
- **体量估计**：全量 G2+（含枚举与 Option/Result 搭乘）约 **1200–1900 行**改动，
  分 5 档、每档独立门禁；首档（无引用字段值 struct）约 250–400 行，可独立验收。

## 1. 范围与「逐 T 登记」定义

**G2 打包 = 对每个具体类型 `T` 决定是否迁移，并产出 GC 类型：**

| `T` 形态 | 是否进入范围 | 登记键 | 备注 |
|---|---|---|---|
| 非泛型值 struct（字段全为标量） | 是（首档） | `Type::Struct(name, [])` | 无接口实现、无 `Any` 字段 |
| 非泛型值 struct（嵌套值 struct 字段） | 是（后续档） | 同上 | 字段递归要求内层已可 GC |
| 非泛型值 struct（String/类/接口/Any 字段） | 是（后续档） | 同上 | 依赖 String/ref 载荷族 |
| 带载荷枚举 / 无载荷枚举 / 混合枚举 | 是（第 2–4 档） | `Type::Struct(enum_name, [])`（与现有枚举 AST 表示一致） | 需变体载荷布局决策 |
| 泛型模板 `Box<T>` | 否 | — | `cd.type_params` 非空 / `name` 无 `$` |
| 泛型单态化实例 `Box$Int64` | **有条件** | mangled 名 | 仅当字段全可 GC 表示；G8c 现仅放行含 `Any` 字段实例 |
| struct/enum 接口实现者 | 是（末档） | `$IBox$<T>` 已装箱 | 迁移后线性载荷变为 GC ref，解包路径改 |
| `Option<T>` / `Result<A,B>` | 搭乘 | `Type::Option` / `Type::Result` | 载荷族迁移后自动升级为可空 ref/专用 GC struct |
| 异常类继承树 | **否（红线）** | — | 经线性 `__exc_val` 槽传递，不能存 GC ref（R2） |

「逐 T 登记」落在 `gc.rs::build_gc_type_map`（现 `for cd in classes` 的类循环之后追加
struct 与 enum 两段），并以 `gc_types.type_of(&Type)` / `gc_wasm_ty()` 作为唯一查询面
（现有 class 已如此），确保 lowering 与 codegen 两端索引同序一致。

## 2. 值 struct / 枚举的 GC 表示候选

### 2.1 值 struct
- 表示：GC `struct $S { field0: t0, field1: t1, … }`，非空 typed ref `(ref $S)`。
  与现有 class struct 同构，去掉 `$vtable`/RTTI 头（值 struct 无 RTTI；接口实现者的
  装箱头由 `$IBox$` 承担）。
- 字段族：标量直接映射；嵌套值 struct 字段选**内联展开**（值语义、无额外分配）或
  **GC ref 字段**（更简单但每次赋值需深拷贝到新对象）——建议内联展开以保持值语义与
  无额外分配，代价是递归布局函数（复用 `chir_codegen.rs::build_class_layout` 的
  递归形态）。
- 值语义：`let b = a` / 传参 / 返回 / 容器插入都必须**构造副本**；与线性世界的
  `copy_struct_value_typed` 对应，但副本分配走 `struct.new` + 逐字段 `struct.set`
  （嵌套引用字段按 17b 口径深拷贝）。

### 2.2 枚举
- wasm GC 无 sum type / union，枚举变体载荷宽度与类型不统一，三选一：
  - **(a) 单一 struct + 最宽载荷槽**：`{ tag: i32, p_i32: i32, p_i64: i64, p_f: f64,
    p_ref: anyref }`。布局浪费、字段族溢出需转义，`Option<枚举>` 简单。
  - **(b) 每变体独立 GC struct + 公共父 `$EnumBase`**：`ref.test`/`ref.cast` 天然区分
    变体，载荷类型精确；但 `match` 需按变体 ref.test，`is/as` 需子树判定，且无载荷
    变体也必须是对象（不再是内联判别值）。
  - **(c) 维持线性 tagged**（当前）。
- 建议 **(b)**：与 WasmGC 子类型模型最契合，且 `is E` / `case v: 变体` 可复用
  `ref.test`；代价是枚举值不再有「内联判别值」形态，所有枚举都会分配。
- **w108a 的相关性**：方案 A 把 class RTTI id 迁到 `[128, …)`、枚举判别值保持在
  `[0, 128)`，使「class 对象头」与「枚举盒头」在**线性混排派发**中天然分流。若枚举
  整体迁为 GC struct（方案 b），这条「头判别值分流」退化为 `ref.test`；在此之前，
  阶段 22a 已确认新基址在 `--gc` / `--gc+proto` 下行为正确（见 §5 与迁移矩阵）。

## 3. 波及面（按子系统）

### 3.1 深拷贝（值语义）
- 现有点位：`copy_struct_value_typed`、`copy_enum_box_value`、`copy_option_payload_value`、
  `copy_container_payload_value`（w106c）、17b 接口实现者深拷贝（`$IBox$.payload`）。
- G2 后：这些助手需按「目标表示」分流——GC struct 副本用 `struct.new` + 递归 `struct.set`；
  线性副本维持现状。**必须先抽出统一的「按类型复制值」抽象**（输入源 ref/线性指针 +
  目标表示），否则五处会各写一套。
- 风险：值语义 copy 在 GC 下仍产生分配，`Option<值 struct>` Some 构造、容器插入、
  函数传参都会走深拷贝，可能放大 bench 分配量（当前三负载非其热点）。

### 3.2 容器族
- `gc.rs` 的 `collect_*` / `scan_type_containers`（递归载荷）、`family_ok` /
  `*_gc_shaped` 判定、数组元素/映射键的 GC 形态开关，全部以「载荷是否 GC ref」为条件。
  值 struct/枚举迁 GC 后，`Array<值struct>` / `Array<枚举>` / `HashMap<枚举,V>` 等
  从线性元素数组变成 ref 元素数组，键的哈希/相等需按 GC 值语义（`struct.get` 逐字段位型）。
- 现有 21a 的 `Option<ref>` 墓碑（`entry.hash == -1`）是「GC 键族」的先例；G2 需要把
  枚举/值 struct 键族纳入同一键族判定，并重验哈希/相等助手。
- `Array<值struct>` 的元素写是「存储点值拷贝」（18a/w106c）的 GC 对应——需新增
  `array.set` 前的 GC 深拷贝。

### 3.3 安全网（linear leak / 回退）
- 现安全网：GC ref 落入线性槽（值 struct 字段等）→ 整程序回退；`allow_any_box`
  （值 struct 含 Any 字段时 Any 盒回退）；`group_ok`/`field_ok` 定点；
  `unsafe_names`；泛型单态化排除；异常继承树强制线性。
- G2 后，值 struct/枚举本身成为 GC ref，原先「值 struct 字段保持线性 → 允许混合」
  的假设改变：这类安全网的**触发面与粒度**都要重写（例如值 struct 字段现在也是 ref，
  线性泄漏检测点减少，但 GC 类型登记面增大）。
- 风险：安全网从「按类型名回退」转向「按字段族回退」，一个不可迁移字段可能连累整棵
  嵌套树；需沿用 `field_ok` 的定点算法并保证与 class 树判定一致。

### 3.4 `match` 读取与 `is/as`
- 线性：`emit_match`（MATCH_SAVE 存线性内存，读 `ptr+offset`）；GC：`emit_match_gc`
  （`struct.get`）。
- 值 struct 模式（`case S { f }`）与枚举变体模式（`case A(x)`）在 GC 下需新增字段/载荷
  读取路径；带载荷枚举若采用方案 (b)，变体绑定 = `ref.cast $Variant` + `struct.get`。
- 阶段 22a 已发现并修复：`emit_match_gc` 对 `CHIRAnyTest::Enum` 尚未实现（落到
  `_ => 常量`），目前仅覆盖 `is`/`as` 的 Enum 路径；G2 前必须补齐 `emit_match_gc`
  的 Enum/Struct 类型模式。
- `is`/`as`：值 struct 无子类型关系，`is` 可编译期常量折叠；枚举 `is E` 在 GC 下
  = `ref.test` 枚举根/变体（方案 b），阶段 22a 已为「接口 ref 主体 → `$IBox$` 装箱
  枚举」补了 `ref.test` 路径，可作为方案 (b) 的实现模板。

### 3.5 代码生成类型段与布局
- `chir_codegen.rs`：类型段按固定顺序发射（`$GObject` → class structs → `$IBox$` →
  `$AnyBox` → arrays → String），G2 需插入值 struct/枚举类型并保持 lowering/codegen
  索引同序；`build_class_layout` 已递归，值 struct 布局可复用，枚举变体 struct 需
  新增布局表。
- `optimize_chir` 穿透 typed ref 的风险（PLAN R1）与 `insert_cast_if_needed` 误插
  ref↔i32 cast（R5）在值 struct/枚举迁 GC 后覆盖更大面，需回归。

## 4. `Option` / `Result` 搭乘路径

- `Option<T>`：`T` 迁 GC ref 后，`Option<T>` 自动复用现有「可空 typed ref」分支
  （`lower_option_some` 的 `ValType::Ref` 检测 + `option_heap_index`），Some = 该 ref
  本身（**构造时深拷贝**），None = `ref.null $T`。无载荷枚举若迁 GC，`Option<枚举>`
  同理；`Result<A,B>` 两变体载荷类型不同，更适合「专用 GC struct（tag + 两个可空
  ref 字段）」或「每变体独立 struct（方案 b）」。
- 21a 的「`Option<ref>` 键墓碑」与 20a 的「`Option<接口>` Some 装箱」路径在 G2 后
  语义不变，但需重验键族判定（§3.2）。

## 5. 与阶段 22a（方案 A）的关系（迁移前必须成立的现状事实）

- w108a 把 **class RTTI type-id 基址迁到 `ENUM_DISC_LIMIT`（=128）**，class id 恒
  `>=128`、带载荷枚举盒 head 判别值恒 `<128`，线性混排派发不再依赖 w106b 的歧义保护。
- GC 侧消费点已逐点对齐（阶段 22a）：`gc_any_test_for_type` 的 `GcLinearClass`
  `accepted_ids` 由 `(i+1)` 改为 `class_type_id(i)`；`upper` 侧其它 type-id 消费者均经
  `class_type_id` / 按名查表，无残留 `+1`。
- **对 G2 的含义**：只要枚举仍保留线性盒形态（G2 尚未迁移），class/枚举混排的正确性
  由「class id ≥128 / 枚举判别值 <128」保证；一旦枚举迁为 GC struct（方案 b），
  `is/as`/派发改走 `ref.test`，此不变量仅对「未迁移的线性枚举安全网」保留。

## 6. 迁移分档与前置门禁

### 前置（Phase 0，必须先做，非 G2 本体）
1. **GC 深拷贝统一抽象**：把五处 linear 拷贝助手收敛为「按目标表示复制值」，
   并提供 GC struct 递归副本。
2. **`emit_match_gc` 完整化**：补齐 Enum 类型模式（Any 盒 I32 载荷判别 + 绑定）与
   Struct 模式；阶段 22a 仅补了 `is`/`as`。
3. **容器族收敛**：`family_ok/*_gc_shaped` 对「值 struct/枚举作为元素/键」给出统一判定，
   避免 G2 时每族单独开洞。
4. **R5/R1 回归网**：确保 typed ref 不被误 cast、`optimize_chir` 不穿透。

### 分档（每档独立可验收，互不阻塞默认路径字节）
| 档 | 内容 | 预估 | 验收 |
|---|---|---:|---|
| G2-1 | 无引用字段、非泛型值 struct → GC struct；构造/读写/传参/返回/局部 | ~250–400 行 | struct 示例全过；`--gc`/`--gc+proto` system_test 全 PASS；默认路径字节零变化 |
| G2-2 | 无载荷枚举 → GC tagged struct（方案 b 根类型） | ~200–350 行 | enum 示例；`is/as/match`；conformance 否认断不回归 |
| G2-3 | 单载荷枚举 → 每变体 GC struct + 父类型；`case V(x)` 变体绑定 | ~300–500 行 | 带载荷枚举派发示例；w108b 系列在 `--gc` 下输出 = cjc |
| G2-4 | 混合枚举 + 嵌套值 struct 字段 + 引用载荷（String/类/接口/Any） | ~300–500 行 | 容器/深拷贝示例；bench mixed 不回归 |
| G2-5 | 接口实现者（`$IBox$`）整合 + `Option<值类型>`/`Result` 搭乘 | ~250–400 行 | g18/g19/g20/g21 全过；`Option<枚举>` 值语义 = cjc |

每档门禁统一口径：`cargo test --lib` 0 failed；`system_test` 默认/`--gc`/`--gc+proto`
全 PASS（`gc_set_apis` 基线 TRAP 除外）；确定性默认+`--gc` 0 nondeterministic；
conformance 正 5132/5132、负 ≥19917；bench churn/mixed/control 无回归；默认路径
wasm 逐字节不变（仅当档位显式改变默认行为时例外，需逐例归因）。

## 7. 风险登记

| 风险 | 说明 | 缓解 |
|---|---|---|
| 值语义回归 | GC 副本与线性副本语义不一致（别名/嵌套） | Phase 0 统一深拷贝抽象；17b 用例回归 |
| 混合表示爆炸 | 同一 `T` 在线性/GC 两态并存，分支面翻倍 | 逐档推进，安全网按「字段族」而非「类型名」定点 |
| 分配放大 | 值语义 copy 每次分配，bench 变差 | 首档先测 churn/mixed；若回归则暂停后续档 |
| `match` 缺口 | `emit_match_gc` Enum/Struct 未实现 | Phase 0 补齐后再启动 G2 |
| 泛型单态化 | `Box$Int64` 等迁移产生非法 wasm（G8c 历史） | 维持现有排除，仅放行字段全 GC 可表示实例 |
| 异常红线 | 异常对象经线性槽传递（R2） | 异常继承树永久线性，不进 G2 |

## 8. 结论

1. **G2 打包可行但前置未就绪**：阶段 22 只做**评估与方案落地**，不改 `src/`。
2. **推荐路线**：Phase 0 三项前置 → G2-1 值 struct（无引用）→ G2-2/3 枚举 → G2-4
   嵌套/引用 → G2-5 `Option`/`Result` 与 `$IBox$` 整合。
3. **不推荐**「先枚举后 struct」或「一次性全量」：前者让枚举布局决策过早耦合，后者
   放大深拷贝/容器/安全网缺口。
4. **触发条件**：待 compat 轨道闭合容器/`Option` 值语义缺口、且 bench 出现值类型
   分配/线性内存压力时，再以实测数据启动 G2-1。
