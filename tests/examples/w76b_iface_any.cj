// w76b：泛型接口默认方法特化（D4）、闭包存入泛型 struct 字段（D2）、
// Any 经泛型容器往返与 as/getOrThrow（D6）。
// cjc 1.0.5 可编译，stdout 逐字节一致。
interface I<T> {
    func f(x: T): T
    func twice(x: T): T { return f(f(x)) }
    func thrice(x: T): T { return f(twice(x)) }
}

class Inc <: I<Int64> {
    public func f(x: Int64): Int64 { return x + 1 }
}

class WrapS <: I<String> {
    public func f(x: String): String { return "[" + x + "]" }
}

interface Self<T> {
    func self(): Self<T>
    func value(): T
}

class A <: Self<Int64> {
    let v: Int64
    init(v: Int64) { this.v = v }
    public func self(): Self<Int64> { return this }
    public func value(): Int64 { return v }
}

struct Holder<T> {
    let fn: (T) -> T
    let val: T
    init(fn: (T) -> T, val: T) { this.fn = fn; this.val = val }
    func run(): T { return fn(val) }
}

class Box<T> {
    let v: T
    init(v: T) { this.v = v }
    func get(): T { return v }
}

main() {
    let i = Inc()
    println(i.twice(5))
    println(i.thrice(5))
    let w = WrapS()
    println(w.twice("a"))
    println(w.thrice("a"))
    let a: Self<Int64> = A(5)
    println(a.self().self().value())
    let h = Holder<Int64>({ x => x + 100 }, 5)
    println(h.run())
    let hs = Holder<String>({ s => s + s }, "ab")
    println(hs.run())
    let hb = Holder<Bool>({ b => !b }, true)
    println(hb.run())
    let b = Box<Any>(42)
    let x: Any = b.get()
    println((x as Int64) ?? -1)
    let b2 = Box<Any>("str")
    let s: Any = b2.get()
    println((s as String) ?? "none")
    let d: Any = 42
    println((d as Int64).getOrThrow().toString())
    if (d is Int64) { println("is-int") }
}
// 预期输出: is-int
