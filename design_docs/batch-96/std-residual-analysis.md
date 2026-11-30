# w96c：std 套件残差（19）分析 + 安全修复（batch-96）

> 生成：2026-11-30
> 基线：batch-95 收官 @ca06a84；std 1422/1441（rate 99.9）
> 复现：`CJWASM_BIN=<bin> STD_OUT=/tmp/std_w96c.json python3 .compat-run/run_std.py`
> 官方源：`third_party/cangjie_test/testsuites/LLT/API/std/`（只读）
> cjc：1.0.5（cjnative），`SDKROOT=...MacOSX14.4.sdk DYLD_LIBRARY_PATH=/Users/sean/cangjie/runtime/lib/darwin_aarch64_cjnative`

---

## 0. 口径澄清：所谓「19 fail」的真实构成

`run_std.py` 的 `summary.rate = (pass + skip) / total`，因此「残差 19」= `1441 - 1422`：

| 项 | 数量 | 说明 |
|---|---:|---|
| `fail`（真失败） | **1** | `unittest/powerAssert/nodeTypes/supported_nodes.cj`（ERRCHECK 负例被接受） |
| `skip`（`KNOWN_SKIP` 策略跳过，rate 计为通过） | **18** | 17 个 `deriving/*` + `argOpt/test_argopt.cj`，全部是宏/测试宏用例 |

结论：**真正可行动的残差只有 1 例**；18 个 skip 是运行器口径内的策略排除（不计 fail、计通过），
其本质是宏/元编程缺口（见 §2），不属于本批可安全修复的正/负例判定。

---

## 1. 分类（对 19 项逐项）

| 类 | 数量 | 项 |
|---|---:|---|
| ① KNOWN_NEGATIVE / ERRCHECK 误接受（sema 缺口） | 1 | `supported_nodes.cj` |
| ② 编译缺口（可修，非宏） | 0 | — |
| ③ 宏/元编程（终局） | 17 | 17 个 `deriving/*`（`@Derive*` / `@Test` / `@Expect` / `@Assert`） |
| ④ 环境/口径（记录） | 1 | `argOpt/test_argopt.cj`（`@UnittestOption` 测试宏；且整组 18 项均在 `KNOWN_SKIP` 口径内） |

---

## 2. ③④：18 个 KNOWN_SKIP（宏/测试宏）

逐文件用 cjwasm（修复后二进制）单编 + `cjc 1.0.5` 单编对照：

| 文件 | cjwasm 首错 | cjc 1.0.5 | 归类 |
|---|---|---|---|
| `deriving/primary.cj` | 编译成功（宏被忽略） | 接受 | ③ 宏未展开 |
| `deriving/shrink_test.cj` | 编译成功 | 接受 | ③ |
| `deriving/api-2.cj` | 编译成功 | 接受 | ③ |
| `deriving/api.cj` | 编译成功 | 接受 | ③ |
| `deriving/exprs_test.cj` | 编译成功 | 接受 | ③ |
| `deriving/statics-ok.cj` | 编译成功 | 接受 | ③ |
| `argOpt/test_argopt.cj` | 编译成功 | 接受 | ③/④（`@UnittestOption`） |
| `deriving/arbitrary_field_exclude.cj` | 语法错误 `意外的 token: At, 期望: 参数名` | 接受 | ③ 字段/形参上的 `@DeriveExclude` |
| `deriving/shrink_field_exclude.cj` | 同上（参数名） | 接受 | ③ |
| `deriving/diagnostics-illegal-target.cj` | 同上（参数名） | 接受 | ③ |
| `deriving/tostring_test.cj` | 语法错误 `意外的 token: At, 期望: 字段名` | 接受 | ③ |
| `deriving/statics.cj` | 同上（字段名） | 接受 | ③ |
| `deriving/diagnostics.cj` | 同上（字段名） | 接受 | ③ |
| `deriving/diagnostics-order.cj` | 同上（字段名） | 接受 | ③ |
| `deriving/diagnostics-multi.cj` | 同上（字段名） | 接受 | ③ |
| `deriving/equatable_test.cj` | 同上（字段名，`@Expect(...)` 语句位） | 接受 | ③ |
| `deriving/annotated_test.cj` | 语法错误 `意外的 token: At, 期望: 构造函数参数名` | 接受 | ③ |
| `deriving/arbitrary_test.cj` | 语义错误：类 `EmptyClass`/`C1` 不存在成员函数 `arbitrary` | 接受 | ③ `@Derive[Arbitrary]` 生成成员 |

要点：

- **10 例**是 `@Derive*` 注解出现在字段/形参位置（`@DeriveExclude`/`@DeriveOrder`），
  以及 `@Expect(...)`/`@Assert(...)` 作语句/表达式出现——cjwasm 解析器把 `@` 当声明注解，
  报「期望: 字段名/参数名」。这些是**宏语法 + 宏展开**缺口，cjwasm 无宏展开，补语法只会产生
  「静默忽略宏」的假通过，故归 ③（终局），不修。
- **1 例**（`arbitrary_test`）依赖 `@Derive[Arbitrary]` 生成的 `arbitrary` 成员，属宏生成的语义成员，③。
- **7 例**在 cjwasm 下「编译成功」仅仅因为宏被忽略；`KNOWN_SKIP` 正是为避免这类假通过而设，
  维持口径不动。
- `cjc 1.0.5` 对这 18 例**单编全部接受**（无 `error:` 行），说明官方 harness 的
  `%cmp_utest_opt` 口径下它们是正例；我方 skip 属「环境/口径」记录项。

---

## 3. ① 修复：`unittest/powerAssert/nodeTypes/supported_nodes.cj`

### 3.1 现象与 cjc 证据

该文件头 `// ERRCHECK`（负例，期望编译失败）；`cjc 1.0.5` 拒绝：

```
error: non-exhaustive patterns
  ==> supported_nodes.cj:35:12   match (node) { ... }
  | the selector is of type 'Class-Node'
  note: _ is not covered
```

但 `cjwasm`（基线）返回 `编译成功` → 负例被误接受（fail）。选区类型是 `std.ast.Node`
（`let node: Node = quote(0) |> parseExpr`），85 个分支全是 `case _: <子类型>`，无 `_`。

### 3.2 cjc 穷尽性规则实测（探针）

| 探针 | 选择子 | 分支 | cjc |
|---|---|---|---|
| sealed `N`，子类 A/B | `N` | `_ : A` + `_ : B` + `_` | 接受 |
| sealed `N`，子类 A/B | `N` | 仅 `_ : A` + `_ : B`（全子类型） | **拒绝**（`_ is not covered`） |
| sealed `N`，子类 A/B | `N` | `_ : A` + `_ : B` + `_ : N` | 接受 |
| sealed `N`，子类 A/B | `N` | `_: A` + 绑定 `x: N` | 接受 |
| open `N`，子类 A | `N` | 仅 `_ : N` | 接受 |
| `class N {}`（final） | `N` | 仅 `_ : N` | 接受 |
| enum `E{A|B}` | `E` | 全变体 | 接受 |

归纳：**class/interface 选择子必须有「不可反驳」分支**——`_`、变量绑定，或类型测试的类型
覆盖选择子静态类型；**纯子类型类型测试枚举（sealed 类全列子类型亦不例外）不算穷尽**。

### 3.3 实现（仅 `src/sema/expr_check.rs`）

既有 `check_enum_match_exhaustive` 仅在 `strict_scope`（无 import 的单文件）下判定，
且 `std.ast.Node` 不在本地类型表、选择子静态类型为 `Ty::Unknown`，故此前完全漏判。
新增窄口径规则（不改动既有分支）：

- `Checker.imported_ann_vars: HashMap<String,String>`：`let/var x: T` 中 **T 为导入/未知命名类型**
  （不在本地 `type_names`）时登记 `x → T 头名`（`record_imported_ann`，在 `Stmt::Let`/`Stmt::Var` 调用）。
- `check_imported_class_match_exhaustive(selector, arms)`（在 match 分支
  `check_int_match_exhaustive` 之后调用）**同时满足**才报未穷尽：
  1. 选择子是裸 `Expr::Var(v)` 且 `imported_ann_vars` 有 `v`；
  2. `v` 当前静态类型为 `Ty::Unknown`（已知 enum/内建/本地类型交给既有规则）；
  3. 全部分支均为**无守卫**的 `Pattern::TypeTest`；
  4. 没有任何分支的类型头名等于标注类型 `T`（即无覆盖静态类型的类型测试）。
- 命中报：`match 表达式未穷尽：选择子类型 '<T>' 需要兜底模式 '_' 或覆盖该类型的类型测试（4.4(14)）`。

窄口径设计目的：本地类型、枚举、带 `_`/绑定/守卫的 match、以及 `_: T` 覆盖形态全部放行；
只覆盖「导入类型 + 纯子类型类型测试枚举」这一 cjc 明确拒绝、而 cjwasm 此前漏判的形态。

### 3.4 结果

- 目标文件：cjwasm 现报上述语义错误（拒绝），与 cjc `non-exhaustive patterns` 一致。
- std：**1422/1441 → 1423/1441，fail 0，rate 99.9 → 100.0**（`pass` 1423 + `skip` 18 = 1441）。
- 单测：新增 `test_w96c_imported_class_match_needs_catch_all`（拒绝/`_: T` 放行/`_` 放行/本地类型放行 四组）。

---

## 4. 门禁

| 门 | 结果 |
|---|---|
| conformance single 正例 | **5132 / 5132**（未掉） |
| conformance single 负例 | **19917 / 20069**（基线持平；本规则为窄口径，未命中 conformance 用例） |
| std 套件 | **1423 pass / 0 fail / 18 skip，rate 100.0**（+1） |
| `cargo test`（默认栈） | lib **1790 passed / 0 failed / 1 ignored**（基线 ≥1788）；全部测试二进制 0 failed |
| 示例 `system_test.sh --no-build` | 既有 153 例：**147 PASS / 0 FAIL / 9 SKIP**（156 项，含多文件 67/67、cjpm 工程 132/132；WASM 验证错误 0）；新增 `tests/examples/w96c_imported_match_catchall.cj` 单点 **PASS**（预期 12 / 实际 12，cjc 亦输出 12） |
| 确定性 | 新增示例两次编译 sha256 一致（`26067d79…`） |

---

## 5. 结论与后续

- 本批唯一可行动残差 ① 已安全修复：stdlib 口径 **100.0%**（1423/1441，0 fail）。
- 18 个 skip 全部是宏/测试宏用例（`std.deriving` / `std.unittest` 宏），属 ③ 终局缺口 + ④ 运行器口径；
  `cjc 1.0.5` 单编全部接受，故官方口径下它们不计 fail。若要提升 `pass` 计数（而非 rate），
  需先实现宏展开（`@Derive*`、`@Test`/`@Expect`/`@Assert`、`@UnittestOption`）并同步评估是否移出 `KNOWN_SKIP`；
  在此之前保持跳过口径，避免「忽略宏的假通过」。
- 若后续引入 std.ast 的 Node 封闭子类型模型，可把上述窄口径推广为完整的 sealed 类子类型闭包判定；
  本批不做（本地无 std 源码子模块：`third_party/cangjie_runtime` 为空）。
