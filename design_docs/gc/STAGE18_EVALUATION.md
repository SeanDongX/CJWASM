# 阶段 18 评估：proto 自动开启可行性 + Option<接口实现者>/Result 迁移代价

> 分支 `gc-wasmgc` · 阶段 18b（只评估，不动 `src/`）· 2026-11-30
> 口径同 `MIGRATION_MATRIX.md`：默认路径 = 无 `CJWASM_GC`；`--gc` = `CJWASM_GC=1`；
> `proto` = 额外置 `CJWASM_GC_IFACE_PROTO=1`。运行期判定以 wasmtime 51 实跑为准
> （`wasm-validate` 对 WasmGC rec group 误报，不可用）。
> 探针：`/tmp/g18probe/*.cj`（下文均给出源码要点与实测输出）。

## 0. 本阶段前置变化（评估的覆盖面基线）

- **16a**：struct/枚举实现者 → `$IBox$<T>` 装箱 GC struct（`supertype $GObject`，
  布局 `[itable][$vtable][payload]`），接口槽统一 `(ref null $GObject)`，itable thunk
  解包 payload 后调用实现方法；`is`/`as` 经 ref.test 链。
- **17b**：接口承载点值语义深拷贝 `deep_copy_iface_impl_value`（Let / 再赋值 /
  容器字面量元素 / 实参 / 返回值）。
- **18a**：显式存储点补装箱——数组元素写 `arr[i] = S(..)`（`array.set`）与接口类型
  字段写 `obj.ifaceField = S(..)`（`struct.set`）。修复前二者在 proto 下发射
  `expected (ref null $type), found i32` 的非法 wasm（`/tmp/g18probe/p.cj`、`f.cj`
  在 18a 前失败、之后输出正确）。

## 1. 评估项一：装箱覆盖面是否足以默认开启 proto

**结论：不足，建议维持 env 门控。** 装箱链路只覆盖了「值流经接口静态类型」的
常见承载点，仍有四类未被覆盖/未经验证的兼容面，其中三类会直接发射非法 wasm。

### 1.1 已覆盖（18a 后实测合法且输出与 cjc 一致）

| 承载点 | 探针 | 结果 |
|---|---|---|
| Let 绑定 `let a: I = S(..)` | `g17_value_semantics.cj` | 三模式 198 |
| 变量再赋值 `mv = S(..)` | 同上 | 198 |
| 容器字面量元素 `[S(..), ..]` | `g17` / `g16` 示例 | 54 / 198 |
| 实参 `takeI(S(..))` | `g17` | 198 |
| 返回值 `return S(..)` | `g17` | 198 |
| **数组元素写 `arr[i] = S(..)`（18a）** | `g18_proto_boxing.cj`、`/tmp/g18probe/a.cj` | 127 / 30 |
| **接口字段写 `obj.f = S(..)`（18a）** | `g18_proto_boxing.cj`、`/tmp/g18probe/e3.cj` | 127 / 2（含枚举实现者） |
| 顶层全局变量写 `g = S(..)` | `/tmp/g18probe/gl.cj` | 9 |
| `Option<I>` / `Option<J>` 载荷与解包 | `/tmp/g18probe/opt.cj` | 三模式 10 |

### 1.2 仍不兼容 / 未覆盖（均为既有缺陷，非 18a 引入；`before18` 逐项复现）

1. **构造器实参（init 签名查找失败回退）**：`find_init_overload` 的
   `init_ty_compatible(形参 I, 实参 Q)` 不认「Q 实现 I」，候选为空后落到
   「无法取得签名：逐个降低位置实参」分支，实参不做 16a 装箱 →
   `__Holder_init(Holder, I)` 收到 i32。最小复现 `/tmp/g18probe/f.cj`
   （`class Holder { init(i: I) }` + `Holder(Q(1))`）在 proto 下编译成功但
   wasmtime 报 `type mismatch: expected (ref null $type), found i32`。
   *注*：经接口变量中转（`let q: I = Q(1); Holder(q)`）则合法——缺口仅在
   直接以 struct 字面量作为构造实参且重载消歧失败时。
2. **静态接口字段写** `C.item = S(..)`：目标是 `CHIRLValue::Global`（模块级
   wasm 全局），`emit_assign` 仅按 `emit_cast` 处理，无装箱路径 →
   `/tmp/g18probe/st.cj` 报同类 `expected (ref null $type), found i32`。
3. **`ArrayList<接口>` 元素 add**：`/tmp/g18probe/al.cj`
   （`ArrayList<I>` + `a.add(P(4))`）报 `expected anyref, found i32`——
   接口元素经 `$RefArr = (array (mut anyref))` 承载，元素写入未装箱。
4. **`Option<I>` 的 Some 值语义深拷贝缺失**：`/tmp/g18probe/alias.cj`
   （`var p = P(1); let o: Option<I> = Some(p); p.x = 9` → `o` 载荷读回 9）
   三模式均别名；cjc 读回 1（值语义拷贝）。属 compat 轨道语义缺口，默认路径亦存在，
   与本阶段装箱无关，但会影响「proto 默认开启」的语义正确性评估（见 §2）。

### 1.3 自动开启判定现状（env 未设，`src/chir/gc.rs` `GcTypeMap::build`）

自动 proto 当前要求：存在接口 + 至少一个 class `extends` 接口 +
**无** class 以 `implements` 引入接口 + **无**接口默认方法体 +
**无** struct/枚举实现者；其后 7c 安全网再要求「全部 extends 实现类均为 GC 候选」。

- `struct_enum_impl_iface` 排除：16a/18a 后在常见承载点已合法，但 §1.2 的
  1/2/3 会直接产出非法 wasm，**不能关闭该排除**。
- `has_default_method_iface` 排除：16a-0 已修复「env 强制 proto 下默认方法
  this 派发」（`oop_containers_2.cj` 在 proto 下合法，输出 63），但自动模式仍
  保守排除；默认方法体经 struct 实现者/装箱接收者的形态未系统覆盖，建议单独
  一轮清扫后再放开。
- `any_multi_impl` 排除：以 `implements` 引入接口的实现类无法进入 GC 候选，
  与 ref 接口槽混用必然非法；这是硬约束（需先让 `implements` 实现类可 GC 化）。
- 7c 安全网（实现类因字段不可迁移被排除时整体回退线性）应保留，作为灰度兜底。

### 1.4 建议

维持 `CJWASM_GC_IFACE_PROTO` 显式门控。若要推进自动开启，建议顺序：
① 修构造函数实参装箱（改 `init_ty_compatible` 识别接口满足，或在 NO-SIG
回退分支按已解析的 `func_params` 逐参 `insert_cast_if_needed`）；
② 静态接口字段写补装箱（Global 目标）；③ `ArrayList<接口>` 元素装箱/回退；
④ 默认方法体 + struct 实现者组合清扫；⑤ 最后仅对「class 单实现 +
struct/枚举实现者」族放开，保留 7c/Any/String 安全网做灰度回退。

## 2. 评估项二：Option<接口实现者> / Result 的表示与迁移代价

### 2.1 Option<接口实现者>

- **表示（proto 下已迁移）**：`Option<接口>` = 可空 `(ref null $GObject)`
  （`gc.rs::option_heap_index` 8b 分支），`None = ref.null $GObject`；
  `Some(S(..))` 的载荷是 struct/枚举实现者经 `$IBox$<T>` 装箱后的 ref
  （16a `insert_cast_if_needed` 路径，实测 `/tmp/g18probe/opt.cj` 三模式 10）。
- **未迁移表示**：`Option<无接口值 struct>` / `Option<枚举>` / `Option<标量>`
  仍线性 `[tag][payload]`（`Option<值类型>` 表项「暂列未迁移」）。
- **迁移代价（小）**：表示层已具备，无需新 GC 类型；剩余工作集中在语义：
  1) `Some(expr)` 构造时对「接口静态类型 + 值语义 struct 实现者」补
     `deep_copy_iface_impl_value`（当前 17b 只挂在直接承载点，Option 载荷未挂，
     实测三模式 alias，cjc 为拷贝）；
  2) `Option<值类型>` 若要 GC 化需新增「可空 + payload struct」表示或统一
     装箱，属另一项独立工作量（当前线性表示可用，无紧迫性）。
- **风险**：Option 是高频容器，深拷贝引入的分配成本需 bench 评估；接口载荷
  装箱后 `is`/`as`/解包路径已由 16a 覆盖。

### 2.2 Result<T,E>

- **表示**：`Result` 当前**全线性**——`gc.rs` 明确把 `Result/Tuple/Map/Slice/
  Function` 列为「仍为线性表示」的容器（`collect_class_refs_in_nonvalue_containers`
  注释 + `Type::Result(..)` 各分发分支均走线性）。即使 `T`/`E` 是 GC 类/接口，
  Result 盒本身仍是线性 `[tag][payload]` 槽，载荷按线性 i32 指针承载。
- **迁移代价（中）**：需要新增 Result 的 GC 容器类型或统一走「tag + anyref 载荷」
  盒（类似 `$AnyBox`），并覆盖 `Ok/Err` 构造、`match`/解包、`?`（`getOrThrow`）
  等消费点；同时接口载荷需复用 16a/18a 装箱、值语义 struct 载荷需深拷贝。
- **建议**：优先级低于「装箱缺口收口」，暂保持线性表示；作为独立后续项
  （与 `Option<值类型>` 一起规划）。

## 3. 一句话结论

1. **自动开启 proto：暂不推荐**——装箱已覆盖常见承载点，但构造实参、静态接口
   字段、`ArrayList<接口>` 三处仍发射非法 wasm，且默认方法体/`implements` 混用
   两处自动排除未解除；维持 env 门控，按 §1.4 顺序收口后再灰度。
2. **Option<接口实现者>：表示已就绪（可空 `$GObject` + `$IBox$` 载荷），代价主要在
   补 Some 值语义深拷贝；`Option<值类型>`/Result 仍线性，迁移代价中低、优先级低。**
