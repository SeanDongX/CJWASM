# 阶段 20 评估：Option<接口> Some 构造侧装箱 + 枚举载荷取值 + 自动 proto 复评

> 二进制：`gc-wasmgc` @ sync#31 + 20a。基准 `/tmp/cjwasm_before20`（阶段 19 收尾）。
> 环境：macOS arm64 · wasmtime 51.0.0 · cjc 1.0.5 · RUST_MIN_STACK=33554432。

## 0. sync #31（compat-full@fb892a8）要点与门禁

合并 w104a（struct static 字段 lowering）/ w104b（Float16 运算比较 + `__f16_round`）/
w104c（泛型 class/enum 派生展开）/ w104d（DefaultHasher 值位）。

冲突仅 `src/codegen/chir_codegen.rs` 一处：w104b 新增的 `__f16_round`（`RT_NAMES`
末位成员）类型登记与函数体发射须置于 GC 额外助手（GC String/ArrayList/HashMap/
HashSet）之前，与 `RT_NAMES` / `lower.rs` 镜像顺序一致；类型索引用
`self.type_index(types)`（计入 `gc_type_extra`）。

**GC 兼容修复（随 sync 落地）**：`lower_scalar_to_str` 增 `--gc` 门控 F32 分支。
w104b 的 `Array<Float16>` / 既有 `Array<Float32>` 在 `--gc` 下 `println(arr)` 逐元素
文本化时，f32 载荷落入 `_` 分支被当作 i32→i64 扩展，产生「expected i32, found f32」
非法 wasm（阶段 19 前既存 bug，非合并引入；`/tmp/cjwasm_before20 --gc Array<Float32>`
同样 trap）。修复为提升 f64 再 `__f64_to_str`，仅 `gc` 门控，默认路径不变。

门禁（sync+20a 合并后最终态，见 §3 表）：lib 1857/0；三模式 system_test 见 §3；
确定性默认/`--gc` 均 207/207；conformance 正 5132/5132、负 19917/20069。

**默认路径 vs `/tmp/cjwasm_before20` 逐字节对比（全量 tests/examples + probes）**：

- **统一增量（210 例）**：每个模块仅因 w104b 全局追加 `__f16_round` 而差——结构上
  **Type +1、Func +1、Code body +1**、elem 段函数索引表 +1 条（该表枚举全部函数），
  而 import / global / export / data 段尺寸**逐字节一致**。该助手无条件加入
  `RT_NAMES`（compat@fb892a8 同形），运行期行为不变（未用即死代码），不可回退。
- **深层差异（5 例，均属预期类别）**：
  - `gc_hashmap_refs` / `gc_hashset_refs` / `w103b_generic_derive`：data 段 +98B，
    三者均 `@Derive[Hashable]`——w104d DefaultHasher 改动导致派生哈希静态数据变化，
    **运行输出逐字节相同**（内部哈希，不打印）。
  - `w104a_struct_mut_field`：Type 段 58→60（+2，w104a struct static 新类型）。
  - `w104c_generic_derive_ce`：Type 段 58→85（+27，w104c 泛型派生展开）。
- **运行输出差异（5 例）**：`w104a/b/c` 三个新示例（旧二进制产出错误结果，
  w104a-d 修复）、`std_features`（两行派生 hashCode 数值变化，w104d，语义=cjc 口径）、
  `gc_set_apis`（基线既有 TRAP，前后均 exit134）。新示例 `w104d_hasher_value_bits`
  旧二进制不可编译（exit 1）。

## 1. 20a：Option<接口> Some 构造侧装箱（GC/proto）

### 1.1 缺口与修复

阶段 19 更正：`Some(<线性 struct 实现者>)` 在 `proto_iface` 下把 i32 写进
`(ref null $GObject)` 槽 → 非法 wasm（阶段 18 收尾二进制可复现，非 19a 引入）。
根因：`Expr::Some` 降低只 `self.lower_expr(inner)`，无「期望的 Option 载荷类型」上下文，
载荷为线性 struct 时走线性 `[tag][payload]` 盒分支。

修复（`src/chir/lower_expr.rs` `lower_expr_expected` 增 `Some` 分支，仅
`proto_iface` 门控）：期望类型为 `Option<接口>` 时，载荷先经 17b
`deep_copy_iface_impl_value`（值语义深拷贝），再经 16a/18a/19a 的
`insert_cast_if_needed` → `$IBox$<T>`（`$GObject` 子类型）装箱；Some 的表示即该
非空装箱 ref（可空 `$GObject` 槽的子类型），与 `None`（`ref.null $GObject`）、
`??`、`if let Some`、match 解包侧对齐。

示例 `tests/examples/g20_option_iface_box.cj`：`Option<I>=Some(P(7))` + match 取值调
方法 + `None` 分支 + `ArrayList<I>.add(变量)` 读回，默认 / `--gc` / `--gc+proto`
均 **11**，cjc 实跑亦 11。

### 1.2 ArrayList<接口>.add(变量) 值拷贝核对（19 followup）

专项探针：`ArrayList<I>.add(p)` 后改 `p.x`，读回 `a[0].val()`。**结果：三模式均为
改后的新值（99）**，cjc 为原值（3）——即 `add(变量)` 装箱**不含值拷贝**，元素与源变量
共享存储（alias）。该 alias 属共享 lowering 语义，默认/`--gc`/proto **一致**，非 proto
引入；归 compat 轨道（与 20b 同族：Option/容器载荷值语义）。本阶段按红线**不改 alias**，
记录为 followup。

## 2. 20b：Option<枚举实现者> 载荷取值差异（10 vs cjc 12）评估

### 2.1 现象

`opt.cj`（阶段 19 记录）默认/`--gc` 输出 10，cjc 12；差异来自 `Some(E.B)` 的
`if let Some(e) { r += e.val() }` 贡献 0 而非 2。

### 2.2 根因（修正阶段 19 归因）

阶段 19 归因于「线性 `[tag][i32]` 盒对 enum 实现者的载荷读取」。本次最小化复测**否证**
该归因：

| 探针 | 说明 | 默认路径结果 | 期望(cjc) |
|---|---|---|---|
| `let e: I = E.B; e.val()` | 无 Option，I 同时被 struct P 与 enum E 实现 | **999**（P.val） | 2 |
| `let e2: E = E.B; e2.val()` | 静态 E 派发 | 2 | 2 |
| `let ei: I = E.B; ei.val()`（删掉 struct P） | I 仅 enum 实现 | 2 | 2 |
| `Option<I> = Some(E.B)` + `if let Some(e)` | 有 struct P 同时实现 I | 0（=999 派生的载荷） | 2 |

结论：**与 Option 无关**——`let e: I = E.B` 直接调用即复现。真实根因是**接口方法派发**：
当接口 I 同时被 struct 与 enum 实现时，接口静态类型的接收者（运行期值来自 enum E）的
方法调用被解析/派发到 **struct 实现 P.val**，而非 enum E.val（无 struct 实现者时正确）。
Option 线性盒只是把该错误值原样承载，不是缺陷来源。三模式（默认/`--gc`/proto）一致复现。

### 2.3 修复归属与代价

- **归属：compat 轨道**（接口方法调用解析 / 实现者候选选择，与 w103a
  `resolve_struct_iface_default` + struct 候选合并同族）。属共享 lowering 语义，
  与 GC 表示层无关；仅在 GC 轨道修会留下默认路径同错。
- **代价：中**。需在接口方法派发解析处按接收者实际具体类型（此处文档静态为 I、运行期/
  构造来自 enum）正确选择实现者，避免 struct 候选无条件覆盖 enum 候选；回归面覆盖
  所有「同接口 struct+enum 混合实现」的调用点（`gc_iface_struct_impl`、`gc_itrim`、
  `w65b` 等需复测）。不涉及 Option 深拷贝（独立）。

## 3. 20c：自动 proto 最终复评

门禁（最终态）：

| 项 | 结果 |
|---|---|
| lib cargo test | 1857 passed / 0 failed / 1 ignored |
| system_test 默认 | 197 PASS / 1 FAIL（`gc_set_apis` 基线 TRAP）/ 13 SKIP |
| system_test `--gc` | 198 PASS / 0 FAIL / 13 SKIP |
| system_test `--gc+proto` | 198 PASS / 0 FAIL / 13 SKIP |
| 确定性 默认 / `--gc` | 207/207 · 207/207（0 nondeterministic） |
| conformance 正/负 | 5132/5132（100%）· 19917/20069（99.2%） |

wasm 合法性（wasmtime 51 validate）：
- tests/examples 全量：`--gc` 与 `--gc+proto` 均合法（198 通过含运行）。
- probes 9 例：`--gc` / `--gc+proto` 下 **8 合法 + 1 非法**。唯一非法为
  `probes/w78b_optstr.cj`（`HashMap<Option<String>, Int64>` 键），`/tmp/cjwasm_before20
  --gc` 同样非法——**先于本轮、且与接口/proto/Option-接口无关**，属 GC HashMap
  `Option<String>` 键侧既存缺口，`--gc`（不加 proto）即复现。

### 结论

1. **proto 专属的非法 wasm 阻碍已清除**：`Option<接口>` Some(struct/enum) 构造侧
   （阶段 18 收尾可复现）由 20a 闭合；`--gc+proto` 全量示例合法且输出与 `--gc`
   逐例一致；probes 中唯一非法项与 proto 无关（`--gc` 即复现）。
2. **仍不满足「无条件自动开启」的充分条件**：非法性残留 1 例在 `--gc` 主干
   （HashMap<Option<String>> 键，独立 followup）；更关键的是**共享 lowering 语义缺口**
   不以 proto 开关为界——20b 的 enum-接口派发错误、§1.2 的 `add(变量)` / Some 载荷
   值语义 alias，默认/`--gc`/proto **同错**，自动开 proto 既不能修复、也不会新增，
   但会扩大错误语义的默认面。
3. **建议**：维持 `CJWASM_GC_IFACE_PROTO` env 门控；**待 compat 轨道闭合**共享语义
   缺口（enum-接口派发 20b、Option/容器载荷值拷贝）后，再评估默认开启 proto
   （届时 proto 输出=cjc 才成立）；`HashMap<Option<String>>` 键的 `--gc` 合法性
   作为独立前置 followup 跟踪。

## 4. 遗留 followups（按优先级）

1. **compat**：接口方法派发在「struct+enum 混合实现」下选中错误实现者（20b，§2.3）。
2. **compat**：Option / `ArrayList<接口>.add(变量)` 载荷值语义深拷贝缺失（alias vs cjc，
   §1.2；w105c/w105d 同族）。
3. **GC**：`HashMap<Option<String>, …>` 键在 `--gc` 下产生非法 wasm（`w78b_optstr`，
   先于本轮）。
4. **compat**：`Some(x)` 在默认/`--gc`（非 proto）仍线性 `[tag][payload]` 且不清算
   值拷贝（与 followup2 合并处理）。
