// w220a: GC 模式下 std.collection 端操作 free 形态 `first(coll)` / `last(coll)`
// 作用于引用元素（String 等）ArrayList —— Array 视图是 GC array（ref），长度/元素
// 必须走 array.len / array.get；此前按线性头 Load offset 0 / 槽读取 → 模块非法。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：15
import std.collection.*
main(): Int64 {
    var r = 0
    let a = ArrayList<String>(["a", "b"])
    if ((first(a) ?? "") == "a") { r = r + 1 }
    if ((last(a) ?? "") == "b") { r = r + 2 }
    // 先赋给变量再取（非内联构造）
    if ((first(a) ?? "z") == "a") { r = r + 4 }
    // 空列表 → None
    let e = ArrayList<String>([])
    if (first(e).isNone()) { r = r + 8 }
    return r
}
