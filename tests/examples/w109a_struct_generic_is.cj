// w109a 回归：泛型结构体具体实例判别 `x is SWrap<Int64>`（此前落入 Nop，
// 输出空；结构体是值类型，`is` 在编译期按（模板名, 类型实参）判定）。
struct SWrap<T> {
    SWrap(let v: T) {}
}

struct Pair<A, B> {
    Pair(let a: A, let b: B) {}
}

struct Point {
    Point(let x: Int64, let y: Int64) {}
}

main(): Int64 {
    let w = SWrap<Int64>(5)
    println(w is SWrap<Int64>)
    println(w is SWrap<String>)
    let w2 = SWrap<String>("z")
    println(w2 is SWrap<String>)
    println(w2 is SWrap<Int64>)
    let p = Pair<Int64, String>(1, "a")
    println(p is Pair<Int64, String>)
    println(p is Pair<String, Int64>)
    let pt = Point(1, 2)
    println(pt is Point)
    return 0
}
// 预期输出: 0
