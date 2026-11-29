// GC 任务包 #4(2.1b)：ArrayList<T_ref> 真实 anyref 载荷的断言示例。
// --gc 下这些列表为 `(ref $GArrayList$T)`（元素存于 GC array-of-anyref），默认
// 路径为线性 ArrayList；两种模式的**可观测行为**必须一致（同一校验和）。
// 覆盖：ArrayList<String> 顺序/contains/insert(at:)/remove(at:)/reverse/slice/
//       clone 独立性；ArrayList<Any> 标量+字符串+类实例载荷与 is/字段读取；
//       ArrayList<类> first/last/get/set；300 元素增删 churn。
// 预期输出：1030
class Point {
    var x: Int64
    init(v: Int64) { this.x = v }
}

main(): Int64 {
    var r = 0

    var s = ArrayList<String>()
    s.add("a")
    s.add("c")
    s.add("b", at: 1)
    if (s.size == 3 && s[0] == "a" && s[1] == "b" && s[2] == "c") { r = r + 1 }
    if (s.contains("b") && !s.contains("z")) { r = r + 2 }
    s.remove(at: 1)
    if (s.size == 2 && s[1] == "c") { r = r + 4 }
    s.reverse()
    if (s[0] == "c" && s[1] == "a") { r = r + 8 }
    var sl = s.slice(0..1)
    if (sl.size == 1 && sl[0] == "c") { r = r + 16 }
    var cp = s.clone()
    cp.set(0, "zz")
    if (s[0] == "c" && cp[0] == "zz") { r = r + 32 }

    var ps = ArrayList<Point>()
    ps.add(Point(10))
    ps.add(Point(20))
    let pf = ps.first
    let pl = ps.last
    if (pf.isSome() && pf.getOrThrow().x == 10) { r = r + 64 }
    if (pl.isSome() && pl.getOrThrow().x == 20) { r = r + 128 }
    ps.set(1, Point(21))
    if (ps[1].x == 21) { r = r + 256 }

    var an = ArrayList<Any>()
    an.add(7)
    an.add("mixed")
    an.add(Point(33))
    let x0: Any = an[0]
    let x1: Any = an[1]
    let x2: Any = an[2]
    if (x0 is Int64 && x0.toString() == "7") { r = r + 512 }
    if (x1 is String && x2 is Point) { r = r + 1 }
    var total = 0
    for (e in an) { total = total + 1 }
    if (total == 3) { r = r + 2 }

    var ch = ArrayList<Point>()
    var i = 0
    while (i < 300) {
        ch.add(Point(i))
        i = i + 1
    }
    var acc = 0
    for (p in ch) { acc = acc + p.x }
    while (ch.size > 100) { ch.remove(at: 0) }
    if (acc == 44850 && ch.size == 100) { r = r + 4 }

    return r
}
