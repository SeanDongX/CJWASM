# w100b — S3 54 + S1 13 负例逐例分类 + 可修项落地

基线：batch-99 收官 `a9d1c20`（clone 重建二进制 sha256 与主树完全一致：
`3dce30fe…d47250`）。判定口径来自 `.compat-run/run_conformance.py --extended`
的 `s_class`（`structure_class()`：14_metaprogramming 或含宏标记 → S3；无 package
声明的 complex-main → S1）。

cjc 证据：Cangjie Compiler 1.0.5 (cjnative)，`SDKROOT=MacOSX14.4.sdk`，
`DYLD_LIBRARY_PATH=…/darwin_aarch64_cjnative`，对每个用例按 `@Dependencies`
递归展开后 `cjc <test> <deps…> -o /tmp/…` 实测。

> 口径差异说明：任务描述 S1 负例 13，`.compat-run/conformance_extended_latest.jsonl`
> 中确为 13；但用同一基线二进制重跑得到 S1 负例 fail = **12**。差集唯一项为
> `11_packages/…/a11/test_a11_01.cj`（`protected package a`），重跑中稳定拒绝
> （连续 5 次均 `语法错误: 根包不能被 protected 修饰（11.1.1）`），旧记录应为一次
> 超时/抖动。故本文按 **S1=13（含该项）** 逐例分类，其中 1 项当前已 pass。

---

## 1. 分类框架

| 类别 | 含义 |
|---|---|
| ① | sema 诊断规则缺口（CJWasm 放行了 cjc 拒绝的程序；可修） |
| ② | 官方诊断歧义 / 规范声明为实现定义（终局，记录 cjc 证据） |
| ③ | 宏相关（宏定义/展开/宏包布局），移交 w100a |

---

## 2. S3（54 例）— 全部 ③（宏相关，移交 w100a）

S3 桶按构造即“14_metaprogramming 或含宏标记”，54 例无一超出宏语义面：

- `14_metaprogramming/…` 共 **42** 例：宏定义合法性（`macro` 必须 public、
  参数表空白/过多、缺函数体）、宏调用实参、宏包可见性（宏包里不得 `public`）、
  嵌套/递归宏展开出的非法声明等。
- `06_class_and_interface/…/class_body/a12/` 共 **12** 例：`@Dependencies:
  macro_defs.cj`（`macro package ml`），测试体用 `@MalformedFunction(foo)` 之类
  宏，要求“宏展开为非法 classMemberDeclaration”被拒（6.1.1.4(12)）。

cjc 首错分布（54 例）：

| 数量 | cjc 首错 |
|---:|---|
| 27 | `error: found more than one package declaration for the package` |
| 6 | `error: unexpected parameters for macro invocation here` |
| 2 | `error: unexpected empty parameters in macro declaration` |
| 2 | `error: cannot use 'public' on func declarations in a macro package` |
| 1 | `error: macro declaration must be modified with 'public'` |
| 1 | `error: body of macro 'macroName' is missing` |
| 1 | `error: expected ';' or '<NL>', found '='` |
| 1 | `error: too many parameters in macro declaration` |
| 1 | `error: expected declaration, found 'a'` / `found literal '5'` / `found '}'` |
| 1 | `error: macro declaration must be defined in macro package` |
| 1 | `error: cannot use 'public' on class/struct/enum/interface/var declarations in a macro package`（各 1） |
| 1 | `error: package name with macro should be consistent in the same package.` |
| 1 | `error: expected '(' after 'if', found 'cond'` |
| 1 | `error: can not find package 'aux_macros_01'` / `'pkgA'` |

> 注：`found more than one package declaration` 中相当一部分是“把宏包 aux 与测试
> 本体的 package 声明一并交给 cjc”产生的驱动层现象；其成因仍完全落在宏包布局/
> 宏展开，不影响 ③ 归类。CJWasm 侧这些用例被“接受”的根因是**宏展开未实施/不完整**
> （无法把宏展开为非法声明，自然无从拒绝），属 w100a 的宏面。

结论：S3 54 例**零 ①、零 ②**，全部 ③ 移交 w100a。

---

## 3. S1（13 例）

### 3.1 `04_expressions/23_assignment_expressions/a30/`（11 例）— ① 已修

断言 4.23(30)：多元赋值 `(l, …) = (r, …)` 中右值元组每个元素类型须为左值对应
位置类型或其子类型。11 例全部是“元素类型不匹配却编译通过”。cjc 首错均为
`error: mismatched types`，典型：

```
error: mismatched types
 ==> …/a30/test_a30_026.cj:33:14:
33 |     (v, _) = (1.0f64, 1)
   |      ~       ^^^^^^^^^^^ the expression has type 'Tuple<Float64, Int64>'
   |      can not assign 'Float16' with 'Float64'
```

三处相互独立的根因（均在 `src/sema/expr_check.rs`）：

- **A. 跨文件类型别名未解析**：aux `type Tuple = (Int64, Int64)` 已合并进
  `program.type_aliases`，但 `ty_of_ann` 只认 `type_names`（class/struct/enum/
  interface 名），别名声折叠为 `Struct("Tuple",[])→Unknown`，逐元素检查对
  `Unknown` 早退放行。影响 028/049/065/069/084。
- **B. 带后缀浮点字面量丢失确定类型**：`check_expr` 把 `FloatSuffixed`/`Float32`
  统一折叠为可适配任意浮点的 `FloatLit`，故 `1.0f64 : Float64` 可赋给 `Float16`。
  影响 026（及 Object 靶的下述浮点例）。同类不一致：`static_expr_to_ty` 把
  `f16` 误并入 `Float32`。
- **C. `Object` 标注折叠为 Unknown**：`ty_of` 的 `Struct(name,[])` 兜底无
  `Object` 臂，`var v: Object` 得 `Unknown`，任何值都可赋。影响 030/031/034/091/100
  （cjc：`cannot convert an integer/floating-point literal to type 'Class-Object'`
  或 `mismatched types`）。

### 3.2 `03_names_scopes…/a09/test_a09_07`（1 例）— ② 实现定义

断言 3.3.2.2(9) 明言：“The detailed analysis depends on the implementation of the
compiler and is not specified in the specification.” 该例靠 `gInt1 = C1.sVar`
与 `S1.sVar = gInt1` 构造**跨文件全局初始化顺序环**。cjc 首错：

```
error: aux_test_a09_07.cj and test_a09_07.cj might have file circular dependency
```

这是 cjc 的保守启发式（"might"），非规范强制。CJWasm 未实施跨文件初始化顺序
环检测而放行，属规范允许的实现差异，归 ②，不修。

### 3.3 `11_packages…/a11/test_a11_01`（1 例）— ① 已有规则（当前 pass）

`protected package a`：根包不能被 internal/protected 修饰（11.1.1）。cjc：
`error: root package can only modified by 'public'`。CJWasm 已实现
（`语法错误: 根包不能被 protected 修饰（11.1.1）`），重跑稳定 pass；仅旧 jsonl
一次抖动记为 fail。无需改动。

---

## 4. 落地修复（① 类，3 项；改动 1 个源文件）

全部在 `src/sema/expr_check.rs`：

1. **A — `ty_of_ann` 解析跨文件类型别名**：新增 `Type::Struct(name,[])` 且
   `alias_types` 含 name 的分支，经 `resolve_alias_type`（带环保护）展开后递归
   求 `ty_of_ann`；无法推进（别名环）时保守回退。
2. **C — `ty_of_ann` 将 `Object` 视为类层根类型**：`Struct("Object",[]) →
   Ty::User("Object")`，参与名义可赋值性（值类型/String 被拒、class 实例通过）。
   仅改 `ty_of_ann`（标注路径），不动全局 `ty_of`，控制影响面。
3. **B — 带后缀浮点字面量具确定类型**：`check_expr` 中 `Float32 → Float32`、
   `FloatSuffixed(F16/F32/F64) → Float16/Float32/Float64`；无后缀 `Float` 仍为
   可适配 `FloatLit`。同步修正 `static_expr_to_ty` 的 `f16→Float16`（原误并入
   Float32，会误判 `1.0f16` 运算符返回类型的复合赋值合法例）。

效果：a30 十一例由“接受”变为拒绝；合规形态（同类型多元赋值、别名同类型赋值、
class 实例赋 Object、`1.0f16` 复合赋值）不误伤。

新增回归：
- `tests/examples/w100b_sema_strict.cj`（合法形态示例，确定性 sha256 一致）。
- `tests/w100b_chir.rs`（6 个单测：三条负例单测 + 跨文件别名正/负 + 示例编译）。

### 改动文件（≤3）
- `src/sema/expr_check.rs`
- `tests/w100b_chir.rs`（新增）
- `tests/examples/w100b_sema_strict.cj`（新增）

---

## 5. 门禁结果

最终二进制（clone 内 `CARGO_TARGET_DIR=/tmp/w100b_target cargo build --release`）实测：

### 5.1 conformance（`run_conformance.py --extended`，单次覆盖 single + extended）

| 口径 | 指标 | 基线 a9d1c20 | 本次 |
|---|---|---:|---:|
| single | positive | 5132/5132 | **5132/5132（100%，不掉）** |
| single | negative | 19917/20069 | **19917/20069（99.2%，≥19917）** |
| extended | pass | 28592/28984 | **28603/28984（98.7%）** |
| extended | negative | 22869/23163 | **22880/23163（+11）** |
| extended | positive | 5723/5821 | 5723/5821（不变） |
| S1 | negative | 2543/2555 | **2554/2555（+11，100%）** |
| S3 | negative | 29/83 | 29/83（不变，均 ③） |

逐文件对比（29705 条）：**fail→pass 恰 11 条**（全部为 a30 十一例），
**pass→fail 0 条**。

### 5.2 单测

- `cargo test --release --lib`：**1816 passed, 0 failed, 1 ignored**（≥1813）。
  期间发现并修正 w16a 一处由 f16 字面量确定类型暴露的运算符返回类型推断
  不一致（`static_expr_to_ty` 的 `f16→Float32` 误并入），见 §4.3。
- `cargo test --release --test w100b_chir`：**6 passed, 0 failed**。
- 全量 `cargo test --release`：lib 1816 + compile_test 631 + 各 chir 集成测试
  （含 `w100b_chir` 6）**全部 ok，0 failed**。

### 5.3 确定性 + 正例 cjc 对照

- 新增示例 `tests/examples/w100b_sema_strict.cj` 两次编译 sha256 一致：
  `86e7beaf63cba5743e4d3401c8ef8413aead6be925063a3bcba9fbd5367d3fb5`。
- 该示例 `cjc 1.0.5` 编译通过（仅 unused 变量 warning），确认是合法仓颉程序。

---

## 6. 移交与后续

- **③ S3 54 例 → w100a**：宏定义/调用/宏包（含 a12 的“宏展开为非法声明”）。
  这些用例“被接受”的根因是 CJWasm 宏展开未实施/不完整，非 sema 诊断规则问题。
- **② a09_07**：跨文件全局初始化顺序环，规范实现定义，CJWasm 不检测可接受。
- **a11_01**：已有规则，重跑稳定 pass；旧 jsonl 记录的 fail 为抖动。

---

## 附录：逐文件 cjc 证据

（`cjc:` 后为实测首错行；全部 67 例）

### S3（54）— ③ 宏相关

- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_02.cj` — cjc: `found more than one package declaration for the package`
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_03.cj` — 同上
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_04.cj` — 同上
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_05.cj` — 同上
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_06.cj` — 同上
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_07.cj` — 同上
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_08.cj` — 同上
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_09.cj` — 同上
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_10.cj` — 同上
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_11.cj` — 同上
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_12.cj` — 同上
- `06_class_and_interface/01_class/01_class_definition/04_class_body/a12/test_a12_13.cj` — 同上
- `14_metaprogramming/02_macros/01_macro_definition/a01/test_a01_02.cj` — `macro declaration must be modified with 'public'`
- `14_metaprogramming/02_macros/01_macro_definition/a01/test_a01_05.cj` — `unexpected empty parameters in macro declaration`
- `14_metaprogramming/02_macros/01_macro_definition/a09/test_a09_01.cj` — `body of macro 'macroName' is missing`
- `14_metaprogramming/02_macros/01_macro_definition/a10/test_a10_01.cj` — `expected ';' or '<NL>', found '='`
- `14_metaprogramming/02_macros/01_macro_definition/a14/test_a14_01.cj` — `unexpected empty parameters in macro declaration`
- `14_metaprogramming/02_macros/01_macro_definition/a14/test_a14_02.cj` — `too many parameters in macro declaration`
- `14_metaprogramming/02_macros/02_macro_invocation/a01/test_a01_02.cj` — `found more than one package declaration…`
- `14_metaprogramming/02_macros/02_macro_invocation/a01/test_a01_03.cj` — `expected declaration, found 'a'`
- `14_metaprogramming/02_macros/02_macro_invocation/a01/test_a01_04.cj` — `expected declaration, found literal '5'`
- `14_metaprogramming/02_macros/02_macro_invocation/a02/test_a02_02.cj` — `found more than one package declaration…`
- `14_metaprogramming/02_macros/02_macro_invocation/a03/test_a03_03.cj` — `expected declaration, found '}'`
- `14_metaprogramming/02_macros/02_macro_invocation/a14/test_a14_02.cj` — `unexpected parameters for macro invocation here`
- `14_metaprogramming/02_macros/02_macro_invocation/a14/test_a14_03.cj` — 同上
- `14_metaprogramming/02_macros/02_macro_invocation/a14/test_a14_04.cj` — 同上
- `14_metaprogramming/02_macros/02_macro_invocation/a14/test_a14_05.cj` — 同上
- `14_metaprogramming/02_macros/02_macro_invocation/a14/test_a14_06.cj` — 同上
- `14_metaprogramming/02_macros/02_macro_invocation/a14/test_a14_07.cj` — 同上
- `14_metaprogramming/02_macros/02_macro_invocation/a22/test_a22_02.cj` — `found more than one package declaration…`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a01/test_a01_09.cj` — `found more than one package declaration…`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a02/test_a02_02.cj` — `macro declaration must be defined in macro package`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a03/test_a03_02.cj` — `cannot use 'public' on class declarations in a macro package`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a03/test_a03_03.cj` — `cannot use 'public' on struct declarations in a macro package`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a03/test_a03_04.cj` — `cannot use 'public' on enum declarations in a macro package`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a03/test_a03_05.cj` — `cannot use 'public' on interface declarations in a macro package`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a03/test_a03_06.cj` — `cannot use 'public' on func declarations in a macro package`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a03/test_a03_07.cj` — `cannot use 'public' on var declarations in a macro package`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a04/test_a04_02.cj` — `cannot use 'public' on func declarations in a macro package`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a06/test_a06_02.cj` — `found more than one package declaration…`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a07/test_a07_03.cj` — `package name with macro should be consistent in the same package.`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a08/test_a08_02.cj` — `found more than one package declaration…`
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a09/test_a09_02.cj` — 同上
- `14_metaprogramming/02_macros/03_macro_scope_and_import/a09/test_a09_03.cj` — 同上
- `14_metaprogramming/02_macros/04_nested_macros_and_recursive_macros/a05/test_a05_02.cj` — 同上
- `14_metaprogramming/02_macros/04_nested_macros_and_recursive_macros/a11/test_a11_01.cj` — 同上
- `14_metaprogramming/02_macros/04_nested_macros_and_recursive_macros/a11/test_a11_02.cj` — 同上
- `14_metaprogramming/02_macros/04_nested_macros_and_recursive_macros/a13/test_a13_01.cj` — 同上
- `14_metaprogramming/02_macros/04_nested_macros_and_recursive_macros/a14/test_a14_01.cj` — `expected '(' after 'if', found 'cond'`
- `14_metaprogramming/02_macros/04_nested_macros_and_recursive_macros/a16/test_a16_03.cj` — `found more than one package declaration…`
- `14_metaprogramming/02_macros/05_restrictions/a02/test_a02_02.cj` — 同上
- `14_metaprogramming/02_macros/05_restrictions/a04/test_a04_01.cj` — `can not find package 'aux_macros_01'`
- `14_metaprogramming/02_macros/05_restrictions/a05/test_a05_01.cj` — `can not find package 'pkgA'`
- `14_metaprogramming/02_macros/05_restrictions/a07/test_a07_01.cj` — `found more than one package declaration…`

### S1（13）

- `04_expressions/23_assignment_expressions/a30/test_a30_026.cj` — ① `mismatched types`（Float16 ← Float64 字面量，**已修**）
- `04_expressions/23_assignment_expressions/a30/test_a30_028.cj` — ① `mismatched types`（Tuple 别名 ← Int32，**已修**）
- `04_expressions/23_assignment_expressions/a30/test_a30_030.cj` — ① `mismatched types`（Object ← Float32，**已修**）
- `04_expressions/23_assignment_expressions/a30/test_a30_031.cj` — ① `mismatched types`（Object ← Bool，**已修**）
- `04_expressions/23_assignment_expressions/a30/test_a30_034.cj` — ① `mismatched types`（Object ← Float16，**已修**）
- `04_expressions/23_assignment_expressions/a30/test_a30_049.cj` — ① `mismatched types`（Tuple 别名 ← Int16，**已修**）
- `04_expressions/23_assignment_expressions/a30/test_a30_065.cj` — ① `mismatched types`（Tuple 别名 ← UInt32，**已修**）
- `04_expressions/23_assignment_expressions/a30/test_a30_069.cj` — ① `mismatched types`（Tuple 别名 ← Float16，**已修**）
- `04_expressions/23_assignment_expressions/a30/test_a30_084.cj` — ① `mismatched types`（Tuple 别名 ← Bool，**已修**）
- `04_expressions/23_assignment_expressions/a30/test_a30_091.cj` — ① `mismatched types`（Object ← Float64，**已修**）
- `04_expressions/23_assignment_expressions/a30/test_a30_100.cj` — ① `mismatched types`（Object ← UInt32，**已修**）
- `03_names_scopes_variables_and_modifiers/…/a09/test_a09_07/test_a09_07.cj` — ② `aux_test_a09_07.cj and test_a09_07.cj might have file circular dependency`（实现定义，不修）
- `11_packages_and_module_management/01_packages/01_package_declaration/a11/test_a11_01.cj` — ① `root package can only modified by 'public'`（已有规则，当前 pass）
