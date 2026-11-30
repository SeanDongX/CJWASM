// w106b 回归：接口同时由 struct 与 enum 实现时的派发。
// 无载荷枚举值为内联判别值（派发以 receiver < 128 分流）；带载荷枚举值为
// [判别值@0][载荷@4] 堆指针（派发以 head 判别值 < 128 兜底，精确 type-id 分支在前）。
// 此前带载荷枚举被整体排除出候选集，distinct 塌缩为 struct 单实现后静态直派到
// struct 实现，枚举值被当成 struct 指针读字段。cjc 1.0.5 可编译，stdout 逐字节一致。
interface I {
    func val(): Int64
}

// struct 实现 + 无载荷枚举实现
struct S <: I {
    let n: Int64
    init(n: Int64) { this.n = n }
    public func val(): Int64 { return n }
}

enum E <: I {
    | A
    | B
    public func val(): Int64 {
        match (this) {
            case A => 10
            case B => 20
        }
    }
}

interface J {
    func val(): Int64
}

// struct 实现 + 带载荷枚举实现
struct T <: J {
    let m: Int64
    init(m: Int64) { this.m = m }
    public func val(): Int64 { return m }
}

enum P <: J {
    | X(Int64)
    | Y(Int64)
    public func val(): Int64 {
        match (this) {
            case X(v) => v
            case Y(v) => v * 10
        }
    }
}

main(): Int64 {
    let a: I = E.B
    let b: J = P.Y(3)
    let c: I = S(7)
    let d: J = T(5)
    println(a.val())   // 20
    println(b.val())   // 30
    println(c.val())   // 7
    println(d.val())   // 5
    return a.val() + b.val() + c.val() + d.val()   // 62
}

// 预期输出: 62
