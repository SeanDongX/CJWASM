// w108a 回归（方案 A）：class RTTI type-id 基址迁到 128（= ENUM_DISC_LIMIT），
// 与无载荷/带载荷枚举的判别值区间 [0, 变体数) 不相交。
// 此前 class type-id 从 1 起：首个类 C1 的 id=1 落进枚举 E 的判别区间 [0,3)，
// w106b 的派发歧义保护放弃枚举分支，E.A/E.B 被当成 class 指针派发到 C1.f
// （cjc 逐字节 stdout 见预期输出）。基址 128 后 head@0<128 兜底可靠分流。
// cjc 1.0.5 可编译，stdout 逐字节一致。
interface I {
    func f(): Int64
}

class C1 <: I {
    C1(let v: Int64) {}
    public func f(): Int64 { return v * 1000 }
}

enum E <: I {
    | A(Int64)
    | B(Int64)
    | D
    public func f(): Int64 {
        match (this) {
            case A(x) => x
            case B(x) => x + 10
            case D => 7
        }
    }
}

class C2 <: I {
    C2(let v: Int64) {}
    public func f(): Int64 { return v + 1 }
}

main(): Int64 {
    let a: I = E.A(5)
    let b: I = E.B(6)
    let d: I = E.D
    let c: I = C1(9)
    let e: I = C2(100)
    println(a.f())   // 5
    println(b.f())   // 16
    println(d.f())   // 7
    println(c.f())   // 9000
    println(e.f())   // 101
    println(a.f() + b.f() + d.f() + c.f() + e.f())   // 9129
    return 0
}

// 预期输出: 0
