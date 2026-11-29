// w78b 回归：小边（项 2/3/4）。
// - 项 2：内建 hashCode() —— Int64 为自身，String 为与 cjc 一致的 wyhash 内容哈希。
// - 项 3：HashMap<Option<String>, Int64> 中 None 与 Some("") 为不同键。
// - 项 4：`let it = arr.iterator().enumerate()` 非 for-in 用法 +
//         `while (let Some((i, x)) <- it.next())` 元组解构。
import std.collection.*

main(): Int64 {
    // 项 2：hashCode()
    println(5.hashCode())
    println((-1).hashCode())
    let x: Int64 = 42
    println(x.hashCode())
    println("abc".hashCode())
    println("".hashCode())
    println("hello".hashCode())
    println("中文".hashCode())

    // 项 3：Option<String> 键的 None / Some("")
    let m = HashMap<Option<String>, Int64>()
    m[None] = 100
    m[Some("")] = 200
    m[Some("a")] = 300
    println(m.get(None).getOrThrow())
    println(m.get(Some("")).getOrThrow())
    println(m.get(Some("a")).getOrThrow())
    println(m.contains(None))
    println(m.contains(Some("")))
    println(m.contains(Some("b")))
    println(m.size)
    m[Some("")] = 201
    println(m.get(Some("")).getOrThrow())
    println(m.get(None).getOrThrow())
    println(m.size)

    // 项 4：iterator().enumerate() 非 for-in + while-let 元组解构
    let arr = ["x", "y", "z"]
    let it = arr.iterator().enumerate()
    while (let Some((i, x)) <- it.next()) {
        println("${i}:${x}")
    }
    let arr2 = [10, 20, 30, 40]
    var it2 = arr2.iterator().enumerate()
    var total = 0
    while (let Some((i, v)) <- it2.next()) {
        total = total + i * v
    }
    println(total)
    return 0
}
