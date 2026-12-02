// w115a 回归：泛型容器实参不变性 + 静态泛型调用实参 + Any 盒 Range 判型。
// 1) 泛型容器类型实参不变性：类型实参一致的 ArrayList<Getter<Int64>> 转发合法；
//    （不一致的 ArrayList<Getter<String>> 由 sema 拒绝，见 w115a_tests）
// 2) struct 静态泛型调用 S.id<Int64>(42) / S.id<String>("hi") 合法；
// 3) `let a: Any = 1..3` 后 `a is Range<Int64>` 为 true，`is Int64`/类对象判型为 false。
import std.collection.*

interface Getter<T> {
    func get(): T
}

class GBox<T> <: Getter<T> {
    GBox(let v: T) {}
    public func get(): T { return v }
}

func sumAll(list: ArrayList<Getter<Int64>>): Int64 {
    var s = 0
    for (g in list) {
        s = s + g.get()
    }
    return s
}

struct S {
    static func id<T>(x: T): T { return x }
}

class C { }

main(): Int64 {
    let ls = ArrayList<Getter<Int64>>()
    ls.add(GBox<Int64>(4))
    println(sumAll(ls))

    println(S.id<Int64>(42))
    println(S.id<String>("hi"))

    let a: Any = 1..3
    println(if (a is Range<Int64>) { "range" } else { "not-range" })
    println(if (a is Int64) { "int" } else { "not-int" })
    let c: Any = C()
    println(if (c is Range<Int64>) { "c-range" } else { "c-not-range" })
    return 0
}
// 预期输出: 0
