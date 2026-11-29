// 清单6/阶段 10a：接口值经 Any 盒承载（is/as/match 取回）。
interface Shape {
    func area(): Int64
}

interface Named {
    func name(): String
}

class Sq <: Shape {
    let s: Int64
    init(s: Int64) { this.s = s }
    public func area(): Int64 { s * s }
}

class Rect <: Shape {
    let w: Int64
    let h: Int64
    init(w: Int64, h: Int64) { this.w = w; this.h = h }
    public func area(): Int64 { w * h }
}

class Tag <: Named {
    let n: String
    init(n: String) { this.n = n }
    public func name(): String { n }
}

main() {
    let a: Any = Sq(3)
    println(a is Shape)
    println(a is Rect)
    println(a is Named)
    match (a) {
        case s: Shape => println(s.area())
        case _ => println(0)
    }
    let b: Any = Rect(2, 5)
    println(b is Shape)
    match (b) {
        case r: Shape => println(r.area())
        case _ => println(0)
    }
    let c: Any = Tag("t")
    println(c is Named)
    match (c) {
        case n: Named => println(n.name())
        case _ => println("none")
    }
}
// 预期输出: t
