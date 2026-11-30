# 任务包 #4 阶段 1 设计：ArrayList<ref> 载荷迁移 GC array-of-ref

> 基线：`gc-wasmgc` @ sync #12（合并 compat-full@abefe62，2026-11-29）
> 目标：`--gc` 下元素为 GC 可表示引用（String / 类 ref / anyref / Option<ref>）的
> `ArrayList<T>` 从「线性 i32 头 + i64 槽」改为 GC struct + `(array (mut anyref))`；
> 标量元素保持线性；默认路径**逐字节不变**。
> 护栏示例：`tests/examples/gc_arraylist_refs.cj`（pkg4(c)，已锁定两种模式下可观测行为一致）。

---

## 1. 现状与根因（pkg3(b) 细化）

`--gc` 下 `ArrayList` 值仍是**线性 i32 头**：

```
[0] len: i32   [4] cap: i32   [8] data: i32(线性基址)   [12] modCount: i32
```

data 区为 8 字节槽（`i64` 槽；Float 按位重解释存储）。GC 引用（`(ref $Str)`、
`(ref $Class)`、`(ref $AnyBox)` 等）无法放进线性内存，因此当前用两道安全网把
整个程序/容器逼回线性：

- `string_must_fallback`（`src/chir/gc.rs:472`）经 `is_linear_container_of_string`
  （`:393`）识别 `Struct("ArrayList",[String])` 等，命中后 `gc_string = false`；
- `mark_unsafe_ty`（`:180`）经 `collect_container_structs`（`:137`）把
  `ArrayList<类>` 的元素类标为 unsafe，类退回线性；
- `ArrayList<Any>` 的 `Any` 载荷经 `Any` 安全网回退线性 `[tag][payload]` 盒。

结果：String/类/Any 进入 ArrayList 时整个容器（乃至程序）退回线性，`--gc` 的
GC array-of-ref 能力没有覆盖到集合。

## 2. 目标表示

```
$GArrayList = struct {
    len: i32,
    cap: i32,
    data: (ref null $RefArr),   // 可空以便 struct.new_default 初始化
    modCount: i32,
}
$RefArr = (array (mut anyref))  // 统一 anyref 元素槽
```

- `T = Any` 时**复用 pkg2 既有 `any_array`**（`(array (mut (ref null $AnyBox)))`，
  `GcTypeMap::any_array_type_index`），不再新建数组类型；`$GArrayList` 的 `data`
  字段类型需按元素族选择（`any_array` 或 `$RefArr`），因此每个单态化
  `ArrayList<T_ref>` 生成一个 `$GArrayList$<T>`（字段布局相同、data 堆类型不同），
  与现有「叶子类 → 一个 GC struct」的单态化命名一致（`Name$T1$T2`）。
- 元素写入统一经 `ref.cast`/隐式子类型转为 `anyref`；读取时按 `T` 用
  `ref.cast (ref $T)` / `ref.as_non_null` 收紧（String 可空 `(ref null $Str)`，
  类非空，Any 为 `(ref null $AnyBox)`）。
- **值形态变化**：`ArrayList<T_ref>` 的值由 i32（线性头指针）变为
  `(ref null $GArrayList$T)`，这是波及面最大处——所有传参/返回/字段/局部/
  `Option<ArrayList>` 的 wasm 槽类型随之变化。

### 2.1 类型映射

`GcTypeMap::gc_wasm_ty(Struct("ArrayList",[T]))`：
- 若 `T` 为 GC 可表示引用（String / 类 / 结构体 / Any / Option<ref> / Array<ref>）
  → `(ref null $GArrayList$T)`（可空，与 Option 一致，便于默认化）；
- 否则（标量 `T`）→ 保持 `ty.to_wasm()`（i32 线性头）。

`gc_field_ty` 对含 `ArrayList<T_ref>` 字段返回可空 ref 存储（既有逻辑自动覆盖）。

## 3. 运行时助手（四表同序）

新增 `__gc_arraylist_*`，**必须**在四处按同一顺序登记：

1. `src/chir/gc.rs`：类型段索引分配（`$GArrayList$*`、`$RefArr` 的 rec group 计数）；
2. `src/codegen/chir_codegen.rs`：类型段发射（`CompositeType`/`StructType`/`ArrayType`）；
3. `src/codegen/chir_codegen.rs::register_rt_func_types`（或等价形参类型表）；
4. `src/codegen/chir_codegen.rs::RT_NAMES` 发射 + `src/chir/lower.rs::rt_names` 镜像
   （**与 GC String 助手同段追加在 RT_NAMES 之后**，沿用 `extra_gc_rt` 常量派生，
   修正 pkg3(d) 遗留的硬编码偏移）。

助手清单（建议签名，elem 一律 `anyref`）：

| 助手 | 签名 | 语义 |
|---|---|---|
| `__gc_arraylist_new` | `() -> (ref $GArrayList)` | 空表，cap=0，data=null |
| `__gc_arraylist_append` | `((ref $GArrayList), anyref) -> ()` | 追加，满则 2× 扩容 |
| `__gc_arraylist_get` | `((ref $GArrayList), i32) -> anyref` | 越界 trap（cjc 语义） |
| `__gc_arraylist_set` | `((ref $GArrayList), i32, anyref) -> ()` | 写入 |
| `__gc_arraylist_insert` | `((ref $GArrayList), i32, anyref) -> ()` | 中间插入 + 右移 |
| `__gc_arraylist_remove` | `((ref $GArrayList), i32) -> anyref` | 返回被删元素 + 左移 |
| `__gc_arraylist_size` | `((ref $GArrayList)) -> i32` | len |
| `__gc_arraylist_clone` | `((ref $GArrayList)) -> (ref $GArrayList)` | 浅拷贝（引用元素复制指针） |
| `__gc_arraylist_grow` | `((ref $GArrayList), i32) -> ()` | 扩容内部助手 |

扩容：`array.new_default(newcap)` + `array.copy(dst,0,src,0,len)` + `struct.set data`，
cap 0→4 起步，之后 2×（与线性 `emit_arraylist_append` 一致）。

## 4. lower_expr 全部 ArrayList 分支（迁移清单）

`obj_ty = Struct("ArrayList",[T])` 的每一处，在「`--gc` 且 `T` 为 ref」时改派 GC 助手；
标量与默认路径保持原线性实现。位置（`src/chir/lower_expr.rs`）：

| 语义 | 位置 | 默认实现 | --gc(ref) 改派 |
|---|---|---|---|
| 构造 `ArrayList<T>()` | 6382 | `__arraylist_new` | `__gc_arraylist_new` |
| 构造 `(collection)` | 6439 | 逐元素插入 | 遍历源集合 → `__gc_arraylist_append` |
| 构造 `(size, {i=>init})` | 6448 | 逐元素 init | 同左，元素值直接为 ref |
| 下标读 `a[i]` | 6108 | `__arraylist_get` | `__gc_arraylist_get` + ref.cast |
| 下标写 `a[i]=v` | AssignTarget 路径（lower_stmt/lower_expr 的 Subscript 赋值） | `__arraylist_set` | `__gc_arraylist_set` |
| `add(v)` | 10968 | `__arraylist_append` | `__gc_arraylist_append` |
| `append(v)` | 11022 | `__arraylist_append` | 同 add |
| `get(i)` | 11051 | `__arraylist_get` | `__gc_arraylist_get` + ref.cast |
| `set(i,v)` | 11078 | `__arraylist_set` | `__gc_arraylist_set` |
| `remove(i)` | 11107 | `__arraylist_remove` | `__gc_arraylist_remove` + ref.cast |
| `size()` | 11126 | 读线性头 len | `__gc_arraylist_size` |
| `isEmpty()` | 11140 附近 | size==0 | size 助手 == 0 |
| `clone()` | 11163 | `lower_arraylist_clone` | `__gc_arraylist_clone` |
| `contains(v)` | 10883 | `lower_arraylist_contains`（按 elem 分派 str/struct/i64） | 逐元素：String 内容相等 / 类指针相等 / Any 解盒比较 |
| `removeIf(pred)` | 10872 | `lower_arraylist_remove_if` | 逐元素调用谓词闭包，按结果压缩原 array |
| `sort()` | 10892 | 通用 `lower_sort_call`（槽比较） | 按元素真实值比较（String 内容 / 数值 / 类引用按 `<` 运算符若有） |
| `slice(range)` | 10900 | `lower_arraylist_slice_range` | `array.new_default` + `array.copy` 区间 |
| `toArray()` | 10999 | 新建线性数组 | `array.new_default` + `array.copy` |
| for-in `for (x in a)` | lower_stmt 880 区域 | 读线性头 len/data、i64 槽 | 读 `$GArrayList` len/data、`array.get` + ref.cast |
| 打印 `"[e0, e1]"` | 4040 | 逐元素 ToString | 每元素 ref.cast 后走 GC ToString/打印 |
| `+` 拼接 | 4184 | 先 toArray | 先 toArray（GC 数组）+ GC 数组拼接 |

**w81d 未合入项**（本基线 abefe62 尚无；w81d 合入后追加）：`first()`/`last()`/
`reverse()` 目前不在 lower_expr（`grep` 仅 Array 的 `reverse` 与 tuple 的 first/last）。
w81d 落地时同步补 --gc(ref) 分支与 type_inference。

`type_inference` 返回类型（`src/chir/type_inference.rs`）：
- 1260 行：`clone`/`slice` → `ArrayList<T>`；`toArray` → `Array<T>`；
  `contains`/`isEmpty` → Bool；`removeIf`/`sort` → Unit；
- 1427 行：`append`/`add`/`set`/`clear` → Unit；`get`/`remove`/`size` → Int64
  （**pkg4(a) 需把 `get`/`remove` 改为 `T`**，否则 String/类元素取回被当 Int64）；
- 787 行：下标 → `T`；1947 行：for-in 元素 → `T`。
- 这些返回类型在两种模式下都应返回 `T`；线性路径元素存 i64 槽，`get/remove`
  目前按 Int64 返回仅对数值成立，ref 元素必须返回 `T` 以便后续 ref 操作。

## 5. 安全网豁免

- `string_must_fallback` / `is_linear_container_of_string`：把
  `Struct("ArrayList",[T])`（T 可 GC 表示时）加入**豁免容器**（同 Option/Array），
  不再因 String 元素触发整程序 `gc_string=false`。
- `mark_unsafe_ty` / `collect_container_structs`：`ArrayList<类>` 不再把元素类标
  unsafe；类保持 GC struct。
- `Any` 回退：`ArrayList<Any>` 在 `Any` 可 GC（`any_box_type_index.is_some()`）时
  不复用 `any_array` 之外的线性盒；若 `Any` 整体回退（`disable_any_box`），
  `ArrayList<Any>` 一并回退线性。
- **ANY_REF_LEAK 路由**：编译期安全网发现「GC ref 泄漏到仍需线性表示的槽
  （未迁移容器/线性 scratch/无 GC 类型的字段）」时，按容器粒度回退：
  `ArrayList<T_ref>` → 若 T 整体可 GC 则走 GC struct，否则整容器退回线性
  （等价现有 `exclude`/`disable_*` 机制，需在 `GcTypeMap` 增加按容器的回退标记，
  避免一次泄漏把整程序 String/Any 全部关掉）。

## 6. 默认路径红线

所有改动由 `gc_types.enabled`（`--gc`）门控；标量 elem 的 `ArrayList` 继续线性。
门禁：默认路径 **non-gc_*.cj 112 示例逐字节一致**（vs compat@abefe62 实建二进制），
conformance 5132/19917 不变，`--gc` 120/120 无 trap，`--gc` 确定性一致。

## 7. 阶段 2/3 拆分

- **阶段 2（pkg4(a)）**：实现 `--gc` 且 elem 为 ref（String/类/anyref/Option<ref>）
  的 ArrayList 路径；`gc_arraylist_refs.cj` 扩展为真实 anyref 载荷（--gc 下
  String/类元素不再回退线性）；默认逐字节不变。
- **阶段 3（pkg4(b)）**：放行「字段全 GC 可表示的泛型单态化实例」（`Box$Any` 等），
  ANY_REF_LEAK 把此类载荷路由到 GC。

## 8. 风险

1. `ArrayList` 值 i32→ref 波及所有传参/返回/字段/比较，需全量 `--gc` 示例回归；
2. `sort`/`clone`/`contains` 需按元素真实值（String 内容、Any 解盒）比较；
3. 四表同序若错位，GC 助手索引整体偏移（pkg3(d) 已踩过 `extra_gc_rt` 硬编码坑）；
4. 必须同时保默认逐字节门 + conformance + `--gc` 120 示例。
