# 阶段 19 评估：`Option<接口>` Some 深拷贝轨归属 + 表示层复测（19b）

> 分支 `gc-wasmgc` · 阶段 19b（只评估，不动 `src/`）· 2026-11-30
> 口径同 `MIGRATION_MATRIX.md`：默认路径 = 无 `CJWASM_GC`；`--gc` = `CJWASM_GC=1`；
> `proto` = 额外置 `CJWASM_GC_IFACE_PROTO=1`。运行期以 wasmtime 51 实跑为准。
> 探针：`/tmp/g18probe/alias.cj`、`/tmp/g18probe/opt.cj`、`/tmp/g19o{1,2,3}.cj`
> （19a 前后二进制、阶段 18 收尾二进制 `/tmp/cjwasm_before19` 三方向复测）。

## 0. 本阶段前置（19a 落地后的覆盖面）

19a 关闭了阶段 18 §1.2 的三处非法 wasm 存储点：构造器实参（NO-SIG 回退）、
静态接口字段写（`CHIRLValue::Global`）、`ArrayList<接口>` 元素写（`anyref` 槽），
并顺带补齐同类「`ClassName.method(接口形参)` 静态调用实参」装箱。全部
`proto_iface` 门控，默认路径 211 例（202 示例 + 9 探针）逐字节零差异。

## 1. 现象复测

### 1.1 Some 载荷别名（默认路径亦存在）

`alias.cj`：

```
var p = P(1)
let o: Option<I> = Some(p)
p.x = 9
if (let Some(q) <- o) { return q.val() }   // cjc 返回 1（值语义拷贝）
```

实测：默认 `9`、`--gc` `9`、`proto` 非法 wasm；cjc `1`。即 **alias 是共享
lowering 行为，与 GC 无关，默认路径同样存在**。

### 1.2 新发现：`Option<接口>` 的 Some(struct) 在 proto 下根本不是「表示已就绪」

阶段 18 §2.1 记载「`Option<接口>` = 可空 `(ref null $GObject)`，`Some(S(..))`
载荷经 `$IBox$` 装箱，三模式 10」。本次用阶段 18 收尾二进制与 19a 后的二进制
逐例复测，`opt.cj` 及最小探针 `g19o1`（`let o: Option<I> = Some(P(3))`）、
`g19o2`（`return Some(P(7))`）、`g19o3`（let + 别名）在 proto 下**均编译成功
但 wasm 非法**：

```
wasm[0]::function[4] <main>: type mismatch: expected (ref null $type), found i32
```

反汇编 `main` 可见根因：

- 局部 `o: Option<I>` 声明为 `(ref null 4)`（`$GObject` 可空 ref）；
- `Expr::Some` lowering（`src/chir/lower_expr.rs:9397`）只按载荷实际 wasm 类型
  构造**线性 `[tag=1][payload i32]` 盒**（`__alloc(8)` + `i32.store`），然后
  `local.set 1` 把 i32 写入 ref 槽 → 类型不匹配。

阶段 18 的「表示已就绪」实际只覆盖 `None`（`lower_expr_expected` 的
`option_heap_index` 分支产出 `ref.null $GObject`）与 `Option<I>` 变量的读取侧
（`(ref null $GObject)` 槽），**未覆盖 `Some(struct)` 的构造侧**。因此该结论
需更正：`Option<接口>` 的 GC 表示对 `Some(值语义实现者)` 尚不可用。

`/tmp/cjwasm_before19`（阶段 18 收尾）复测同样 trap，确认**非 19a 引入**。

### 1.3 附带观察（默认路径既有语义差异，非本项）

`opt.cj` 默认/`--gc` 输出 10，cjc 为 12：`Option<I>` 里的枚举实现者
（`Some(E.B)`）载荷取值丢失（缺 2）。与 1.1/1.2 同属 Option 载荷语义，独立记录。

## 2. 结论：深拷贝/表示修复应落 **compat 轨道**，GC 轨道只做装箱/表示增量

判断依据：

1. **alias 在默认路径存在**：值语义拷贝是共享 lowering 的语义缺陷，默认路径
   的 `Option<I>` 表示是线性 `[tag][i32]` 盒，与 GC 无关；只在 GC 轨道修，会
   留下默认路径错误。
2. **默认路径与 GC 模式表示不同**：默认线性盒 vs GC 可空 ref，因此修复天然
   分为两层：
   - **compat 层（先决）**：`Expr::Some` 降低时获得「期望的 Option 载荷类型」，
     对 struct/枚举实现者载荷做值拷贝（`copy_struct_value_typed` / 将来接
     `deep_copy_iface_impl_value`）。这会改变默认路径字节（语义修复）。
   - **GC 层（紧随）**：在 compat 层给出期望载荷类型的基础上，`proto_iface`
     下把载荷装 `$IBox$<T>` 并把 Some 结果改为可空 `$GObject` ref，与 `None`、
     `??`、`if let Some`、match 解包侧（G3/8b 已完成）对齐。
3. **不能只落 GC 层**：proto 下 Some 构造侧非法（1.2），仅补拷贝不解决表示；
   也不能顺手在本阶段改 compat 层——会改变默认路径字节，违反阶段 19「默认
   路径字节不变」红线。

## 3. 迁移代价估计（中，非阶段 18 所述「小」）

- **compat 侧：中**。`Expr::Some` 当前只 `self.lower_expr(inner)`，没有期望
  上下文；需在 `lower_expr_expected` 增加 `Some` 分支，把 `Option<内层>` 的
  内层类型下放；拷贝点覆盖 return / 赋值与 let / 实参 / if 分支 4 类上下文，
  需逐点验证（`lower_expr` 直接调用 Some 的位置不止一处）。默认路径字节按
  语义修复变化，须纳入 compat 批次（w10x）的字节归因流程，由 compat 轨道
  统一 gate。
- **GC 侧：中低**。在 compat 下放期望类型后，加 `proto_iface` 分支：载荷装箱
  （复用 16a `insert_cast_if_needed`）+ Some 结果改用载荷的 GC wasm 类型；
  `Option<接口>` 的 None / 解包 / `??` 已由 G3 覆盖。
- **风险**：Option 是高频容器，深拷贝引入分配成本，需 bench 观察（churn/mixed/
  control 当前无接口/装箱热点，预期噪声内）；`Option<值类型>`/`Result` 仍线性，
  不在本项范围。

## 4. 建议顺序

1. compat 轨道：`Option<接口>` / `Option<值语义 struct>` 的 Some 载荷值语义
   拷贝（先修 alias 语义，默认路径 gate）。
2. GC 轨道：proto 下 Some(接口实现者) 装箱 + 可空 ref 表示，补 `opt.cj` 三模式
   一致用例（当前 proto 非法）。
3. 顺带评估 `Option<枚举实现者>` 取值差异（1.3）。
4. 自动 proto 开启仍维持 env 门控（见 MIGRATION_MATRIX §6 / §9）。
