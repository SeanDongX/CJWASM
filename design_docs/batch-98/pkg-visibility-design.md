# w98b：包可见性语义层设计（batch-98）

> 基线：batch-97 收官 @c1f9975；本文对应 w98b。
> 数据源：`.compat-run/extended-s234-analysis.md`、`conformance_extended_latest.jsonl`、
> `third_party/cangjie_test/.../tests/`（只读）、cjc 1.0.5 实测（官方分包布局）。

## 0. 结论速览

- extended S2/S4 的 237 个负例（S2 164 + S4 73）当前全部被接受；根因不是单点 bug，
  而是**扁平合并模型丢失了「声明 → 所属包」与「引用 → 所在包」两条边**。
- 代码库已存在 `pipeline::check_cross_package_visibility`（w86b），它已具备
  顶层名/继承/成员三张表与 `accessible*` 判定，但**四个数据缺口**让绝大多数
  负例漏检：
  1. struct 普通字段解析默认 `Public`（应为 internal，2.1.10.4(8)）；
  2. 类名形式主构造的成员变量参数不生成 `cls.fields`（注释明确），可见性只存在
     `InitDef.member_param_vis`，成员表未读取；
  3. struct/enum 成员函数存于 `program.functions`（`Type.method` 前缀全名），
     成员表只索引了 `ClassDef.methods`；
  4. `collect_member_accesses` 只认 `ConstructorCall/StructInit/Call` 直接链和
     `let v = Ctor(...)` 绑定，不认 `Type.member`（静态/限定访问）、
     `Type<T>.member`、注解类型绑定 `let v: T`、赋值目标 `obj.f = v`、形参。
- S4（扩展导入/导出，8.6）需要独立的「扩展导出面」模型（`ExtendDef` 无 visibility，
  可见性由被扩展类型 + 泛型约束的最低可见性决定，8.6.1(2)），本批不落地，
  给出设计与数据（§5）。

## 1. cjwasm 现行包模型

- `Program` 只有**一个** `package_name`；`pipeline::merge_programs` 把多文件合并为
  一个 `Program`，`package_name` 取第一个非 None 值；各声明 Vec 直接 `extend`。
  → 合并后**无法区分哪个声明来自哪个包**。
- 单文件/多文件路径：
  - `cjwasm <a.cj> <b.cj>...`：`cmd_compile` 的 `multi_explicit` 路径，逐文件
    `parse_file_ast`（不校验）→ `units: Vec<(path, Program)>` →（w86b）
    `check_cross_package_visibility(&units)` → `merge_programs` → `finalize_program`。
  - conformance extended 运行器正是 `cjwasm <test> <deps...> -o out`（不加
    `--check-packages`），所以 w86b 有执行窗口；S2/S4 负例漏检是数据缺口而非未触发。
  - `--check-packages` 只在显式请求时做「同目录单包/包名=目录/循环 import/入口唯一」
    （`check_multi_file_packages`），与可见性正交。
  - cjpm `build -p` 走 `pipeline::compile_files_to_wasm`/`cjpm`，多文件同样扁平合并。
- 结论：**包 identity 必须在 merge 之前、以 `units` 为粒度消费**（即沿用 w86b
  的 pre-merge 结构），不能依赖合并后的 AST。

## 2. 官方分包布局与规则（S2/S4 实测）

官方 harness：依赖包分别 `cjc -p <pkgdir> --output-type=staticlib` 产出 `.cjo`，
测试包再 `cjc <test>.cj --import-path <depdir>` 编译。实测（/tmp/pv1、/tmp/pv2）：

| 场景 | cjc 结果 |
|---|---|
| `import p5.S`，`struct S {}`（无修饰） | `'S' is not accessible in package ...` |
| `public struct S { let v = 1 }`，跨包 `S().v` | `can not access field 'v'` |
| `public struct S {}`（无显式主构造），跨包 `S()` | 接受（隐式构造器随类型可见） |
| `public struct T { T() {} }`，跨包 `T()` | `no matching constructor for call 'T'` |
| `public struct U { public U() {} }`，跨包 `U()` | 接受 |
| 类主构造成员参数 `protected var x`，跨包非子类 `obj.x` | `can not access ...` |

规则（cjc 1.0.5 / 规范 11.1）：

- **11.1.1 internal 默认**：无修饰顶层声明与成员仅本包（含子包，见 §4）可见。
- **11.1.2 public**：导出面 = public 声明 + 其 public 成员；跨包可直接使用，
  但仍需 `import`（见 §3 规则 R2）——未 import 的 public 名字在别的包里是
  “undeclared identifier”。
- **11.1.3 protected**：跨包仅对子类可见（成员）；顶层 protected 实测跨包可访问
  （w86b 已按此放宽）。构造器的 protected 对子类可见。
- **private**：仅声明体/文件内，跨包必拒绝。
- 扩展导出（8.6.1(2)）：直接扩展随被扩展类型的包导出，导出级别 = 被扩展类型 +
  泛型约束中**最低**可见性；跨包使用扩展成员要求扩展被导出**且**被 import。

## 3. 检查点（声明→所属包→可见性→导出面）

输入：`units: &[(path, Program)]`（parse 后、merge 前）。每单元得
`pk = package_name`（None/default ⇒ 根包），并建四张表：

1. **顶层声明表** `name -> [(pkg, vis, kind, sealed)]`（类/结构/接口/枚举/函数/常量/
   类型别名）。→ 跨包引用非 public 顶层名（R1）、import 非 public 项（R1'）。
2. **成员表** `(type, member) -> [(pkg, vis)]`：字段 + 方法 + 属性访问器基名 +
   **`InitDef.member_param_vis` 合成的成员变量**（类名形式主构造）+ struct/enum
   存于 `functions` 的 `Type.method` 全名成员 + 扩展方法。→ 跨包成员访问（R3）。
3. **构造器表** `type -> [ctor_vis]`：`ClassDef.init/inits`、`StructDef.inits` +
   `primary_ctor_visibility`（无显式主构造时隐式构造器随类型可见性）。→ 跨包
   构造（R4）。
4. **导入表**（每单元）：`import a.b.C [as X]` / `import a.b.{C, D as E}` /
   `import a.b.*`。模块前缀未知，用已知包名做后缀对齐切分出 `(包, 项)`；
   `items` 中别名与原名都登记（parser 已合并）。→ 导入门控（R2）。

规则：

- **R1 跨包引用非 public 顶层名**：引用文件包 pk，被引名字全部候选声明均在
  别的包且 `!accessible(vis)` → 拒绝。（w86b 已有，保留）
- **R1' import 非 public 项**：显式 `import pkg.Item` 且 Item 在 pkg 非 public →
  拒绝（即使未使用；a03_02 族）。
- **R2 导入门控**：引用名字 X 若声明于别的包，且 X 既非本包声明、非内建、非局部
  绑定 → X 必须是本文件导入表里的名字（原名/别名），或经由覆盖该声明包的
  `import pkg.*`。否则拒绝（a02_03 “非导入 public 函数不可用” 族）。
  细则：同名多包声明时，只要有任一候选包被导入即可；跨包限定路径 `pkg.Item`
  视为已导入。
- **R3 跨包成员访问**：`(类型, 成员)` 的接收者类型可静态判定（构造链、`let v: T`、
  `let v = Ctor(...)`、`Type.member` 静态访问、赋值目标 `obj.f = v`、形参注解），
  且该成员的所有候选声明都在别的包且不可见（`Public` 可见；`Protected` 仅子类；
  `Internal/Private` 仅同包/子包）→ 拒绝。
- **R4 跨包构造**：`Call/ConstructorCall` 目标是别的包的类型时，构造器可见集
  必须至少有一个从 pk 可达（public；protected 仅子类；internal/private 仅子包）。
  无显式构造器的 public struct/class 视为隐式构造器随类型可见。

全部规则仅在 **≥2 个不同包名**且非 vendor/非 out-of-scope 章节（15/14/13 章）
时启用；单包多文件、单文件、std 编译零影响（沿用 w86b 门限）。

## 4. 域边界（避免误伤）

- **子包**：`a.b` 的 internal 对 `a.b.c` 可见（`is_sub_or_same` 已有）。
- **vendor/std**：`std/utils/sys/os/...` 包不入表、不判定。
- **同名遮蔽**：局部/形参绑定优先（`bound` 集合）；同名多包声明任一可达即放行。
- **is_builtin**：预声明类型/函数跳过。
- **out_of_scope**：13/14/15 章（FFI/宏/并发）维持不判定。
- **import 后缀对齐**：模块前缀（`@Module mn`）不入 `package_name`，故以已知包名
  后缀匹配切 `(package, item)`；无法对齐的 import（std 等）跳过。

## 5. 落地拆分

本批（≤4 文件，sema/pipeline 为主）：

1. `src/parser/decl.rs`：struct 普通字段默认 `Public → Internal`（2.1.10.4(8)；
   仅一处 `.unwrap_or`；public 显式前缀不受影响）。
2. `src/sema/mod.rs`：扩 `collect_member_accesses`（静态/限定 `Type.member`、
   注解绑定、赋值目标、形参）+ 新 `collect_ctor_calls`（构造点名字）；
   新增 `collect_imported_names`（import 表切分）。
3. `src/pipeline.rs`：`check_cross_package_visibility`
   - 成员表补 `InitDef.member_param_vis`、struct/enum 的 `functions` 成员；
   - 构造器表 + R4；导入表 + R1'/R2；
   - 保持既有 R1/继承规则与门限不变。
4. 单测 + `tests/examples/w98b_pkg_visibility.cj`（cjc 同输出）。

下一批（S4，8.6）：

- `ExtendDef` 增有效导出可见性（由 target + constraints 最低可见性推导，或
  sema 期计算缓存）；跨包成员表把扩展方法按「是否导出 + 是否 import」过滤；
  实现 8.6.1(2)/(3)、(8.6.2) 导入导出作用域，覆盖 S4 73 负例。
- 可选：多包命名空间折叠（S2 正例 29 + S3 5）需要符号表按 `(package, name)` 建键，
  与本文的包 identity 表同源，可作为后续统一改造。

## 6. 验收

- extended S2/S4：仅 fail→pass，正例（S2 225 / S4 43）不掉。
- conformance single：正 5132 不掉、负 ≥19917。
- `cargo test` lib ≥1795、0 failed；示例段全过；新示例两次编译 sha256 一致。

## 7. 本批实测结果（w98b 落地后）

| 口径 | 基线 @c1f9975 | 本批 | Δ |
|---|---|---|---|
| single 正/负 | 5132 / 19917 | 5132 / 19917 | 0 / 0 |
| extended 总 pass | 28431 | **28533** | **+102** |
| extended 正例 | 5723 / 5821 | 5723 / 5821 | 0 |
| extended 负例 | 22708 / 23163 | 22810 / 23163 | **+102** |
| S2 负例 | 205 / 369 | **305 / 369** | **+100** |
| S4 负例 | 13 / 86 | 15 / 86 | +2 |
| S2 正例 | 231 / 282 | 231 / 282 | 0 |
| S4 正例 | 43 / 45 | 43 / 45 | 0 |

逐文件 diff（`/tmp/ext_final.jsonl` vs 基线 jsonl）：**fail→pass 110、pass→fail 0**。

数据缺口修复对应（§0）：
1. struct 普通字段默认 internal → a08_02 等 9 例；
2. 类名形式主构造成员参数可见性（`InitDef.member_param_vis`）→ a14 16 例；
3. struct/enum 成员函数（`functions` 全名）+ 静态/限定/注解绑定/赋值目标/形参
   接收者推断（全局类型名集合）→ 05 章 a05、03 章 a02_08、a01_15 等；
4. 构造器可见性 + 位置实参区间 → a26/a30/a39/a40/a41 约 20 例；
5. struct/enum `<: I` 约束作为父类型（parser 存于 constraints）→ a01/a06 sealed/
   internal 接口 16 例；
6. 泛型约束上界、显式泛型实参、局部类型标注计入引用 → a01_14..17；
7. import 门控（保守版）与“默认根包不可从具名包隐式访问”→ a01_04/a02_03/a03_02。

其他门禁：`cargo test --lib` 1805 passed / 0 failed；`system_test.sh --no-build
--no-std-test` 153 PASS / 0 FAIL / 9 SKIP；新示例两次编译 sha256 一致。

剩余（下批）：S4 扩展导入/导出（8.6）73 负例为主体；S2 残差约 64（import 别名
冲突 8、数组公共父类型/== 3、re-export 与组导入解析缺口、扩展实现 sealed 接口等）。

