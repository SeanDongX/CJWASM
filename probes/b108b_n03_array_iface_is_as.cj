// b108b_n03: 新面 — Array<接口> 多态 + is/as（class/struct/带载荷枚举混排），
// is 分流、as 回具体类型（class 与枚举两条路径）。
interface I {
    func f(): Int64
}

class C <: I {
    C(let v: Int64) {}
    public func f(): Int64 { return v * 2 }
}

struct S <: I {
    S(let v: Int64) {}
    public func f(): Int64 { return v + 100 }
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

main() {
    let xs: Array<I> = [C(1), S(2), E.A(3), E.B, C(4)]
    for (x in xs) {
        if (x is C) {
            println("C")
        } else if (x is S) {
            println("S")
        } else if (x is E) {
            println("E")
        } else {
            println("?")
        }
    }
    match (xs[4] as C) {
        case Some(c) => println(c.f())
        case None => println("no")
    }
    match (xs[2] as E) {
        case Some(e) => println(e.f())
        case None => println("no")
    }
    match (xs[0] as E) {
        case Some(e) => println("e")
        case None => println("not-e")
    }
    match (xs[1] as S) {
        case Some(s) => println(s.f())
        case None => println("no")
    }
}
