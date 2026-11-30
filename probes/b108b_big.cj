// b108b_big: ≈380 行综合 —— 方案 A（class type-id 基址 128）派发面 + 三族实现者
// （class/struct/带载荷枚举）+ 三级接口继承默认方法 + 泛型接口/泛型类/泛型静态
// + is/as/Any 判型 + Array/ArrayList 容器 + struct static 全组合 + 三级类继承
// 字段布局 + 字符串插值内嵌方法调用。
import std.collection.*

// ── 1. 接口继承链（默认方法）────────────────────────────────────────────
interface Named {
    func name(): String
    func greet(): String {
        return "hi " + name()
    }
}

interface Scored <: Named {
    func score(): Int64
    func level(): Int64 {
        return score() / 10
    }
}

// ── 2. 三族实现者 ────────────────────────────────────────────────────────
class Hero <: Scored {
    Hero(let v: Int64) {}
    public func name(): String { return "hero" }
    public func score(): Int64 { return v * 10 }
}

class Zero <: Scored {
    Zero(let v: Int64) {}
    public func name(): String { return "zero" }
    public func score(): Int64 { return v }
}

struct Gem <: Scored {
    Gem(let v: Int64) {}
    public func name(): String { return "gem" }
    public func score(): Int64 { return v + 1000 }
}

enum Suit <: Scored {
    | Spade(Int64)
    | Heart(Int64)
    | Club
    | Diamond
    public func name(): String { return "suit" }
    public func score(): Int64 {
        match (this) {
            case Spade(x) => x
            case Heart(x) => x * 2
            case Club => 7
            case Diamond => 11
        }
    }
}

// ── 3. 泛型接口 / 实现者 ─────────────────────────────────────────────────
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

// ── 4. 三级类继承（继承字段布局回归）────────────────────────────────────
open class Base {
    Base(let b: Int64) {}
    public open func val(): Int64 {
        return b
    }
}

open class Mid <: Base {
    Mid(v: Int64) { super(v) }
    public open func val(): Int64 {
        return this.b + 100
    }
}

class Leaf <: Mid {
    Leaf(v: Int64) { super(v) }
    public func val(): Int64 {
        return this.b + 200
    }
}

// ── 5. struct static 全组合 ─────────────────────────────────────────────
struct Counter {
    static var total: Int64 = 0
    static let step: Int64 = 2
    static func bump(): Int64 {
        total = total + step
        return total
    }
    static func peek(): Int64 {
        return total
    }
    static func run(): Int64 {
        let f = { => bump() }
        let g = { x: Int64 => x + peek() }
        f()
        total = total + g(1)
        return peek()
    }
}

class CCount {
    static var n: Int64 = 3
    static func inc(): Int64 {
        n = n + 1
        return n
    }
}

// ── 6. 泛型 static 调用链 ───────────────────────────────────────────────
struct GS<T> {
    static var v: Int64 = 4
    static func add(a: Int64, x: T): Int64 {
        return a + v
    }
    static func twice(x: T): Int64 {
        return add(1, x) + add(2, x)
    }
}

// ── 7. 辅助函数 ─────────────────────────────────────────────────────────
func sumScored(xs: Array<Scored>): Int64 {
    var s: Int64 = 0
    for (x in xs) {
        s = s + x.score()
    }
    return s
}

func kindOf(v: Any): String {
    match (v) {
        case _: Hero => "Hero"
        case _: Zero => "Zero"
        case _: Gem => "Gem"
        case _: Suit => "Suit"
        case _: Int64 => "Int64"
        case _ => "other"
    }
}


// ── 7b. 第二组接口（独立接口，避免同接口多枚举）─────────────────────────
interface Combiner {
    func sum(): Int64
    func label(): String {
        return "c=" + sum().toString()
    }
}

class CComb <: Combiner {
    CComb(let a: Int64, let b: Int64) {}
    public func sum(): Int64 { return a + b }
}

struct SComb <: Combiner {
    SComb(let a: Int64) {}
    public func sum(): Int64 { return a * 2 }
}

enum EComb <: Combiner {
    | Both(Int64, Int64)
    | One(Int64)
    | Nil
    public func sum(): Int64 {
        match (this) {
            case Both(x, y) => x + y
            case One(x) => x
            case Nil => 0
        }
    }
}

// ── 7c. static init 结构体 ─────────────────────────────────────────────
struct InitBox {
    static var x: Int64 = 5
    static init() {
        x = 9
    }
    static func get(): Int64 {
        return x
    }
}

// ── 7d. 深层泛型容器辅助 ───────────────────────────────────────────────
func sumGetters(xs: Array<Getter<Int64>>): Int64 {
    var s: Int64 = 0
    for (g in xs) {
        s = s + g.get()
    }
    return s
}

// ── 8. 主程序 ───────────────────────────────────────────────────────────
main() {
    // 8.1 三族混排派发（class id >= 128、enum 盒 head < 128、struct id 10001）
    let xs: Array<Scored> = [Hero(2), Gem(5), Suit.Spade(9), Zero(13), Suit.Club, Gem(0), Hero(1)]
    println(sumScored(xs))
    for (x in xs) {
        println(x.greet())
    }
    println(xs[0].level())
    println(xs[2].level())
    println(xs[4].level())

    // 8.2 is / as（接口值 → 具体类型）
    println(xs[0] is Hero)
    println(xs[0] is Zero)
    println(xs[1] is Gem)
    println(xs[2] is Suit)
    println(xs[3] is Suit)
    match (xs[2] as Suit) {
        case Some(s) => println(s.score())
        case None => println("no")
    }
    match (xs[3] as Suit) {
        case Some(s) => println("suit")
        case None => println("not-suit")
    }
    match (xs[0] as Hero) {
        case Some(h) => println(h.score())
        case None => println("no")
    }
    match (xs[1]) {
        case g: Gem => println(g.score())
        case _ => println("other")
    }

    // 8.3 接口继承层级上的默认方法
    let n: Named = Hero(4)
    println(n.greet())
    let sc: Scored = Gem(6)
    println(sc.level())

    // 8.4 Any 盒判型
    let a1: Any = Hero(7)
    let a2: Any = Suit.Heart(3)
    let a3: Any = Gem(8)
    let a4: Any = 42
    println(kindOf(a1))
    println(kindOf(a2))
    println(kindOf(a3))
    println(kindOf(a4))
    println(a1 is Hero)
    println(a2 is Suit)
    println(a2 is Hero)
    match (a1 as Hero) {
        case Some(h) => println(h.score())
        case None => println("no")
    }
    match (a2 as Suit) {
        case Some(s) => println(s.score())
        case None => println("no")
    }

    // 8.5 泛型接口与容器
    let gb = GBox<Int64>(11)
    println(gb.get())
    println(gb.twice())
    let gw = SWrap<Int64>(12)
    println(gw.get())
    let gs = GBox<String>("gen")
    println(gs.get())
    let getters: Array<Getter<Int64>> = [GBox<Int64>(1), SWrap<Int64>(2), GBox<Int64>(3)]
    var gsum: Int64 = 0
    for (g in getters) {
        gsum = gsum + g.get()
    }
    println(gsum)

    // 8.6 三级类继承字段布局
    let b0 = Base(1)
    let m0 = Mid(2)
    let l0 = Leaf(3)
    println(b0.val())
    println(m0.val())
    println(l0.val())
    let bases: Array<Base> = [Base(4), Mid(5), Leaf(6)]
    for (x in bases) {
        println(x.val())
    }
    println(m0 is Base)
    println(l0 is Mid)

    // 8.7 struct static 全组合
    println(Counter.peek())
    println(Counter.bump())
    println(Counter.run())
    println(Counter.total)
    println(CCount.n)
    println(CCount.inc())
    println(CCount.n)

    // 8.8 泛型 static 调用链
    println(GS<Int64>.add(1, 0))
    println(GS<String>.twice("x"))
    println(GS<Int64>.twice(0))

    // 8.9 容器值拷贝
    let list = ArrayList<Int64>()
    for (x in xs) {
        list.add(x.score())
    }
    var lsum: Int64 = 0
    for (v in list) {
        lsum = lsum + v
    }
    println(lsum)
    let m = HashMap<String, Int64>()
    m["a"] = 1
    m["b"] = 2
    let ma = m["a"]
    let mb = m["b"]
    println(ma + mb)

    // 8.10 字符串插值内嵌方法调用
    println("hero=${a1 is Hero} spade=${Suit.Spade(2).score()}")
    println("greet=${xs[0].greet()} lvl=${xs[2].level()}")
    println("mix=${Counter.peek()}-${CCount.n}-${gb.get()}")
    let heroObj = Hero(9)
    println("obj=${heroObj.score()}:${heroObj.name()}")

    // 8.11 第二接口三族混排（独立接口，单枚举实现者）
    let cs: Array<Combiner> = [CComb(2, 3), SComb(4), EComb.Both(5, 6), EComb.One(7), EComb.Nil]
    var csum: Int64 = 0
    for (c in cs) {
        csum = csum + c.sum()
    }
    println(csum)
    for (c in cs) {
        println(c.label())
    }
    println(cs[0] is CComb)
    println(cs[1] is SComb)
    println(cs[2] is EComb)
    println(cs[3] is EComb)
    match (cs[2] as EComb) {
        case Some(e) => println(e.sum())
        case None => println("no")
    }
    match (cs[0] as EComb) {
        case Some(e) => println("e")
        case None => println("not-e")
    }

    // 8.12 泛型接口 String 实例 + 容器
    let strGetters: Array<Getter<String>> = [GBox<String>("a"), SWrap<String>("b")]
    for (g in strGetters) {
        println(g.get())
    }
    println(strGetters[1].twice())

    // 8.13 深层泛型容器求和
    let getters2: Array<Getter<Int64>> = [GBox<Int64>(10), SWrap<Int64>(20), GBox<Int64>(30)]
    println(sumGetters(getters2))
    for (g in getters2) {
        println(g.twice())
    }

    // 8.14 static init 结构体
    println(InitBox.get())
    println(InitBox.x)
}
