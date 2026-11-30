// b108b_a03: 方案 A — Any 盒 accepted_ids：class / struct / 带载荷枚举 / 原生值
// 混装 Any 后的 is / as / type-pattern 判别（class id >=128、struct id 10001+）。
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

func kind(v: Any): String {
    match (v) {
        case _: C => "C"
        case _: S => "S"
        case _: E => "E"
        case _: Int64 => "I"
        case _: String => "Str"
        case _ => "other"
    }
}

main() {
    let c: Any = C(5)
    let s: Any = S(3)
    let e: Any = E.A(9)
    let n: Any = 7
    let t: Any = "hey"
    println(kind(c))
    println(kind(s))
    println(kind(e))
    println(kind(n))
    println(kind(t))
    println(c is C)
    println(c is S)
    println(s is S)
    println(e is E)
    println(n is Int64)
    match (c as C) {
        case Some(v) => println(v.f())
        case None => println("no C")
    }
    match (s as C) {
        case Some(v) => println(v.f())
        case None => println("no C")
    }
}
