# w92c：extended 口径 S2–S4 残差分析（batch-92）

> 生成：2026-11-30
> 基线：batch-91 收官 @3b3b805；`conformance_extended_latest.jsonl`（29705 行）
> 修正后实现重跑：`/tmp/w92c_ext_fix.jsonl`（同一运行器 `--extended`）
> 只读测试集：`third_party/cangjie_test/Conformance/Compiler/testsuite/src/tests/`
>
> 方法：全量 fail 按首错归类；S2/S3/S4 各按「目录去重 + 负/正混合」抽 24/15/24 个样本，
> 用 cjc 1.0.5 按官方多包布局（测试包 + 各 package 子目录 + 预编译 `utils.assert`
> 提供 `.cjo`）逐个重建编译，实测 accept/reject，与本编译器判定对照。

---

## 0. 结果速览

| 口径 | 基线 pass | 本批 pass | Δ |
|---|---|---|---|
| single 正/负 | 5132 / 19917 | 5132 / 19917 | 0 / 0 |
| extended 总 | 28423 / 28984 | **28431** / 28984 | **+8** |
| — 正例 | 5716 / 5821 | 5723 / 5821 | +7 |
| — 负例 | 22707 / 23163 | 22708 / 23163 | +1 |
| S2 正/负 | 225 / 205 | 231 / 205 | +6 / 0 |
| S3 正/负 | 73 / 29 | 73 / 29 | 0 / 0 |
| S4 正/负 | 43 / 13 | 43 / 13 | 0 / 0 |

> 注：`public package`/`protected package` 文件的 `s_class` 被 `structure_class`
> 的 `_has_package_decl` 正则（只认行首 `package`/`macro package`）分到 S1，故
> `a10`（正）与 `a11`（负）两例的 +1/+1 落在 S1，S2 数字不含它们。

---

## 1. S2/S3/S4 全量 fail 分类

按首错与 negative 标记归类（`S2=221 / S3=90 / S4=75` fail）：

| 类 | S2 | S3 | S4 | 含义 | 判定 |
|---|---:|---:|---:|---|---|
| neg:accepted（负例被接受） | 164 | 54 | 73 | 语义检查缺失，编译通过 | ②大改 |
| pos:package-folding-duplicate | 29 | 5 | 0 | 多包顶层同名被折叠成同一命名空间 → 误报重复/冲突 | ②中改 |
| pos:cross-file-init-order | 14 | 0 | 0 | 跨文件顶层变量初始化顺序被误判「引用后声明」 | ②中改 |
| pos:parser-gap | 9 | 19 | 0 | 语法解析缺口 | ①可修（本批修 6） |
| pos:macro/extension-member | 0 | 4 | 2 | 宏展开/扩展成员解析（`不存在成员`） | ②大改 |
| pos:trace/other | 1 | 6 | 0 | 编译器内部 trace / 其它 | ② |
| pos:other | 5 | 2 | 0 | 杂项（见 §2.3） | 混合 |

**cjc 实测抽样（63 例）：所有 negative 抽样均被 cjc 拒绝（44/44），所有 positive
抽样均被 cjc 接受（19/19）。** 因此本批 fail 全部是我方编译器缺口，**未发现
“官方 runner 口径矛盾”**（无 cjc 与测试期望相反的样本）。唯一的口径近似是运行器
把多包 `@Dependencies` 扁平合并编译，官方 harness 是真实分包（`cjc -p` + `.cjo`）。

---

## 2. 分类证据与修法

### 2.1 ① 包结构/导入解析缺口（可修，本批已修 6 类）

S2 的 9 个 `pos:parser-gap` 全是纯语法问题，cjc 均接受：

| 测试 | 首错 | 本批 |
|---|---|---|
| `06_.../02_interface_modifiers/a02/test_a02_02.cj` | `Interface, 期望: Class` | ✅ 修复 |
| 同上 `a05/test_a05_03.cj` | 同上 | ✅ 修复 |
| 同上 `a11/test_a11_01.cj` | 同上 | ✅ 修复 |
| 同上 `a11/test_a11_02.cj` | 同上（其后命中扩展重复实现） | ⚠️ 解析已过，仍卡 8.1.2(9) |
| `11_.../04_importing_multiple_declarations/a02/test_a02_02.cj` | `As, 期望: RBrace` | ✅ 修复 |
| 同上 `a02/test_a02_03.cj` | 同上 | ✅ 修复 |
| `11_.../06_re_exporting/a06/test_a06_01.cj` | `Package, 期望: struct…` | ✅ 修复 |
| `a_cangjie_grammar_summary/.../annotation/a01/test_a01_01.cj` | `Dot, 期望: struct…` | 未修 |
| `a_cangjie_grammar_summary/.../04_types/a08/test_a08_02.cj` | `Lt, 期望: 语句分隔符` | 未修 |

修法（已落地，见 §4）：
1. **`open interface`**：`6.2.1.2(11)` 允许 `open` 修饰接口（`abstract interface` 仍拒绝）。
   `a02_aux.cj`/`a11_aux.cj` 均写 `public open interface`，cjc 仅告警 “interface member
   implies 'open'”。
2. **`public package a.b`**：`11.1.1` 允许 `public` 修饰包声明（`a10`/`a06` 正例）。
3. **根包 `protected` 拒绝**：`11.1.1` 根包（单段名）不得被 `protected` 修饰（`a11` 负例）。
4. **分组导入别名** `import p1.{AuxTestA0201 as C1, f as f1}`：`11.1.3.4(2)`。
   原 `parse_import` 的花括号分支不识别 `as`；现登记原项名与别名。

S3 的 19 个 `pos:parser-gap` 集中在宏语法（`@` 语句注解 10、`this` 宏体 2、
`var` 宏参数 2、`where` 1、`func` 1、`dot` 2），与宏展开强耦合，非局部可修。

### 2.2 ② 多包命名空间折叠（中改，S2 29 + S3 5 正例）

代表：`03_names.../01_names/a04/test_a04_01.cj` —— 测试包 `a04_01` 与依赖包
`lib_a04_01` 各自定义顶层 `func f`，cjc 接受；本编译器把两个包折叠进单一顶层命名
空间，报 `成员函数 'f' 被重复定义`。同族：`packageName`/`moduleName`/`Check`/
`OBJ`/`Add`/`idFunc` 等跨包同名（29 例 S2 + 5 例 S3 宏展开重复 `main`）。

**修法（建议，>3 文件）**：给顶层声明附加所属 package（identity），符号表按
`(package, name)` 建键，`import` 解析按包限定；codegen 名字修饰带上包名。触及
`sema`（符号表/重载决议）、`ast`（字段）、`codegen`（mangling），工作量大且回归面广。

### 2.3 ② 跨文件顶层变量初始化顺序（中改，S2 14 正例）

代表：`03_.../01_top_level/a02/test_a02_01.cj`（`let strTest1 = str1`，`str1` 在
`@Dependencies` 的 `ext1_a02.cj`），cjc 接受；本编译器按合并顺序 `[test, deps…]`
判定“引用其后声明的顶层变量”，误拒。已核：`a03_05`（负例）**依赖**此检查拒绝，
但其 cjc 真实错误是 `ext_a03_05.cj and test_a03_05.cj might have file circular
dependency`（文件级循环依赖）。因此不能简单跳过该检查（会放行 `a03_05`）。

**修法（建议）**：顶层常量记录来源文件 id，只在同文件内判“先定义后使用”，跨文件
改判文件级依赖环（`ext→test` 与 `test→ext` 成环才拒绝）。需 `ConstDef` 增字段或
`main.rs` 合并时保留文件边界——≥3 文件。

### 2.4 ② 包可见性 / 扩展导出作用域缺失（大改，S2 164 + S4 73 负例）

- S2 负例（164 被接受）：成员无修饰符（包内可见）被跨包访问。cjc 实测报
  `'S' is not accessible in package 'p5'`、`can not access field 'v'`、
  `can not access field 'protectedVar'`。我们合并后不分包，故全部接受。
- S4 负例（73 被接受）：扩展方法的导入/导出作用域。cjc 实测报
  `'myExtendFunc' is not a member of class 'MyClass<Int64>'`、`'test1' is not a
  member of class 'MyClass<Int64>'`——扩展未导出/未导入即不可见（8.6 章）。
  S4 两个正例 cjc 均接受，我们报 `类 'MyClass' 不存在成员函数 'test2'`（扩展成员
  未解析）。

**修法（建议）**：需要包 identity + 声明可见性（public/internal/protected/private）
+ `import/export` 扩展作用域跟踪，属 S4 主题核心，>3 文件、回归风险高。

### 2.5 ② 宏 / 元编程（大改，S3 54 负例 + 19 parser + 4 member）

`14_metaprogramming` 的宏定义/调用/嵌套/作用域。cjc 实测错误如
`macro declaration must be modified with 'public'`、`macro's call and definition
can not in one package`、`undefined macro package`、`unexpected empty parameters
in macro declaration`。宏展开有限是已知限制，非本批范围。

### 2.6 ③ 官方 runner 口径

- 抽样 44 个负例全部被 cjc 拒绝、19 个正例全部被 cjc 接受 → **无期望相反的矛盾样本**。
- 运行器以 `cjwasm <test> <deps…>` 扁平合并多包，等价于退化布局；官方 harness 用
  `cjc -p <pkgdir>` + 预编译 `.cjo`。该差异解释了 S2/S4 的两类约束（包可见性、
  扩展导入导出）为何只能以“合并后不可判定”的形式出现，**不是终局矛盾，而是
  编译器缺包的语义层**。
- 唯一近似正确的“口径”判定是 `a03_05` 的文件循环依赖（见 §2.3）：本编译器用
  “引用后声明”间接拒绝，结论对但原因不同，属脆弱耦合。

### 2.7 「其它」杂项（S2 5 / S3 2）

- `Assert.equals 返回 Unit，不能作为二元算术操作数`（`02_scope_level/a02`）：`w44b`
  启发式在 `a4--` 后接 `Assert.equals(...)` 的多行场景误触发（同文件无其它 `-`+Assert
  形态）；需在 `check_assert_unit_operand` 区分“自减”上下文。
- `赋值类型不匹配: 声明类型 Int64 与值类型 元组`（2 例）：顶层元组解构注解推断。
- `||/&&` 操作数含控制转移、宏递归返回类型等。

---

## 3. 预计剩余可修收益（供 batch-93 规划）

| 优先 | 项 | 文件数 | 预计 extended 增益 | 风险 |
|---|---|---|---:|---|
| P0 | 包可见性 + 扩展导入导出（§2.4） | ≥4 | 164+73 = **237** | 高（需包 identity） |
| P1 | 多包命名空间折叠（§2.2） | ≥3 | **34** | 中高 |
| P2 | 跨文件初始化顺序 + 文件环（§2.3） | ≥3 | **14** | 中 |
| P3 | S3 宏语法/展开（§2.5） | 多 | 73 | 极高 |
| P4 | 解析残项（Dot/Lt/宏 @ 等） | 1–2 | 2–19 | 低（需逐例核对） |

---

## 4. 本批安全修复（≤3 文件，正例零回归）

### 4.1 代码
- `src/parser/decl.rs`
  - `parse_program`：新增 `public package` 分支（复用新辅助函数
    `parse_package_dotted_name`）；`protected package` 增加“根包（单段名）拒绝”校验。
  - 接口分派：`abstract interface` 仍拒绝，`open interface` 放行。
  - `parse_import` 花括号分组项：识别 `as` 别名（原项名+别名一并登记）。
- `src/parser/mod.rs`：4 个单测
  （`test_w92c_public_package` / `test_w92c_open_interface` /
  `test_w92c_import_group_alias` / `test_w92c_protected_root_package_rejected`）。
- `tests/examples/w92c_iface_open_pkg.cj`：`public package` + `open interface`
  回归示例（cjc 与 cjwasm 均输出 `9`）。

### 4.2 门禁
- conformance single：正 **5132/5132**、负 **19917**（不掉）。
- conformance extended：28423 → **28431**（pos +7、neg +1；无 pass→fail 回归，
  逐文件 diff 仅 8 处全部 fail→pass）。
- `cargo test`：lib **1770 passed / 0 failed**（基线 1766 + 新增 4）。
- `./scripts/system_test.sh --no-build`：145 示例全过（含新示例输出 9 匹配）；
  唯一 FAIL 为 `std_test.sh`（worktree 缺 `third_party/cangjie_test` submodule，环境限制）。
- 确定性：新示例两次编译 sha256 一致
  （`6d66e9a1…f7f5e`）。

### 4.3 逐文件增益（fail → pass）
```
P S2 06_class_and_interface/02_interfaces/01_interface_declaration/02_interface_modifiers/a02/test_a02_02.cj
P S2 06_class_and_interface/02_interfaces/01_interface_declaration/02_interface_modifiers/a05/test_a05_03.cj
P S2 06_class_and_interface/02_interfaces/01_interface_declaration/02_interface_modifiers/a11/test_a11_01.cj
P S1 11_packages_and_module_management/01_packages/01_package_declaration/a10/test_a10_01.cj
N S1 11_packages_and_module_management/01_packages/01_package_declaration/a11/test_a11_01.cj
P S2 11_packages_and_module_management/01_packages/03_import/04_importing_multiple_declarations/a02/test_a02_02.cj
P S2 11_packages_and_module_management/01_packages/03_import/04_importing_multiple_declarations/a02/test_a02_03.cj
P S2 11_packages_and_module_management/01_packages/03_import/06_re_exporting/a06/test_a06_01.cj
```
