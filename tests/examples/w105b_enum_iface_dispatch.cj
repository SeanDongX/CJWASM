// w105b 回归：接口「混合实现者含无载荷枚举」的运行期派发（d03/d05）。
// 无载荷枚举值以内联判别值（i32）表示，而 struct/class 实现者是堆指针；
// 派发在 type-id 链之前以 receiver < 128 先分流枚举值到枚举实现（接口默认方法）。
// 此前枚举值被当作 struct 指针调用覆写者/读取字段，接口默认方法得 0。
// cjc 1.0.5 可编译，stdout 逐字节一致。
interface I {
    func f(): Int64 { return 100 }
}

// enum 复用接口默认方法 f（100）
enum E <: I {
    | Red
    | Blue
}

// struct 覆写 f，读取自身字段
struct S <: I {
    let s: Int64
    init(s: Int64) { this.s = s }
    public func f(): Int64 { return s }
}

// 三实现者混合：struct 走默认、enum 走默认、class 覆写
enum EU <: I {
    | A
    | B
}

struct SU <: I {
    let u: Int64
    init(u: Int64) { this.u = u }
}

class CU <: I {
    let c: Int64
    init(c: Int64) { this.c = c }
    public func f(): Int64 { return c + 1000 }
}

main(): Int64 {
    let a: I = E.Red
    let b: I = S(7)
    println(a.f())          // 100
    println(b.f())          // 7
    println(a.f() + b.f())  // 107

    let x: I = SU(7)
    let y: I = EU.A
    let z: I = CU(5)
    println(x.f())                       // 100
    println(y.f())                       // 100
    println(z.f())                       // 1005
    println(x.f() + y.f() + z.f())       // 1205
    return x.f() + y.f() + z.f()
}

// 预期输出: 1205
