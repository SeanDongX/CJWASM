// 预期输出: 0
// w65b 回归：extend receiver 绑定 / 泛型 extend 实例化 / 接口默认方法虚派发 /
//            接口 prop 经接口类型读取 / 多级 super 链与继承 protected 字段。
// 对照 cjc 1.0.5 实测输出（stdout 逐字节一致）。

// ── 1. extend：类 / 内建 Int64 / String 的 receiver 绑定 ──
class Dog {
    var n: Int64
    init(n: Int64) { this.n = n }
}

extend Dog {
    func bark(): String { return "woof" + n.toString() }
}

extend Int64 {
    func twice(): Int64 { return this + this }
}

extend String {
    func shout(): String { return this + "!" }
}

// ── 2. extend 实现接口 + 泛型 extend 实例化 ──
interface Named {
    func name(): String
}

class Cat {
    var n: Int64
    init(n: Int64) { this.n = n }
}

extend Cat <: Named {
    public func name(): String { return "cat" + n.toString() }
}

class Pair<T> {
    let a: T
    let b: T
    init(a: T, b: T) { this.a = a; this.b = b }
}

extend<T> Pair<T> {
    func swapped(): Pair<T> { return Pair<T>(b, a) }
}

struct Money {
    var c: Int64
    init(c: Int64) { this.c = c }
}

extend Money {
    operator func +(o: Money): Money { return Money(c + o.c) }
}

// ── 3. 接口默认方法体内调用抽象方法（虚派发） ──
interface Shape {
    func area(): Int64
    func describe(): String { return "shape area=" + area().toString() }
}

class Square <: Shape {
    var s: Int64
    init(s: Int64) { this.s = s }
    public func area(): Int64 { return s * s }
}

class Rect <: Shape {
    var w: Int64
    var h: Int64
    init(w: Int64, h: Int64) { this.w = w; this.h = h }
    public func area(): Int64 { return w * h }
    public func describe(): String { return "rect " + (w * h).toString() }
}

// ── 4. 接口 prop 经接口类型读取 + 默认方法用 prop ──
interface HasName {
    prop name: String
    func greet(): String { return "hi " + name }
}

class Person <: HasName {
    private var _n: String
    init(n: String) { _n = n }
    public prop name: String {
        get() { return _n }
    }
}

class Robot <: HasName {
    private var id: Int64
    init(id: Int64) { this.id = id }
    public prop name: String {
        get() { return "R" + id.toString() }
    }
}

// ── 5. 多级 super 链 + 继承 protected 字段 ──
open class Base {
    protected var x: Int64
    init(x: Int64) { this.x = x }
    public open func f(): Int64 { return x }
    public func g(): Int64 { return f() + 1 }
}

open class Mid <: Base {
    init() { super(10) }
    public open override func f(): Int64 { return super.f() + 5 }
}

class Leaf <: Mid {
    init() { super() }
    public override func f(): Int64 { return super.f() + 100 + x }
}

main(): Int64 {
    let d = Dog(7)
    println(d.bark())
    println(21.twice())
    println(d.n.twice())
    println("hi".shout())

    let c = Cat(3)
    println(c.name())
    let nm: Named = c
    println(nm.name())

    let p = Pair<Int64>(1, 2)
    let q = p.swapped()
    println("${q.a},${q.b}")

    let m = Money(5) + Money(7)
    println(m.c)

    let xs: Array<Shape> = [Square(3), Rect(2, 5)]
    for (s in xs) {
        println(s.describe())
    }

    let hs: Array<HasName> = [Person("ann"), Robot(9)]
    for (h in hs) {
        println(h.name)
        println(h.greet())
    }
    let r: HasName = Robot(7)
    println(r.name)

    let mi = Mid()
    println(mi.f())
    println(mi.g())
    let lf = Leaf()
    println(lf.f())
    println(lf.g())
    let b: Base = lf
    println(b.f())
    println(b.g())
    return 0
}
