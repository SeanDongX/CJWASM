// b108b_a07: 方案 A — 接口类型值装入 Any（动态类型为具体 class/struct/enum），
// 再从 Any 判型/as 回具体类型；accepted_ids 覆盖 class id >=128 与 struct 10001。
interface I {
    func f(): Int64
}

class C <: I {
    C(let v: Int64) {}
    public func f(): Int64 { return v * 10 }
}

struct S <: I {
    S(let v: Int64) {}
    public func f(): Int64 { return v + 500 }
}

enum E <: I {
    | A(Int64)
    | B
    public func f(): Int64 {
        match (this) {
            case A(x) => x * 2
            case B => 0
        }
    }
}

main() {
    let ci: I = C(5)
    let si: I = S(3)
    let ei: I = E.A(9)
    let a: Any = ci
    let b: Any = si
    let d: Any = ei
    println(a is C)
    println(b is S)
    println(d is E)
    println(a is S)
    match (a) {
        case c: C => println(c.f())
        case _ => println("not C")
    }
    match (d) {
        case e: E => println(e.f())
        case _ => println("not E")
    }
    match (b) {
        case s: S => println(s.f())
        case _ => println("not S")
    }
}
