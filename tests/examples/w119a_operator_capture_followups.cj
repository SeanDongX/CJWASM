// w119a: w118b followups —— 可变捕获 λ 直接调用、下标 get/set 决议、
// Option<Unit> 载荷比较、跨用户类型逐签名运算符决议。
class Box {
    var d: Array<Int64>
    public init() { d = Array<Int64>(4, repeat: 0) }
    public operator func [](i: Int64): Int64 { d[i] * 10 }
    public operator func [](i: Int64, value!: Int64): Unit { d[i] = value }
}
struct A {
    let v: Int64
    init(v: Int64) { this.v = v }
    operator func ==(o: B): Bool { v == o.v }
}
struct B {
    let v: Int64
    init(v: Int64) { this.v = v }
}
main() {
    var total = 0
    println({ n: Int64 => total = total + n; total }(3))
    println(total)
    let b = Box()
    b[1] = 7
    println(b[1])
    let a: Option<Unit> = Some(())
    println(a == Some(()))
    println(A(2) == B(2))
}
// 预期输出: true
