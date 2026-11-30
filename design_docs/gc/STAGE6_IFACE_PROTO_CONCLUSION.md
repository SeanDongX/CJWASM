# 阶段 6c —— 接口 GC 最小原型：可行性评估与停止结论

> 生成：2026-11-30 · 分支 `gc-wasmgc` · HEAD `bad0667`（阶段 6b-4 后）
> 依据：`.compat-run/gc-bench/STAGE5_IFACE_DESIGN.md` §3（共同根 + G7 ref.test）
> **结论：本阶段不实施原型，按任务边界记录设计结论与阻塞点，移交阶段 7。**

## 1. 目标原型（设计文档 §3）

`trait Shape { func area(): Int64 }` + `class Sq <: Shape`；
`--gc` 下 `let s: Shape = Sq(3); println(s.area())` 走 GC 对象 + 共同根
`$GObject`，虚调用经 `ref.test` 链；默认路径字节不变。

## 2. 现状核对（与设计的差异，均为已实现的硬前提）

1. **实现接口的类整体排除出 GC**：`src/chir/gc.rs` `group_ok` 中
   `cd.implements.is_empty()`；且解析器把 `class Sq <: Shape` 的首个超类型记入
   `extends`（sync #14 注释），`GcTypeMap::build` 对「extends 指向接口」的类**强制
   加入 unsafe_names**（保持线性）。原型必须同时改这两处，否则 `Sq` 对象仍是线性 i32。
2. **接口静态类型的 wasm 表示是 i32**：`gc_wasm_ty` 对 `Type::Struct("Shape")` 走
   `type_of`（仅 class struct 命中）→ 未命中回落 `to_wasm()=i32`。原型需要新增
   「接口名 → `(ref null $GObject)`」映射。
3. **共同根不存在**：GC rec group 中所有 class struct 当前无公共 supertype；
   加入 `$GObject` 需要同时改 `build_from_classes_with` / `exclude` /
   `disable_any_box` / `reindex_arraylists` 的索引分配（当前全部按「class structs →
   Any 盒 → class array → Any array → String → `$GArr$Str` → 尾部容器」固定顺序硬编码
   偏移；共同根插在任一处都会移动后续全部索引）。
4. **派发侧已就绪**：`build_virtual_dispatch_args`（lower_expr 24659）在
   `distinct.len() >= 2` 且接收者 wasm 类型是 GC ref 时已生成 `ref.test` 链（G7），
   因此**核心新代码不在派发**，而在表示一致性与安全网。
5. **安全网隐含「接口值=线性 i32」**：`is_linear_container_of_string`、
   `collect_chir_unsafe`（接口实现类 ref 进入线性槽判定 `bad={"Sq"}`）、
   `$AnyBox` 线性/GC 盒选择、线性容器（Array/Option/Map/元组）承载接口字段等，
   都把接口实现类视为线性对象；接口静态槽一旦变 ref，这些扫描与回退规则需同步重写，
   否则一处遗漏即 wasm 校验失败（可测）或安全网误回退（性能回退）。

## 3. 为什么判定「触碰面超过预期」而停止

按 §3 原计划改动点粗算（均为**核心 lowering/类型系统**文件）：

| 文件 | 必需改动 | 性质 |
|---|---|---|
| `src/chir/gc.rs` | `$GObject` 共同根登记 + 全部索引重排路径（build/exclude/disable_*/reindex）；`group_ok` 白名单 + 解除 extends-interface 强制 unsafe；`gc_wasm_ty` 接口→root ref | 核心 |
| `src/codegen/chir_codegen.rs` | rec group 发射 root struct（位置/`has_subtype`/非 final）；默认路径不受影响的门控 | 核心 |
| `src/chir/lower_expr.rs` | `build_virtual_dispatch_args` 入口按接口静态类型进入 ref.test 链（现依赖接收者已是 ref，需保证接口局部/参数/返回全部 ref 化） | 核心 |
| `src/chir/lower.rs` | `collect_chir_unsafe` 对「接口值 ref」的白名单/回退规则 | 安全网核心 |

> 4 个核心文件（> 任务约定的 3 个）且第 1 项会移动**所有** GC 类型索引——这是阶段 4~6
> 全部容器助手/类型段顺序的单源约定，任何遗漏都会让「默认逐字节一致 / --gc 确定性 /
> conformance」三个硬门禁同时失效。按任务边界「若触碰面超过预期（>3 文件核心 lowering）
> 则记录设计结论与障碍后停止」，**本阶段停止于评估，不提交半成品原型**（避免把
> 已验证绿的阶段 6 状态置于不可判定风险中）。

## 4. 阶段 7 建议（原型拆步，保持每步可回滚）

1. **7a 共同根（无接口）**：仅新增 `$GObject` 并把所有 class struct 挂到根上；不动接口
   候选。门禁全绿后再进 7b。索引重排集中在 gc.rs 一处 + codegen 一处，可单测
   `root_type_index`/tail 顺序。
2. **7b 单类放行**：把「extends 接口」的强制 unsafe 改为「仅当接口在白名单且实现类
   字段全 GC 可表示」；默认整程序不启用（env/编译标志 `--gc-iface-proto` 或程序级
   自动检测「单接口+单实现」），避免影响既有示例。
3. **7c 接口静态槽 ref 化**：`gc_wasm_ty(接口)=ref null $GObject`；同步
   `option_heap_index`/`array_index_of`/`is_linear_container_of_string`/
   `collect_chir_unsafe` 的接口规则；G7 派发已就绪，直接复用。
4. **7d 示例与门禁**：`gc_iface_proto.cj`（默认/--gc 输出一致），并追加 `Any` 盒/容器
   承载接口的负例（应触发安全网回退而非非法 wasm）。

## 5. 本阶段实际交付

- 阶段 6 全部代码路径（6b-1…6b-4）保持绿：lib 1776/0、system_test（163 例）默认+
  `CJWASM_GC=1` 全过、`--gc` 全示例确定性、默认产物 158/158 逐字节、conformance
  5132/5132 正 19917/20069 负。
- 本文档为 6c 的设计结论与阻塞清单（与 STAGE5_IFACE_DESIGN.md §3/§4 对齐）。
