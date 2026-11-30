# CJWasm Conformance 剩余面分析（batch-80 / conf_b80.jsonl）

> 生成时间：2026-11-29
> 输入：`/Users/sean/.claude/jobs/e05fa288/tmp/conf_b80.jsonl`（29705 行）
> 机器可读版本：`.compat-run/conformance-remaining.json`（`per_file` 覆盖全部 4656 个文件）
> 只读测试集：`third_party/cangjie_test/Conformance/Compiler/testsuite/src/tests/`；编译器 `target/release/cjwasm`（只读使用）
> 抽样统一输出 `/tmp/conf_remaining/`，单次超时 30s

---

## 0. 摘要

现状 29705 个测试文件：**executed 25201（pos 5132/5132 = 100%，neg 19917/20069 = 99.24%，总 99.40%）**，**fail 152 全为负例**，**skip_structure 4504**。

- 152 个 fail：**144 个是 `13.3 CPointer` 套件自相矛盾**（硬边界，负例上限 19925），其余 8 个在 w80b 已判定“不破正例不可实现”（并发 2 / 多文件 1 / 包声明 1 / 与正例冲突 4）。**fail 面已无可追项。**
- 4504 个 skip 的真实结构：**721 个是 `@Structure: complex-aux` 依赖文件（不是测试，不应计入 executed）**；3783 个 `complex-main` 才是真正待执行的用例。按执行需求分成 S1–S6：

| 类 | 含义 | 文件 | 正/负 | 抽样通过率（naive） | 层级 |
|---|---|---|---|---|---|
| S1 | 多文件单包（同包 aux 依赖） | 2732 | 177 / 2555 | 正 9.6%（加权）/ 负 61.4% | **B** |
| S2 | 多包（package 声明 / 子包 / custom.py） | 656 | 285+2 / 369 | 正 65–80% / 负 23% | **B/C** |
| S3 | 宏 / 元编程（14 章） | 186 | 103 / 83 | 正 63% / 负 31–48% | **C** |
| S4 | 扩展导入导出（08 章，多包） | 131 | 44+1 / 86 | 正 96–100% / 负 0–8% | **B/C** |
| S5 | 并发 / 内存模型（15 章） | 75 | 75 / 0 | 编译 69–88%，**运行期基本失败** | **C** |
| S6 | 其它：FFI/C（13 章 foreign） | 3 | 2 / 1 | 编译 2/2，运行需原生 C | **C** |
| AUX | complex-aux 依赖（非测试） | 721 | — | — | **D/NA** |

**关键结论**：
1. **没有“纯改运行器”就能整体过 70% 的大类**。唯一接近 A 层的是 **S4/S2 的正例**（合并编译即可，329 个文件，~248 通过）。
2. **最大的可修复面是 S1**：2555 个负例 + 177 个正例，占 skip 的 61%。当前正例只有 9.6%（file-weighted）——**82% 的正例被同一个“重载被误判为递归”的 bug 挡住**；负例 61% 的“通过”中有 65% 其实是另一个 bug（跨文件 lambda 参数类型解析失败）造成的**假拒绝**。
3. **总账（详见 §3.4）**：A 层纳入后 executed 25201 → **25530**，pass **25297**（99.1%）；若再把 S1 的 3 个 B 层修复点做掉并用可靠口径计入，executed → **28984**（全部非 aux 文件），pass 约 **28019**（96.7%）。C/D 层（宏 186、并发 75、FFI 3、多包负例 455、aux 721、152 fail）是硬边界。

---

## 1. 152 个 fail 归类

全部 `negative=true`；151 个 `compileonly`，1 个 `run`。

| 类别 | 数量 | 目录模式 / 路径 | cjc 拒绝原因 / 说明 | fixability |
|---|---|---|---|---|
| `13_multi_language_interoperability/01_c_interoperability/03_type_mapping/02_pointers/a04/` CPointer | **144** | 全部 `.../03_type_mapping/02_pointers/a04/test_a04_*.cj` | **套件自相矛盾**：官方正例要求接受、负例要求拒绝同一 CPointer 形态；cjc 自身行为也随上下文变化。已归档，负例上限定死 19925。 | **contradiction** |
| 15 章并发 | 2 | `15_concurrency/03_synchronization_mechanism/07_multiconditionmonitor/a03/test_a03_02.cj`；`15_concurrency/02_thread_context/01_interface_threadcontext/a01/test_a01_01.cj` | 负例应拒绝 `Condition`/`ThreadContext` 的特定误用；cjwasm 接受。需并发语义。 | **needs-concurrency** |
| 多文件包 | 1 | `11_packages_and_module_management/01_packages/04_mapping_between_package_names_and_the_file_system/a11/a11_02/src/test_a11_02.cj` | 包结构与正例 `a11_03` **完全相同**；负例仅来自大小写敏感 FS 下 custom.py 的大写目录伪像（w46a 证据）。测试级矛盾。 | **needs-multi-file（测试级矛盾）** |
| 包声明 | 1 | `11_packages_and_module_management/01_packages/01_package_declaration/a05/a05_01/test_a05_01.cj` | `@Mode:run` 负例，运行期应失败；cjwasm `--checked` 运行成功。 | **needs-package-semantics** |
| 与官方正例冲突 | 4 | `02_types/.../11_enum_type/02_accessing_constructors/a08/test_a08_01.cj`；`10_overloading/.../03_determine_the_argument_type/a02/test_a02_02.cj`；`17_annotation/a06/test_a06_01.cj`；`07_property/.../a05/test_a05_03.cj` | cjc 单文件/缺依赖口径分别报 mismatched types(Rune/String)、ambiguous match、找不到宏包、缺 main；但 w80b 逐项判定都是“收紧即破官方正例”的形态（17/07 两条还叠加了宏包/入口的调用口径差异）。 | **conflicts-with-positive** |

> 说明：144 + 2 + 1 + 1 + 4 = 152。w80b 的“concurrency 2 / multi-file 1 / package-decl 1 / conflicts-with-positive 4”与上表一一对应，已核对无误。

---

## 2. 4504 个 skip_structure 逐文件归类

### 2.1 `@Structure` 取值分布（全部 skip）

| @Structure | 数量 | 说明 |
|---|---|---|
| `complex-main` | **3783** | 真正的测试用例；`@Dependencies` 指向同目录/相对路径的 aux 文件 |
| `complex-aux` | **721** | 依赖文件本体，官方 harness 只把结果回填给主测试，**不计为用例** |
| `single` / `?` | 0 | 其它结构已被当前运行器执行 |

`@Mode`（仅 3783 个 complex-main）：compileonly **3188**、run **592**、缺省/其它 **3**；721 个 aux 中 707 个没有 `@Mode`（这也是 jsonl 里 710 个 `'?'` 的来源）。
`@Negative`（仅 complex-main）：yes **3094**、no **686**、缺省 **3**（注意：jsonl 中 skip 行的 `negative` 恒为 `false`，是运行器 `run_one` 提前返回的缺省值，**不可信**；本报告全部重新解析头部注解）。

### 2.2 一级类 × 正负 × 模式

| 类 | 总数 | 正例 (run/compileonly) | 负例 (compileonly/run) | 涉及章节（数量） |
|---|---|---|---|---|
| **S1** 多文件单包 | 2732 | 177（176/1） | 2555（2554/1） | 04_expr 2686、03_names 18、10_overload 13、16_const 8、11_packages 5、02_types 1、08_ext 1 |
| **S2** 多包 | 656 | 285（244/41）+2 未标注 | 369（369/0） | 11_packages 235、06_class 174、03_names 126、02_types 60、05_func 23、10_overload 16、16_const 8、grammar 6、04_expr 6、07_prop 1、01_lex 1 |
| **S3** 宏/元编程 | 186 | 103（58/45） | 83（83/0） | 14_meta 156、06_class 21、04_expr 4、grammar 3、03_names 2 |
| **S4** 扩展导入导出 | 131 | 44（37/7）+1 未标注 | 86（86/0） | 08_extension 131 |
| **S5** 并发/内存模型 | 75 | 75（74/1） | 0 | 15_concurrency 75 |
| **S6** 其它 FFI/C | 3 | 2（2/0） | 1（1/0） | 13_multi_lang 2、grammar 1 |
| **AUX** 依赖文件 | 721 | — | — | 03_names 157、08_ext 149、11_packages 136、14_meta 111、06_class 63、02_types 41、其余 ~64 |

### 2.3 各类的典型目录布局与样例

**S1 多文件单包（2732）**
- 布局：`aNN/` 下 `test_aNN_MMM.cj` + `aux_aNN.cj`（或上一级共享的 `../aux_decl.cj`），**无 `package` 声明**；`@Dependencies` 全是同包 `.cj`。04 章 22/23 节是自动生成的大目录（单目录 400+ 个 test），负例高度集中。
- 样例：`04_expressions/18_bitwise_expressions/a10/test_a10_01.cj`、`04_expressions/23_assignment_expressions/a02/test_a02_002.cj`、`03_names_scopes_variables_and_modifiers/.../a09/test_a09_03/test_a09_03.cj`。

**S2 多包（656）**
- 布局：同目录多个 `.cj` 各带 `package p1/p2/p3/p4`、`package a.b/a.c`；73 个 skip 目录还含**子目录包**；2 个含 `custom.py` 以 `-p` 驱动。官方 harness 对每个包先 `--output-type=staticlib`，再用 `-L/-l` 链接主包——**cjwasm 没有 `--import-path/-L/staticlib`**，无法复刻。
- 样例：`11_packages/.../05_importing_multiple_packages/a09/test_a09_01.cj`（package p4 import p1/p2/p3）、`02_types/.../a14/test_a14_03.cj`、`06_class_and_interface/...` 174 个。

**S3 宏/元编程（186）**
- 布局：`macro package aux_macros_01` 的 aux、`quote(...)`、`@Macro` 定义；2 个目录的 `custom.py` 先 `--compile-macro` 再编译测试。
- 样例：`14_metaprogramming/02_macros/01_macro_definition/a05/test_a05_02.cj`、`.../02_macro_invocation/a16/test_a16_01.cj`、`.../04_nested_macros_and_recursive_macros/a04/test_a04_01.cj`。

**S4 扩展导入导出（131）**
- 布局：08 章 `package a.b` / `a.c` / `pkg1` 同目录多包；测试 import 另一包的扩展，验证导出/可见性规则。目录内多包是**官方合法布局**（每个包的文件分别编译），不是 11.1.4(6) 违规。
- 样例：`08_extension/06_import_and_export_of_extensions/01_export_of_direct_extensions/a02/test_a02_06/test_a02_06.cj`、`.../02_export_of_interface_extensions/a04/test_a04_01.cj`、`08_extension/02_members_of_extension/01_functions/01_modifier/a04/test_a04_03.cj`。

**S5 并发（75）**
- 布局：相对路径共享 `../../../thread_commons.cj`、`../data_race_helper.cj`；内容含 `spawn` / `synchronized` / `Atomic*` / `Monitor` / `Condition` / `Future`。
- 样例：`15_concurrency/03_synchronization_mechanism/05_synchronized/a01/test_a01_01.cj`、`.../01_atomic_operation/a04/test_a04_01.cj`、`.../06_monitor/a05/test_a05_01.cj`。

**S6 其它 FFI/C（3）**
- 布局：`foreign func` + `mod/foreign.cj` + `custom.py` 调 clang 生成 `.o` 链接；另一个是 grammar 章的 `foreign` 语法测试。
- 全量路径：`13_multi_language_interoperability/.../01_the_foreign_keyword_and_c/a02/test_a02_01/test_a02_01.cj`、`.../test_a02_02/test_a02_02.cj`、`a_cangjie_grammar_summary/02_syntactic_grammar/03_top_level_definitions/a01/test_a01_01.cj`。

**AUX 依赖（721）**
- 全部是 `@Structure: complex-aux`，应排除出 executed；按章节分布见上表。官方 accept.py 的 complex 机制：`test + @Dependencies` 一起编译，aux 只是依赖。

---

## 3. 抽样实编结果

### 3.1 抽样设计

- 抽样单位：**测试目录**（每目录取 1 个文件，避免 400+ 文件的生成目录过度加权）。
- 每类每极性 **8 个目录**，`random.Random(42)`；补充验算用 seed 7 / 11 / 23 / 99，样本量 16–30。
- 编译方式：`cjwasm <test> <@Dependencies 递归解析的 .cj> -o /tmp/conf_remaining/*.wasm`（S2/S4 多包也合并投喂；无 `@Dependencies` 时退化为目录下全部 `.cj`，即“目录内全部 .cj 合并编译”；`cjwasm build -p` 因无 `cjpm.toml` 不可用）。
- 判定：正例“编译成功”、负例“编译失败”计 pass（与现行 `run_one` 一致；正例 run 不执行）。

### 3.2 实编结果总表

| 类 | 正例抽样通过 | 负例抽样通过（拒绝） | 主要错误类别 | 层级 |
|---|---|---|---|---|
| S1 | **3/8**；加权 **9.6%**（177 文件） | **6/8**；加权 **61.4%** | 正：`overload-false-recursion`（递归函数须显式返回类型 5.1.4(8)）、`sema`（未声明类型参数 / 顶层初始化顺序）；负：65% 是 `typeparam-bug` 假拒绝 | **B** |
| S2 | 8/8、65%（n=20）、80%（n=30） | 2/8、7/30 = **23%** | 正：合并编译多数可过；负：package/import 可见性不校验 | **B/C（正 A / 负 C）** |
| S3 | 4/8、**63–64%**（n=25） | 5/8、31–48%（n=25） | `parse`（`@`/`quote`/宏调用语法）、`lex`（`\`） | **C** |
| S4 | 7/8、**96–100%**（n=25） | 0/8、2/25 = **4–8%** | 正：1 例 `Dot` 语法错误；负：全部被接受（扩展导出/可见性未校验） | **B/C（正 A / 负 D）** |
| S5 | 6/8、**69–88%**（n=25） | 无负例 | 编译通过但运行期：1 例 rc0、2 例超时、1 例 trap（rc134）、1 例 rc10 | **C** |
| S6 | 2/2 编译 | 0/1（被接受） | FFI 无原生链接 | **C** |

### 3.3 关键细项

**S1 正例（177 个文件、35 个目录）file-weighted = 9.6%**，原因高度集中：
- 145 个文件（`04_expressions/18_bitwise_expressions/a03|a04|a10|a11`、`15_arithmetic_expressions/a67`）全部失败于 **`递归函数 'getBit'/'add'/'sub'/'mul' 必须显式标注返回类型`**。这些 aux 里只是**同名重载**（`func getBit(x: UInt8, idx: UInt8)` 与 `func getBit(x: Int8, idx: UInt8)` 互相调用），cjwasm 把“调用同名函数”一律当递归（5.1.4(8)）。
- 去掉这 145 个，剩余 32 个正例约 **53%** 通过；失败项是 `使用了未声明的类型参数 'A'..'L'`（跨文件 lambda 参数类型未解析）和顶层全局初始化顺序（3.3.2.2(9)）。

**S1 负例（2555 个文件、仅 18 个目录）加权 61.4%**，但**不可当真**：
- 对 6 个 400+ 文件大目录各抽 10 个（共 60）：
  - **65%（39/60）** 被 `使用了未声明的类型参数 'A'` 误拒 → **假通过**（该 bug 见上）；
  - **10%（6/60）** 是真实语义错误（如多赋值类型不匹配、`~>` 实参类型不匹配）；
  - **25%（15/60）** 被接受 → 真失败。
- 结论：S1 负例的**真实拒绝率只有约 10–15%**；61% 是 bug 造成的。若修掉 lambda 类型参数 bug（修正例必须），负例通过率会**掉到 ~10%**，必须同时实现 `~>`（4.22.2）与多赋值（4.23(30)）类型检查才能转为真实拒绝。

**S4 负例全部被接受**：08 章跨包扩展的导出/导入可见性规则未实现。用 `--check-packages` 会让 8/8 “被拒绝”，但原因是“同目录多包”误判（11.1.4(6)），**这是错误理由**——官方布局本就允许同目录多包、分文件分别编译。**运行器不应启用 `--check-packages`**（S2 正例从 8/8 掉到 1/8、S4 正例从 7/8 掉到 0/8，均为误杀）。

**S5 运行期**：编译能过（`spawn` 等被解析），但 `wasmtime run` 超时/陷阱（单线程 wasm 无真并发）；若把 S5 计入“编译即通过”，会得到 ~59 个**假通过**。

### 3.4 剩余面总账

当前：executed 25201，pass 25049（pos 5132/5132、neg 19917/20069），overall 99.40%。

| 方案 | executed | pass | overall | pos | neg | 说明 |
|---|---|---|---|---|---|---|
| 现状 | 25201 | 25049 | 99.40% | 5132/5132 (100%) | 19917/20069 (99.24%) | — |
| **A 层**（S2 正例 + S4 正例，仅运行器合并编译） | **25530** | **25297** | **99.09%** | 5380/5461 (98.5%) | 19917/20069 (99.24%) | 329 个文件，~248 通过；S2 正例 72% 是下限 |
| **A+B 层**（再加 S1 修复、S2/S4 负例规则、S3 部分） | **28984** | **~28019** | **~96.7%** | ~5606/5818 (96.4%) | ~22413/23163 (96.8%) | 3 个 B 修复点 + 包/扩展规则；S5 按真语义记 0 |
| 对照：全部 3783 main 仅改运行器 | 28984 | 27130 | 93.60% | 5523/5818 (94.9%) | 21607/23163 (93.3%) | 含 S1 假拒绝 + S5 假通过，**不建议作为口径** |

> 注意：pos 率会从 100% 下降，因为新纳入的正例里有 S2/S3/S5 等真实缺口；这是把“未执行”变成“已执行”的正常代价。neg 率下降主要来自 S2/S4/S3 的规则缺口。

---

## 4. 建议执行顺序

### 4.1 A 层：运行器改造要点（只动 `run_conformance.py`）

1. **结构识别**
   - 解析 `@Structure`：`complex-main` 才是测试，`complex-aux` **不计数**（计入 executed 会污染分母）。
   - 解析 `@Dependencies`（单行、空格分隔），相对路径相对测试文件目录；**递归**解析依赖文件自身的 `@Dependencies`（官方 harness `_prepare_build_list` 同样做传递闭包）。
   - 解析 `@Negative`/`@Mode` **直接从源文件头部重新读**，不要沿用 jsonl 里 skip 行的 `false`。
2. **编译**
   - `cjwasm <test> <deps...> -o out.wasm` 一次多文件编译；S1/S2/S4 都先按“合并单包”处理（当前编译器会忽略 `package` 声明合并，正例多数可编过）。
   - **禁止**对多包目录加 `--check-packages`（会误杀合法同目录多包）。
   - 30s 超时；失败保留首个错误行便于分类。
3. **判定**
   - 正例：编译成功即 pass（与现行口径一致）；若要更严格，对 `@Mode:run` 正例追加 `wasmtime run`（会暴露 S5 假通过）。
   - 负例：编译失败即 pass；`@Mode:run` 负例保留现有 `--checked` + `wasmtime` 流程。
   - 记录“因未声明类型参数被拒”等错误类别，避免把假拒绝计入真实通过。

### 4.2 B 层：前 3 个修复点与预估收益

1. **重载感知的递归检测**（sema，5.1.4(8)）
   - 现象：`func getBit(Int8,..)` 调用 `func getBit(UInt8,..)` 被判递归。应只在“同名且签名可匹配到自身”时判定递归，或直接按官方规则“递归函数须显式返回类型”之外放行重载。
   - 收益：S1 正例 9.6% → ~82%（+145 个文件）；对 S2/S3/S4 的 aux 同样生效，估计合计 **+150~200 executed→pass**。

2. **跨文件类型解析 + 组合运算符/多重赋值类型检查**（sema）
   - (a) 修 `使用了未声明的类型参数 'A'..'L'`：lambda 形参 `{x0 : A, x1 : B => ...}` 在合并编译时应能解析到另一文件的 `class A`。这是修 S1 正例的前置。
   - (b) 实现 4.22.2 `~>` 组合的类型兼容检查、4.23(30) 多重赋值元素类型检查。
   - 收益：把 S1 负例从 61% 假通过转为 **~95% 真实拒绝**（约 2114 项），计数不增但口径可信；同时解锁 ~6 个正例。修 (a) 而不修 (b) 会让 S1 负例通过率掉到 ~10%，因此 **(a)(b) 必须同批**。

3. **包/导入/扩展可见性校验**（sema）
   - S2 负例 23% → 目标 ~60%：包名与路径、import 可见性、`internal/public/private` 跨包规则；注意**不要用“同目录多包”当拒绝理由**。
   - S4 负例 4% → 目标 ~70%：08.6 扩展导出/导入规则（导出扩展不能间接导出非导出扩展等）。
   - 收益：约 **+150~250 executed→pass**（S2 369 + S4 86 负例中）。

4. **补项（第 4）**：顶层全局/静态初始化顺序（3.3.2.2(9)），+约 6 个 S1 正例。

### 4.3 C/D 层硬边界

- **S3 宏系统（186）**：宏定义/调用/quote 的解析与展开；正例 63% 只是“未真正展开所以能编过”，完整宏是重大特性。
- **S5 并发（75）**：wasm 单线程无 `spawn/synchronized/原子` 语义，运行期超时/trap；不可在当前 wasm 目标真实实现。
- **S6 FFI/C（3）**：`foreign` 需要原生 C 链接与 wasm C ABI。
- **S2/S4 负例（455）**：即使做包/扩展规则，也受“多包链接缺失”限制；部分用例依赖 cjc 内部行为。
- **AUX（721）**：非测试，不应计入 executed。
- **152 fail**：144 套件矛盾 + 8 测试级矛盾/与正例冲突，已终局。

---

## 5. 方法与局限

- **抽样量**：每类每极性 8 个目录（seed 42）；S1 额外用 file-weighted 全目录法（pos 35 目录、neg 18 目录各抽 3；seed 99）和 6 个大目录 ×10（seed 31）；S2/S3/S4/S5 用 seed 23、n=25–30 复核。抽样目录列表已写入 JSON 的 `skip.categories.*.sampling.dirs`。
- **naive 口径**：正例只验编译成功（现行运行器不执行正例）；S5 的运行期结论来自 wasmtime 点测（5 例），非全量。
- **假通过**：负例“编译失败”未区分是否因目标规则失败；S1 大目录的 65% 已确认为无关 bug（类型参数），因此报告中单列“真实拒绝率”。
- **未覆盖**：S2 真正的多包链接（cjwasm 无该功能，`build -p` 需 `cjpm.toml`）；custom.py 驱动的 9 个目录仅做结构识别，未逐条复刻官方脚本。
- **可复现性**：所有抽样命令、错误原文、目录列表见 `/tmp/conf_remaining/sampling2.json`、`deepeval.json`、`weighted.json`；JSON 报告中 `sampling.errors` 保留每类首错。
- **纪律**：未改 `src/`、未改 `third_party/`、未运行 cargo；所有编译产物在 `/tmp/conf_remaining/`。
