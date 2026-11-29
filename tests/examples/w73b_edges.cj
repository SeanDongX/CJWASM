// w73b：累积遗留边回归
//   1) HashMap.remove 返回 Option<V>（String/Int64/struct 键）
//   2) 迭代器值（iterator()/enumerate() 作值保存、next() 协议、for-in 迭代器变量）
//   3) 泛型类前缀静态工厂 `Gen<Int64>.of(7)`（方法类型实参由实参推断）
//   4) 跨实例化方法调用的 λ 参数类型注入（`d.map<Int64>({ s => s.size })`）
//   5) 返回闭包的函数 / 柯里化（`let f: (Int64)->Int64 = addTo(5)`）
import std.collection.*

class Gen<T> {
    let v: T
    init(v: T) { this.v = v }
    func get(): T { return v }
    static func of<U>(x: U): Gen<U> { return Gen<U>(x) }
}

struct K <: Hashable & Equatable<K> {
    let id: Int64
    init(id: Int64) { this.id = id }
    public func hashCode(): Int64 { return id }
    public operator func ==(other: K): Bool { return id == other.id }
    public operator func !=(other: K): Bool { return id != other.id }
}

class Box<T> {
    let v: T
    init(v: T) { this.v = v }
    func map<U>(f: (T) -> U): Box<U> { return Box<U>(f(v)) }
    func get(): T { return v }
}

func mape<T, U>(x: T, f: (T) -> U): U { return f(x) }

func addTo(a: Int64): (Int64) -> Int64 {
    return { b => a + b }
}

func twice(f: (Int64) -> Int64, x: Int64): Int64 { return f(f(x)) }

main(): Int64 {
    // ── 1. HashMap.remove → Option<V> ──
    let m = HashMap<String, Int64>()
    m["a"] = 1
    m["b"] = 2
    let r1 = m.remove("a")
    println(r1.isSome())
    println(r1.getOrThrow())
    let r2 = m.remove("zz")
    println(r2.isNone())
    println("size=${m.size}")
    m.remove("b")
    println("size2=${m.size}")
    let si = HashMap<Int64, String>()
    si[7] = "seven"
    println(si.remove(7).getOrThrow())
    println(si.remove(9).isNone())
    let sm = HashMap<K, Int64>()
    sm[K(1)] = 100
    println(sm.remove(K(1)).getOrThrow())
    println(sm.remove(K(2)).isNone())

    // ── 2. 迭代器值 ──
    let arr = [10, 20, 30]
    let it = arr.iterator().enumerate()
    var sum = 0
    var o = it.next()
    while (o.isSome()) {
        let (i, v) = o.getOrThrow()
        sum = sum + i * 100 + v
        o = it.next()
    }
    println(sum)
    let it2 = arr.iterator()
    var total = 0
    for (x in it2) { total = total + x }
    println(total)
    let e = arr.iterator().enumerate()
    var t2 = 0
    for ((i, v) in e) { t2 = t2 + i + v }
    println(t2)

    // ── 3. Type<Args>.of(arg) ──
    println(Gen<Int64>.of(7).get())
    println(Gen<String>.of("hi").get())
    println(Gen<Int64>.of("s").get())

    // ── 4. λ 参数类型注入 ──
    let d = Box<String>("hello")
    println(d.map<Int64>({ s => s.size }).get())
    let n = Box<Int64>(21)
    println(n.map<Int64>({ x => x * 2 }).get())
    println(mape("abcd", { s => s.size }))

    // ── 5. 返回闭包 / 柯里化 ──
    let f: (Int64) -> Int64 = addTo(5)
    println(f(10))
    println(twice(addTo(1), 3))
    println(addTo(addTo(1)(2))(4))
    return 0
}
// 预期输出: 0
