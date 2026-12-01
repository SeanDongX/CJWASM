// w121c: 非左值右值字段赋值规则与 struct 值拷贝语义（cjc 1.0.5 对照）
class C { public var x: Int64 = 0 }
struct P { var x: Int64; init(a: Int64) { x = a } }
struct O { var c: C; var arr: Array<Int64>; init() { c = C(); arr = [0] } }
func getC(): C { C() }
func getP(): P { P(1) }
func getO(): O { O() }
main() {
    var acc = 0
    var a = P(1)
    var b = a
    b.x = 9
    acc += a.x * 100 + b.x
    let c = getC()
    c.x = 5
    getC().x = 7
    acc += c.x + getC().x
    var o = getO()
    o.arr[0] = 3
    let p = getP()
    acc += p.x + o.arr[0]
    println(acc)
}
// 预期输出: 118
