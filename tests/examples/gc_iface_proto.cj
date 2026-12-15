// 阶段 7d：接口 GC 最小原型（7a $GObject 共同根 + 7b 单类放行 + 7c 接口静态槽 ref）
// 默认路径与 --gc 输出一致；CJWASM_GC_IFACE_PROTO=1 --gc 下接口值经 GC 对象
// ($GObject 共同根) + ref.test 派发；不带该 env 时接口仍走线性 i32（既有路径）。
interface Shape {
    func area(): Int64
}
class Sq <: Shape {
    var a: Int64
    init(a: Int64) { this.a = a }
    public func area(): Int64 { return a * a }
}
class Rect <: Shape {
    var w: Int64
    var h: Int64
    init(w: Int64, h: Int64) { this.w = w; this.h = h }
    public func area(): Int64 { return w * h }
}
class Holder {
    var s: Shape
    init(s: Shape) { this.s = s }
    func val(): Int64 { return s.area() }
}
func total(s: Shape): Int64 { return s.area() + 1 }
func mk(n: Int64): Shape { return Sq(n) }
main() {
    let s1: Shape = Sq(3)
    let s2: Shape = Rect(2, 5)
    println(s1.area())      // 9
    println(s2.area())      // 10
    println(total(s2))      // 11
    let s3 = mk(4)
    println(s3.area())      // 16
    let h = Holder(Rect(6, 7))
    println(h.val())        // 42
}
// 预期输出: 9 10 11 16 42
