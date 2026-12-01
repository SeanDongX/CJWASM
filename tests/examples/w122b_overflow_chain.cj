// w122b: @OverflowSaturating 饱和除法 + 引用类型链写入（cjc 1.0.5 对照）
import std.collection.*
struct S {
    public var x: Int64 = 0
    public init(v: Int64) { x = v }
}
class Inner {
    public var x: Int64 = 0
}
class C {
    public var al: ArrayList<S> = ArrayList<S>()
    public var inner: Inner = Inner()
}
@OverflowSaturating
func satDiv(): Int64 {
    let a: Int64 = Int64.Min
    return a / -1
}
func getC(): C {
    let c = C()
    c.al.add(S(1))
    return c
}
main() {
    let c = getC()
    c.inner.x = 5
    var v = c.al[0]
    v.x = 7
    c.al[0] = S(9)
    var acc = satDiv() % 10
    acc += c.inner.x + v.x
    println(acc)
}
// 预期输出: 19
