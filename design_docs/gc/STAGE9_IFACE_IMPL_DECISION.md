# 阶段 9c —— struct / 枚举接口实现者路线决策

> 分支 `gc-wasmgc` · 基 HEAD `2d6edc6`（9a）· 2026-11-30
> 依据：`STAGE6_IFACE_PROTO_CONCLUSION.md` §2/§4、`STAGE5_IFACE_DESIGN.md` §3
> 运行期口径：wasmtime 51.0.0（**注意**：本机 `wasm-validate` 1.0.42 对 WasmGC rec group
> 误报 `unexpected type form (got 0x4e)`，**不可**用于 GC 产物判定；一律以 wasmtime 实跑为准）。

## 1. 现状核对（实测）

| 程序 | 默认路径 | `--gc` 强制线性（proto 关） | 结论 |
|---|---|---|---|
| `struct Sq <: Shape`（接口值使用） | 9 | **9**（正确） | 强制线性已可用 |
| `enum E <: Desc`（接口值使用） | 1 | **1**（正确） | 强制线性已可用 |
| `class C <: Shape` + `struct S <: Shape`（同一接口混合实现者，接口值 `Array<Shape>`） | 23 | 23 | **混合**时：若 proto 开（仅 class 触发）→ `type mismatch: expected (ref null $type), found i32`；proto 关 → 23 正确 |

根因：proto 把接口静态类型映射为 `(ref null $GObject)`，class 实现者为 GC struct（ref），
struct（值类型，线性存储）/枚举（tagged，无 RTTI 头）实现者仍线性 i32 → 接口槽混用 ref 与 i32
→ 非法 wasm。故**只要某接口存在 struct/枚举实现者，该接口（乃至整个 proto）必须整体强制线性**。

## 2. 两方案成本评估

### 方案 A：装箱（box）
把 struct/枚举实现者包进一个 GC box struct（实现 `$GObject`，接口方法转发到内层值），接口
值统一为 `ref null $GObject`。

- 触碰面：`src/chir/gc.rs`（box 类型登记、box/unbox 构造）、`src/chir/lower_expr.rs`（接口值
  产生点：赋值/实参/返回/字段/数组/`Option` 元素 —— 凡把 struct/枚举静态值送进接口槽处需插
  box）、`src/codegen/chir_codegen.rs`（box struct 方法转发 / 字段布局）、`src/chir/lower.rs`
  （安全网细则）。值语义（struct 拷贝语义 vs box 共享）也需定义。
- 估时：核心 lowering + 类型系统 + codegen 3–4 文件，> 30 分钟且高风险（会移动接口值表示的所有
  位置）。**本轮不做。**

### 方案 B：强制线性（forced-linear）
保留 struct/枚举实现者为线性；接口一旦有 struct/枚举实现者，整程序接口表示退回全线性。
- 触碰面：仅 `src/chir/gc.rs` `GcTypeMap::build`（自动开启谓词 + 7c 安全网）——**本轮已实现**。
- 成本：约 20 行；无新表示、无 box 分配、无 codegen 改动。
- 代价：含 struct/枚举实现者的接口不享受 GC（列级回收损失）。实测这类程序多为值语义小对象，
  分配压力远低于 class 容器，损失可接受。

## 3. 决策

**采纳方案 B（强制线性）作为安全默认，方案 A（装箱）推迟至阶段 10+**，仅在 profiling 证明
「struct/枚举接口值 + 接口容器」是分配热点时再评估装箱。

本轮落地的强制线性安全网（`src/chir/gc.rs`）：
1. 自动开启谓词增加 `!struct_enum_impl_iface`（struct/枚举经 `TypeConstraint{param=自身名,
   bounds=接口}` 实现的检测），这类程序不自动开启 proto。
2. 7c 安全网条件改为 `!bad.is_empty() || struct_enum_impl_iface`——即便经 env 强制开 proto，
   只要存在 struct/枚举实现者即整体降级回线性（修复 env 强制路径的 pre-existing 非法 wasm）。

验证：mixed（class+struct）`--gc` 自动 → proto 关 → 23；env 强制 `proto=1` → 安全网降级 → 23；
struct-only → 9、enum-only → 1 均正确。自动开启面保持 13/168（13 例均无 struct/枚举实现者）。

## 4. 遗留 / 阶段 10 建议
- 装箱方案（A）的价值与实现，留待「接口 itable 槽 / Any 盒接口载体」一并设计（阶段 10 主题）。
- `wasm-validate` 与 WasmGC 的不兼容应写入验证口径说明，避免后续 agent 以旧 validator 误判。
