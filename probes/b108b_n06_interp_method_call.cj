// b108b_n06: 新面 — String 插值内嵌方法调用（接口/class/struct 三族），
// 含嵌套插值、算术与比较表达式。
interface I {
    func f(): Int64
}

class C <: I {
    C(let v: Int64) {}
    public func f(): Int64 { return v * 2 }
    public func g(): String { return "c" }
}

enum E <: I {
    | A(Int64)
    | B
    public func f(): Int64 {
        match (this) {
            case A(x) => x
            case B => -1
        }
    }
}

struct S <: I {
    S(let v: Int64) {}
    public func f(): Int64 { return v + 100 }
}

main() {
    let a: I = C(5)
    let b: I = E.A(3)
    let s = S(2)
    println("a=${a.f()} b=${b.f()} s=${s.f()}")
    let c = C(7)
    println("${c.f()}:${c.g()}")
    println("nested=${"in-${c.g()}"}")
    println("sum=${a.f() + b.f() + s.f()}")
    println("cmp=${a.f() > b.f()}")
    println("mix=${s.f()}-${E.B.f()}")
}
