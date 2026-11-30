// w108b 回归：枚举类型的 is/as/类型模式与 Any 盒判别（此前 `x is E` 落入 Nop
// 恒 false；`any as C` 恒 None）。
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

main(): Int64 {
    let xs: Array<I> = [C(2), S(3), E.A(4), E.B]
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
    let e: I = E.A(7)
    println(e is E)
    println(e is C)
    match (e as E) {
        case Some(v) => println(v.f())
        case None => println("none")
    }
    let c: I = C(5)
    match (c as E) {
        case Some(v) => println("e")
        case None => println("not-e")
    }
    let anyE: Any = E.B
    let anyC: Any = C(6)
    println(anyE is E)
    println(anyC is E)
    match (anyE as E) {
        case Some(v) => println(v.f())
        case None => println("none")
    }
    match (anyC as C) {
        case Some(v) => println(v.f())
        case None => println("none")
    }
    let same: E = E.A(2)
    println(same is E)
    return 0
}
// 预期输出: 0
