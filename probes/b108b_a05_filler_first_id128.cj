// b108b_a05: 方案 A — 首个 class 是非实现者（占 id 128），实现者顺延 129；带载荷
// 枚举（disc 0..4）+ struct（独立命名空间 10001）同接口混排派发。
interface I {
    func f(): Int64
}

class Filler {
    Filler(let x: Int64) {}
}

class Impl <: I {
    Impl(let v: Int64) {}
    public func f(): Int64 { return v * 7 }
}

struct St <: I {
    St(let v: Int64) {}
    public func f(): Int64 { return v + 300 }
}

enum E <: I {
    | A(Int64)
    | B
    | C
    | D
    | Z
    public func f(): Int64 {
        match (this) {
            case A(x) => x
            case B => 2
            case C => 3
            case D => 4
            case Z => 5
        }
    }
}

main() {
    let a: I = E.A(6)
    let b: I = E.Z
    let c: I = Impl(2)
    let d: I = St(8)
    let f = Filler(1)
    println(a.f())
    println(b.f())
    println(c.f())
    println(d.f())
    println(a is Impl)
    println(c is Impl)
    println(d is St)
    println(b is E)
    println(f is I)
}
