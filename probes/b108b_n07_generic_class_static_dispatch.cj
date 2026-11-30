// b108b_n07: 新面 — 泛型类的 static 泛型调用 + 实例方法体内的接口类型模式派发
// （泛型类上下文不改写运行期 type-id 判别）。
interface I {
    func f(): Int64
}

class C <: I {
    C(let v: Int64) {}
    public func f(): Int64 { return v * 4 }
}

struct S <: I {
    S(let v: Int64) {}
    public func f(): Int64 { return v + 20 }
}

enum E <: I {
    | A(Int64)
    | B
    public func f(): Int64 {
        match (this) {
            case A(x) => x * 6
            case B => 7
        }
    }
}

class Wrap<T> {
    let v: T
    init(v: T) { this.v = v }
    static func probe(i: I): Int64 {
        return i.f() + 1
    }
    func eval(i: I): Int64 {
        match (i) {
            case s: S => s.f() + this.one()
            case e: E => e.f() + 2
            case _ => 0
        }
    }
    func one(): Int64 {
        return 1
    }
}

main() {
    println(Wrap<Int64>.probe(C(2)))
    println(Wrap<String>.probe(S(3)))
    let w = Wrap<Int64>(5)
    println(w.eval(S(4)))
    println(w.eval(E.A(2)))
    println(w.eval(C(9)))
    println(w.v)
}
