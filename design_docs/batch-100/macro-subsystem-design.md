# 宏子系统设计（第一期）— @Derive 展开

批次：batch-100 / w100a。基线：`a9d1c20`（batch-99 收官）。

## 1. 现状盘点（基线 a9d1c20）

CJWasm 的「宏」目前只有**语法面**，没有展开器：

| 位置 | 现有能力 | 缺口 |
|---|---|---|
| 表达式/语句位 | `Expr::Macro { name, args }`（`src/parser/macro.rs`），`@Assert/@Expect/@PowerAssert/@AssertThrows` 有实参文法校验 | 不展开，仅为占位表达式 |
| 声明位 | `skip_optional_attributes`（`src/parser/mod.rs:573`）整体跳过 `@Name` / `@Name[...]` / `@Name(...)`，记录少数元数据（`@C`/`@When`/`@Annotation`；`@Derive[..., Equatable, ...]` 仅置 `last_attr_derive_equatable`） | 不展开，声明行为与有无宏一致 |
| 字段/形参位 | **无**：遇到 `@DeriveExclude` 等直接报「意外的 token: At，期望: 字段名/参数名」 | 语法接受 + 语义记录 |
| 类型级派生标记 | `EnumDef.derives_equatable` 一处，仅用于放宽 `==` 检查（`src/sema/mod.rs:35844`）与泛型约束判定 | 不生成任何方法体；StructDef/ClassDef 无此信息 |

因此 17 个 `std/deriving/*` 用例分两类失败：10 例解析期在字段/形参位拒绝 `@`；
7 例编译「成功」但只是宏被忽略（假通过，被 `KNOWN_SKIP` 拦截）。

## 2. 语法面

官方（cjc 1.0.5）宏调用形式在本期关心的三种：

1. `@Name`          —— 无实参（如 `@Deprecated`、`@Test`）
2. `@Name[args]`    —— 方括号属性/类型实参（如 `@Derive[ToString]`、`@DeriveOrder[b, a]`、`@Assert[validator]`）
3. `@Name(expr...)` —— 圆括号实参（如 `@Expect(a, b)`、`@UnittestOption[Bool](x, "d")`）

并在**四种语法位置**可出现：

| 位置 | 例 | 本期处理 |
|---|---|---|
| 声明位（类型/函数/成员） | `@Derive[ToString] struct S` | 已有跳过；新增：识别 `@Derive` 列表与 `@DeriveOrder` |
| 字段/属性位 | `@DeriveExclude let b = "2"`、`@DeriveInclude prop b: String` | **新增**：窄口径接受派生类属性（不改变 `@C` 等既有校验） |
| 形参位（构造器形参） | `S(@DeriveExclude let b: Int)` | **新增**：窄口径接受 `@DeriveExclude` |
| 语句/表达式位 | `@Expect(x, y)` | 已有 `Expr::Macro` 解析 |

**设计取舍**：字段/形参位只接受派生相关的三个名字
（`DeriveExclude` / `DeriveInclude` / `DeriveOrder`），其它 `@Name` 保持原诊断/原路径。
这样不会无意中把 `@C` 等负例（如类成员上 `@C` 应报错）变成假通过。

## 3. 展开时机

**解析后、sema 前，在解析器内部完成**（不新增独立 pass，不改 AST 结构体）：

- 解析器在 `parse_struct_with_visibility` / `parse_enum_with_visibility` 入口
  `take` 本声明的 `@Derive` 列表与 `@DeriveOrder`（避免上一声明状态泄漏：
  `@Derive` 状态原先只在遇到下一个 `@` 时才重置）。
- 在函数体解析结束、`StructDef`/`EnumDef` 构造并返回前，调用
  `expand_derives_*` 生成**合成的 `Function` AST 节点**，推入
  `pending_struct_methods`（最终在 `parse_program` 末尾 drain 进 `program.functions`）。

选择「合成 AST 函数」而非「直接发 CHIR」的理由：
1. 复用既有方法解析/注册链路：方法名 `TypeName.method`、首形参 `this: TypeName`
   与手写 `func TypeName.method(this: T, ...)` 完全一致，`func_indices`、
   `tostring_func_idx_for`、`lower_operator_method`、接口派发等全部自动生效；
2. 语义检查（字段存在性、类型）对合成节点同样生效，错误信息与用户代码一致；
3. 展开产物就是「声明」，符合宏「编译期展开为声明/代码」的官方语义，
   便于第二期（@Test/@Assert 族）沿用。

## 4. 展开产物规格（对照 cjc 1.0.5 实测）

golden（`cjc 1.0.5` 实测，见 `/tmp/w100a_test/golden.cj`）：

```
S(a: 1, b: 2)          # struct: TypeName(field: value, ...)
SEmpty()               # 空 struct
SArray(xs: [1, 2, 3], s: hi)   # Array<String> 字段走数组 ToString；String 不加引号
E.E1                   # enum 无载荷：EnumName.Variant
E.E2(7)                # enum 单载荷：EnumName.Variant(v)
E.E3(1, z)             # enum 多载荷：EnumName.Variant(v1, v2)
true/false/true        # Equatable: == / != 按字段逐项比较
```

### 4.1 `@Derive[ToString]` — 合成 `T.toString(this: T): String`

- **struct/class**：
  - 参与字段 = 实例字段（`!is_static`）按声明顺序，剔除 `@DeriveExclude`，
    再按 `@DeriveOrder[...]` 重排（未列出的字段排在后面，保持声明序）；
  - 再追加 `@DeriveInclude` 的属性（实例 prop，按声明序），格式 `name: value`；
  - 生成 `Interpolate([Literal("T("), "f1: ", this.f1, ", ", ..., Literal(")")])`。
  - 空字段集 → `"T()"`。
- **enum**：
  - `match (this) { case V => "T.V" ; case V(p1, p2) => "T.V(${p1}, ${p2}") }`；
  - `@DeriveInclude` 的实例 prop 追加为 `, name: value`；
  - 载荷的字符串化沿用插值规则（String 不加引号、Array 打印 `[a, b]`、数值十进制）。
- 若用户已定义 `T.toString`，跳过合成（不重复定义）。

### 4.2 `@Derive[Equatable]` — 合成 `T.op_eq` / `T.op_ne`

- `func T.op_eq(this: T, o: T): Bool { this.f1 == o.f1 && this.f2 == o.f2 ... }`
- `func T.op_ne(this: T, o: T): Bool { !(this.f1 == o.f1 && ...) }`
- 参与字段同 ToString（不含 prop，排除 `@DeriveExclude`）。
  cjc 语义：Equatable 派生按字段逐项 `==`；空字段 → `true` / `false`。
- enum 的 `==` 沿用既有 `EnumDef.derives_equatable` 路径（枚举无载荷/载荷按变体序比较），
  不再合成 `op_eq`（避免与既有 lowering 的枚举相等路径冲突）。

### 4.3 `@Derive[Hashable]` — 本期不展开（记录为已知限制）

`hashCode` 需与 `std.deriving` 的 `hash(...)`/`DefaultHasher` 数值口径逐位一致
（wyhash 变体、字段写入顺序、类型标签），单文件口径下无 std 实现可对照，
本期不合成，`@Derive[Hashable]` 仅保留现状（不报错、不生成），相关用例继续 `KNOWN_SKIP`。

### 4.4 不展开的名字

`@Derive[Comparable]` / `[Arbitrary]` / `[Shrink]` 等继续只做语法跳过
（需要 `compare`/`arbitrary`/`shrink` 成员生成与 std 依赖，超出第一期）。

## 5. 风险与门禁

- **假通过风险**：字段位接受 `@DeriveExclude/Include/Order` 后，`diagnostics-*.cj`
  这类「cjc 因派生误用而拒绝」的负例可能从「解析拒绝」变成「编译成功」。
  处置：这些文件仍留在 `KNOWN_SKIP`；同时 conformance 正/负例门禁必须零回归
  （`run_conformance.py` positive 5132 不掉、negative ≥19917）。
- **状态泄漏**：`@Derive` 列表须在类型解析入口 `take`，否则后一声明会继承前一声明的派生。
- **主构造器字段初始化**：基线 `S1(let b: Int) {}` 的成员参数赋值与字段默认值
  未正确落地（`primary.cj` 运行期仍错），与宏展开无关；本期不回退该用例到可执行口径，
  只在编译口径评估。
- **确定性**：合成函数按声明序生成，不依赖 HashMap 迭代。

## 6. 落地清单

1. `src/parser/mod.rs`：新增 `last_attr_derives: Vec<String>`、`last_attr_derive_order: Option<Vec<String>>`；
   `skip_optional_attributes` 收集 `@Derive[...]` 全量名单与 `@DeriveOrder[...]` 顺序。
2. `src/parser/decl.rs`：`MemberModifiers` 增加 `derive_exclude/include` 标志；
   `parse_member_modifiers` 窄口径消费派生类成员属性；构造器形参位消费 `@DeriveExclude`；
   struct/enum 解析入口 `take` 派生信息、字段循环时记录排除/包含/顺序，末尾调用展开。
3. `src/parser/macro.rs`（或 decl.rs 内新 helper）：`expand_derives_to_string` /
   `expand_derives_equatable`，构造 `Function` AST。
4. 单测：`src/parser/` 内新增「`@Derive[ToString]` 生成 1 个 `T.toString`」、
   「`@DeriveExclude` 字段不进表达式」、「`@Derive[Equatable]` 生成 op_eq/op_ne」。
5. 示例：`tests/examples/w100a_derive.cj`（显式 init 形态，cjc/cjwasm 逐字节一致）。
6. 探针：`b100_derive_*.cj` 若干，cjc 与 cjwasm 输出 IDENTICAL。

## 7. 落地结果（w100a 实测）

### 7.1 已实现

- 解析器接受 `@DeriveExclude` / `@DeriveInclude` / `@DeriveOrder`（字段/属性/形参/成员位，窄口径）。
- `@Derive[ToString]`：struct/class（class 目前未展开）、enum（含载荷）合成 `T.toString`，
  支持 `@DeriveExclude`、`@DeriveInclude`、`@DeriveOrder`；实测与 cjc 1.0.5 逐字节一致。
- `@Derive[Equatable]`：struct 合成 `T.op_eq` / `T.op_ne`，逐字段 `==`，`@DeriveExclude` 生效。
- 单测：`src/parser/macro.rs` 新增 3 例（合成 toString / exclude 生效 / op_eq+op_ne）。

### 7.2 与 cjc 对照（IDENTICAL）

| 探针 | 覆盖 | 结果 |
|---|---|---|
| `b100_derive_tostring_struct.cj` | struct（Int64/String/Array 字段、负数字段）、`println(obj)` | IDENTICAL |
| `b100_derive_tostring_enum.cj` | enum 无载荷/单载荷/三载荷 + `@DeriveInclude` prop | IDENTICAL |
| `b100_derive_equatable.cj` | `==`/`!=`、`@DeriveExclude` 字段、空 struct | IDENTICAL |

`tests/examples/w100a_derive.cj`：cjwasm 与 cjc 均输出 `9`。

### 7.3 std 残差（诊断）

- `std/deriving` 17 个 `KNOWN_SKIP` 中，`primary.cj` / `statics-ok.cj` / `tostring_test.cj`
  现在**编译成功**（此前 10 例为「意外的 token: At」）。
  用去掉这 3 个 skip 的 run_std 副本实测：pass 1420→1423、deriving 15→18、fail 0。
  （`run_std.py` 在 `.compat-run/`，不入补丁；需主会话把这 3 项从 `KNOWN_SKIP` 移除。）
- 仍未展开：`@Derive[Comparable]` / `[Hashable]` / `[Arbitrary]` / `[Shrink]`，
  故 `equatable_test.cj` / `hashable_test.cj` / `arbitrary_*` 等仍失败/跳过。
- 已知限制 ①：主构造器成员参数赋值/字段默认值在基线本身未正确落地
  （`S1(let b: Int){}` 运行期 b 读到 0），`primary.cj` 虽编译通过但运行期仍错，与宏无关。
  因此本批**不**将 `primary.cj` 移出 skip。
- 已知限制 ②：`"${派生对象}"` 插值仍被 sema 的「需实现 ToString 接口」检查拒绝
  （`obj.toString()` 与 `println(obj)` 已工作）；因需放宽 sema 存在负例回归风险，本批不改。

### 7.4 门禁

- conformance：positive 5132/5132（不掉）、negative 19917/20069（持平基线）。
- std：1420 pass / 0 fail / 21 skip（rate 100.0，与基线持平；3 项可 unskip 见 7.3）。
- `cargo test --lib`：1819 passed / 0 failed（含新增 3 例）。
