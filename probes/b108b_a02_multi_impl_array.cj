// b108b_a02: 方案 A — 同接口 8 个 class 实现者 + struct + 带载荷枚举，全部装入
// Array<I> 后逐个派发；type-id 区间 128..135，同接口 is 判型。
interface I {
    func f(): Int64
}

class C1 <: I {
    C1(let v: Int64) {}
    public func f(): Int64 { return v + 1 }
}
class C2 <: I {
    C2(let v: Int64) {}
    public func f(): Int64 { return v + 2 }
}
class C3 <: I {
    C3(let v: Int64) {}
    public func f(): Int64 { return v + 3 }
}
class C4 <: I {
    C4(let v: Int64) {}
    public func f(): Int64 { return v + 4 }
}
class C5 <: I {
    C5(let v: Int64) {}
    public func f(): Int64 { return v + 5 }
}
class C6 <: I {
    C6(let v: Int64) {}
    public func f(): Int64 { return v + 6 }
}
class C7 <: I {
    C7(let v: Int64) {}
    public func f(): Int64 { return v + 7 }
}
class C8 <: I {
    C8(let v: Int64) {}
    public func f(): Int64 { return v + 8 }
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
    let xs: Array<I> = [C1(1), C2(2), C3(3), C4(4), C5(5), C6(6), C7(7), C8(8), S(9), E.A(11), E.B]
    for (x in xs) {
        println(x.f())
    }
    let y = xs[2]
    println(y is C3)
    println(y is C8)
    println(xs[8] is S)
    println(xs[9] is E)
    println(xs[10] is C1)
    println(xs[0] is C1)
}
