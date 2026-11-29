// w77a：隐式方法级泛型回归调和
//  1 非泛型类上的方法级泛型隐式调用（`Counter.convert<U>` 无显式 <U>）
//  2 接口接收者（`IBox<String>`/`IBox<Int64>`）的隐式 `map<U>`（含链式）
//  3 具体泛型类 `GenBox<T>` 的隐式 `map<U>`（保留尽早修复）
// 对照 cjc 1.0.5 实测 stdout（逐字节一致）。

interface IBox<T> {
    func get(): T
    func map<U>(f: (T) -> U): IBox<U>
}

class GenBox<T> <: IBox<T> {
    let v: T
    init(v: T) { this.v = v }
    public func get(): T { return v }
    public func map<U>(f: (T) -> U): IBox<U> { return GenBox<U>(f(v)) }
}

class Counter {
    let n: Int64
    init(n: Int64) { this.n = n }
    func convert<U>(f: (Int64) -> U): U { return f(n) }
}

main(): Int64 {
    // 1 非泛型类：隐式方法级泛型，λ 返回 Int64 / String
    let c = Counter(7)
    println(c.convert { x => x + 1 })
    println(c.convert { x => "c${x}" })
    // 2 接口接收者：隐式 map<U>，单跳与链式
    let b: IBox<String> = GenBox<String>("abc")
    println(b.map { s => s.size }.get())
    let n: IBox<Int64> = GenBox<Int64>(21)
    println(n.map { x => x * 2 }.map { y => y + 1 }.get())
    // 3 具体泛型类：Bool / String 返回类型
    println(GenBox<Int64>(9).map { x => x > 4 }.get())
    println(GenBox<Int64>(5).map { x => "v${x}" }.get())
    return 0
}

// 预期输出: 0
