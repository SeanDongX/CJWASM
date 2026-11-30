// b108b_n01: 新面 — 三级接口继承链默认方法 + class/带载荷枚举/struct 三族实现者，
// 以不同静态接口层级调用默认方法，并在接口值上 is 具体类型。
interface A {
    func name(): String
    func greet(): String {
        return "hi " + name()
    }
}

interface B <: A {
    func extra(): Int64 {
        return 1
    }
}

interface C <: B {
    func total(): Int64 {
        return extra() + 10
    }
}

class KC <: C {
    KC(let n: Int64) {}
    public func name(): String { return "kc" }
    public func extra(): Int64 { return n }
}

enum EC <: C {
    | P(Int64)
    | Q
    public func name(): String { return "ec" }
    public func extra(): Int64 {
        match (this) {
            case P(x) => x
            case Q => 0
        }
    }
}

struct SC <: C {
    SC(let n: Int64) {}
    public func name(): String { return "sc" }
}

main() {
    let a: A = KC(5)
    let b: C = EC.P(3)
    let c: C = SC(2)
    println(a.greet())
    println(b.greet())
    println(b.total())
    println(c.total())
    println(a is C)
    println(b is EC)
    println(b is KC)
    println(c is C)
    println(c is SC)
}
