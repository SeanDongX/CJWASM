// w74d：直接实现接口的 struct 带 4B RTTI 头（独立 type-id 命名空间，字段偏移 +4），
// 经接口类型引用调用时按运行期 type-id 派发（多实现者不再退化为首个静态实现）。
// cjc 1.0.5 可编译，stdout 逐字节一致。
interface Shape {
    func area(): Int64
    func nm(): String
}

struct Sq <: Shape {
    let s: Int64
    init(s: Int64) { this.s = s }
    public func area(): Int64 { return s * s }
    public func nm(): String { return "sq" }
}

struct Rect <: Shape {
    var w: Int64
    var h: Int64
    init(w: Int64, h: Int64) { this.w = w; this.h = h }
    public func area(): Int64 { return w * h }
    public func nm(): String { return "rect" }
    public mut func grow(d: Int64): Int64 { this.w = w + d; return w + h }
}

interface Container<T> {
    func get(): T
    func size(): Int64
}

struct Wrap<T> <: Container<T> {
    let v: T
    init(v: T) { this.v = v }
    public func get(): T { return v }
    public func size(): Int64 { return 1 }
}

struct Pair<T> <: Container<T> {
    let a: T
    let b: T
    init(a: T, b: T) { this.a = a; this.b = b }
    public func get(): T { return b }
    public func size(): Int64 { return 2 }
}

struct Cell {
    var tag: Int64
    var pt: Sq
    init(tag: Int64, pt: Sq) { this.tag = tag; this.pt = pt }
}

main(): Int64 {
    // 非泛型接口：Array<Shape> 中多个 struct 实现者按运行期 type-id 派发。
    let xs: Array<Shape> = [Sq(3), Rect(2, 5)]
    for (s in xs) {
        println(s.nm())
        println(s.area())
    }
    // struct 方法 this.field 偏移（带 RTTI 头后 +4）。
    var r = Rect(1, 2)
    println(r.grow(3))
    println(r.area())
    // 泛型接口：不同实例化按静态类型实参过滤后派发。
    let c1: Container<Int64> = Wrap<Int64>(5)
    let c2: Container<Int64> = Pair<Int64>(7, 9)
    let c3: Container<String> = Wrap<String>("hi")
    println(c1.get())
    println(c1.size())
    println(c2.get())
    println(c2.size())
    println(c3.get())
    println(c3.size())
    // is / as 对带 RTTI 头的 struct 的接口判型。
    let sh: Shape = Sq(4)
    if (sh is Sq) { println("isSq") }
    if (sh is Rect) { println("isRect") } else { println("notRect") }
    let os = sh as Sq
    if (let Some(q) <- os) { println(q.area()) } else { println("badSq") }
    let orc = sh as Rect
    if (let Some(rc) <- orc) { println(rc.area()) } else { println("noRect") }
    // 嵌套 struct 字段复制（值语义，带 RTTI 头后递归偏移一致）。
    let cell = Cell(9, Sq(6))
    println(cell.pt.area())
    println("done")
    return 0
}

// 预期输出: 0
