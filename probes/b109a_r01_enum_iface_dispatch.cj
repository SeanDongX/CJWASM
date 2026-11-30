// b109a_r01: w109a 回归 — 泛型枚举经接口静态类型派发。
// 覆盖：(1) 覆写方法的接口派发（模板方法合并多实例化候选：Int64/String 两实例）；
// (2) 泛型接口默认方法经接口静态类型派发（枚举特化实例合成 E$Int64.twice/label）；
// (3) 与 class/struct 混排的 type-id 虚派发中枚举分支。
interface I {
    func kind(): Int64
}

enum GBox<T> <: I {
    | V(T)
    | Empty
    public func kind(): Int64 {
        match (this) {
            case V(_) => 1
            case Empty => 0
        }
    }
}

interface Getter<T> {
    func get(): T
    func twice(): T { return get() }
    func label(): Int64 { return 77 }
}

enum E<T> <: Getter<T> {
    | G(T)
    | N
    public func get(): T {
        match (this) {
            case G(v) => v
            case N => throw Exception("n")
        }
    }
}

class C <: I {
    C(let n: Int64) {}
    public func kind(): Int64 { return n * 10 }
}

struct S <: I {
    S(let n: Int64) {}
    public func kind(): Int64 { return n + 100 }
}

main() {
    // (1) 覆写方法，仅泛型枚举实现者，两个实例化
    let xs: Array<I> = [GBox<Int64>.V(5), GBox<Int64>.Empty, GBox<String>.V("x")]
    for (x in xs) {
        println(x.kind())
    }
    // (2) 泛型接口默认方法
    let a: Getter<Int64> = E<Int64>.G(7)
    println(a.get())
    println(a.twice())
    println(a.label())
    // (3) class/struct/枚举混排
    let ys: Array<I> = [GBox<Int64>.V(1), C(2), S(3), GBox<Int64>.Empty]
    var total: Int64 = 0
    for (y in ys) {
        total = total + y.kind()
    }
    println(total)
}
