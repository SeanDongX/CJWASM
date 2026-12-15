// §pkg3(a)：struct/class 字段类型为 Any → anyref（--gc）。类（GC struct）的 Any
// 字段以 anyref（可空 `$AnyBox` ref）承载，构造/字段读写/`Any as T`/`Any is T` 均
// 走 GC 盒路径；默认线性路径一致。注意：值语义 struct 为线性布局（字段为线性 i32
// 槽），无法承载 GC ref，故本文件含值 struct 的 Any 字段时 Any 盒安全网回退线性
// ——输出仍一致（该 struct 场景验证正确性；纯类程序走 GC anyref 路径）。
// 预期输出: 843
class CHolder {
    var v: Any
    init(x: Any) { v = x }
    func get(): Any { return v }
    func set(y: Any) { v = y }
}

struct SHolder {
    var v: Any
    init(x: Any) { v = x }
}

class Point {
    var x: Int64
    init(n: Int64) { x = n }
}

main(): Int64 {
    var r = 0

    // class：构造 Int64 载荷 → toString
    let c = CHolder(7)
    if (c.get().toString() == "7") { r = r + 8 }

    // class：字段写 String → as String
    c.set("hi")
    if ((c.v as String ?? "no") == "hi") { r = r + 64 }

    // class：字段写类实例 → is 判定
    c.set(Point(5))
    if (c.v is Point) { r = r + 256 }

    // struct：Any 字段赋值 Int64 / 读 as
    var s = SHolder(41)
    if ((s.v as Int64 ?? -1) == 41) { r = r + 1 }

    // struct：Any 字段赋值 String / 读 as
    var s2 = SHolder("str")
    if ((s2.v as String ?? "no") == "str") { r = r + 2 }

    // struct：Any 字段赋值类实例 / is 判定
    var s3 = SHolder(Point(9))
    if (s3.v is Point) { r = r + 512 }

    return r
}
