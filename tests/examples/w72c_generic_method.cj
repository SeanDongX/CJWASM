// 预期输出: 2
// w72c 回归：泛型接口的泛型方法 `map<U>(f: (T) -> U): Box<U>` 的方法级单态化。
//  1 接口 Box<T> + 类 GenBox<T> 实现泛型方法 map<U>，调用点显式 map<Int64>/map<String>；
//  2 同一 Box<Int64> 上多个方法级实例化并存（map$Int64 / map$String）；
//  3 非泛型类上的泛型方法 convert<U>；
// 对照 cjc 1.0.5 实测 stdout（逐字节一致）。

interface Box<T> {
    func get(): T
    func map<U>(f: (T) -> U): Box<U>
}

class GenBox<T> <: Box<T> {
    let v: T
    init(v: T) { this.v = v }
    public func get(): T { return v }
    public func map<U>(f: (T) -> U): Box<U> {
        return GenBox<U>(f(v))
    }
}

// 非泛型类上的泛型方法
class Counter {
    let n: Int64
    init(n: Int64) { this.n = n }
    public func convert<U>(f: (Int64) -> U): U { return f(n) }
}

main() {
    let b: Box<Int64> = GenBox<Int64>(10)
    println(b.get())
    let c = b.map<Int64>({ x => x + 1 })
    println(c.get())
    let d = b.map<String>({ x => "v" + x.toString() })
    println(d.get())
    let cnt = Counter(7)
    println(cnt.convert<String>({ x => "n" + x.toString() }))
    let f = b.map<String>({ x => x.toString() + "!" })
    println(f.get())
    println(f.get().size - 1)
}
