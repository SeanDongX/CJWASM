// b108b_r06: w107 回归 — 泛型单态 static 上下文（static 字段共享槽、
// static 函数间裸调用链、带泛型形参的 static 调用）。
struct G<T> {
    static var v: Int64 = 3
    static func add(a: Int64, x: T): Int64 {
        return a + v
    }
    static func twice(x: T): Int64 {
        return add(1, x) + add(2, x)
    }
    static func chain(x: T): Int64 {
        v = v + 1
        return twice(x) + add(3, x)
    }
}

struct H<T> {
    static func one(x: T): Int64 {
        return 1
    }
}

main() {
    println(G<Int64>.add(1, 0))
    println(G<String>.twice("x"))
    println(G<Int64>.chain(0))
    println(G<String>.add(0, "y"))
    println(H<Int64>.one(0) + H<String>.one("z"))
}
