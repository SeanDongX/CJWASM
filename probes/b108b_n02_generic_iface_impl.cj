// b108b_n02: 新面 — 泛型接口 + 默认方法，class/struct 泛型实现者两种实参，
// 以及 Array<Getter<Int64>> 的接口容器多态派发。
interface Getter<T> {
    func get(): T
    func twice(): T {
        return get()
    }
}

class GBox<T> <: Getter<T> {
    GBox(let v: T) {}
    public func get(): T { return v }
}

struct SWrap<T> <: Getter<T> {
    SWrap(let v: T) {}
    public func get(): T { return v }
}

main() {
    let a = GBox<Int64>(7)
    println(a.get())
    println(a.twice())
    let b = GBox<String>("x")
    println(b.get())
    let c = SWrap<Int64>(9)
    println(c.get())
    let arr: Array<Getter<Int64>> = [GBox<Int64>(1), SWrap<Int64>(2), GBox<Int64>(3)]
    var s: Int64 = 0
    for (x in arr) {
        s = s + x.get()
    }
    println(s)
    // 注：`is SWrap<Int64>`（泛型结构体具体实例）为已知单态化限制，另行文档化。
}
