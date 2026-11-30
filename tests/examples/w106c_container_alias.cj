// w106c：容器插入点的值语义载荷拷贝——ArrayList/HashMap 存储 struct 值与接口值时须复制，
// 源变量之后的字段修改不得回写容器内元素（cjc 值语义）。
import std.collection.*

interface I {
    func get(): Int64
}

struct S <: I {
    var x: Int64
    init(x: Int64) { this.x = x }
    public func get(): Int64 { this.x }
}

struct P {
    var x: Int64
    init(x: Int64) { this.x = x }
}

main() {
    var s = S(1)
    var listI = ArrayList<I>()
    listI.add(s)
    s.x = 9
    println("iface=${listI[0].get()} src=${s.x}")

    var p = P(2)
    var listP = ArrayList<P>()
    listP.add(p)
    p.x = 7
    println("elem=${listP[0].x} src=${p.x}")

    var q = P(3)
    var listQ = ArrayList<P>()
    listQ.add(P(0))
    listQ[0] = q
    q.x = 8
    println("set=${listQ[0].x} src=${q.x}")

    var r = P(4)
    let m = HashMap<Int64, P>()
    m[0] = r
    r.x = 6
    println(m[0].x)
}
// 预期输出: 4
