// b108b_a04: 方案 A — class 继承链（Base<-Mid<-Leaf）在接口类型下的 is/as/pattern
// 判型（build_is_subtype_chain 与 type-id 比较点，id 128/129/130）。
interface I {
    func f(): Int64
}

open class Base <: I {
    Base(let b: Int64) {}
    public open func f(): Int64 { return b }
}

open class Mid <: Base {
    Mid(v: Int64) { super(v) }
    public open func f(): Int64 { return this.b + 100 }
}

class Leaf <: Mid {
    Leaf(v: Int64) { super(v) }
    public func f(): Int64 { return this.b + 200 }
}

main() {
    let xs: Array<I> = [Base(1), Mid(2), Leaf(3)]
    for (x in xs) {
        println(x.f())
    }
    println(xs[0] is Base)
    println(xs[0] is Mid)
    println(xs[1] is Base)
    println(xs[1] is Leaf)
    println(xs[2] is Mid)
    println(xs[2] is Leaf)
    match (xs[2] as Mid) {
        case Some(m) => println(m.f())
        case None => println("none")
    }
    match (xs[0] as Leaf) {
        case Some(l) => println(l.f())
        case None => println("none")
    }
    match (xs[1]) {
        case m: Mid => println("mid")
        case _ => println("other")
    }
}
