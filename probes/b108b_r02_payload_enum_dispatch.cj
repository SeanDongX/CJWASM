// b108b_r02: w107/w108a 回归 — 带载荷枚举 + class + struct 同接口派发
// （class id >=128 后枚举盒按 head<128 分流），match 载荷绑定 + is/as。
interface I {
    func score(): Int64
}

class C <: I {
    C(let n: Int64) {}
    public func score(): Int64 { return n * 7 }
}

struct S <: I {
    S(let n: Int64) {}
    public func score(): Int64 { return n + 1000 }
}

enum E <: I {
    | A(Int64)
    | B(Int64)
    | C2(Int64, Int64)
    public func score(): Int64 {
        match (this) {
            case A(v) => v
            case B(v) => v * 10
            case C2(x, y) => x * 100 + y
        }
    }
}

main() {
    let xs: Array<I> = [E.A(3), S(7), E.B(4), E.C2(2, 5), S(9), C(2)]
    var total: Int64 = 0
    for (x in xs) {
        total = total + x.score()
    }
    println(total)
    let e: I = E.C2(1, 2)
    println(e.score())
    println(e is E)
    println(e is C)
    let c: I = C(3)
    println(c is C)
    println(c is E)
    match (e as E) {
        case Some(v) => println(v.score())
        case None => println("none")
    }
    match (c as E) {
        case Some(v) => println(v.score())
        case None => println("none")
    }
}
