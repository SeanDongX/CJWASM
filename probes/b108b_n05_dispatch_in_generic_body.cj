// b108b_n05: 新面 — 泛型函数 / 泛型类方法体内对接口值按 struct/enum/class 类型
// 模式派发（类型模式在泛型上下文中同样走运行期类型判别）。
interface I {
    func f(): Int64
}

class C <: I {
    C(let v: Int64) {}
    public func f(): Int64 { return v * 3 }
}

struct S <: I {
    S(let v: Int64) {}
    public func f(): Int64 { return v + 10 }
}

enum E <: I {
    | A(Int64)
    | B
    public func f(): Int64 {
        match (this) {
            case A(x) => x * 5
            case B => 0
        }
    }
}

func classify<T>(tag: T, i: I): Int64 {
    match (i) {
        case c: C => c.f() + 1
        case s: S => s.f() + 2
        case e: E => e.f() + 3
        case _ => -1
    }
}

class Holder<T> {
    let v: T
    init(v: T) { this.v = v }
    func run(i: I): Int64 {
        return i.f() + 100
    }
}

main() {
    println(classify<Int64>(0, C(2)))
    println(classify<String>("x", E.A(3)))
    println(classify<Bool>(true, S(4)))
    println(classify<Int64>(1, C(0)))
    let h = Holder<Int64>(9)
    println(h.run(S(5)))
    println(h.run(E.B))
}
