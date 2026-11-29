// GC 任务包 #4 阶段 3：ArrayList.map(λ) 返回新 ArrayList<U> 的 GC 构建。
// w97c 同步（任务包 #14）：`.map(λ)` 非 cjc 1.0.5 容器成员，sema 拒绝面已收紧；
// 本示例改写为等价的显式构建（loop + add），保留对目标 ArrayList<U> 的 GC 构造路径
// （GC ArrayList<String> 走 $GArrayList$String，类走 $GArrayList$Point，Int64 走线性槽）。
// --gc 与默认路径输出必须一致。最终经 main 返回值输出整数校验和。
// 预期输出：15
class Point {
    var x: Int64
    init(v: Int64) { this.x = v }
}

main(): Int64 {
    var r = 0

    var xs = ArrayList<Int64>()
    xs.add(1)
    xs.add(2)
    xs.add(3)

    // (1) Int64 → Int64（标量结果，线性 ArrayList<Int64>）
    var d = ArrayList<Int64>()
    for (x in xs) { d.add(x * 2) }
    if (d.size == 3 && d[0] == 2 && d[1] == 4 && d[2] == 6) { r = r + 1 }

    // (2) String → Int64（源为 GC $GArrayList$String）
    var ss = ArrayList<String>()
    ss.add("a")
    ss.add("bb")
    ss.add("ccc")
    var lens = ArrayList<Int64>()
    for (s in ss) { lens.add(s.size) }
    if (lens.size == 3 && lens[0] == 1 && lens[1] == 2 && lens[2] == 3) { r = r + 2 }

    // (3) Int64 → String（结果 ref → GC $GArrayList$String）
    var strs = ArrayList<String>()
    for (x in xs) { strs.add("v${x}") }
    if (strs.size == 3 && strs[0] == "v1" && strs[1] == "v2" && strs[2] == "v3") { r = r + 4 }

    // (4) 类 → 类（源/目标均 GC $GArrayList$Point）
    var ps = ArrayList<Point>()
    ps.add(Point(1))
    ps.add(Point(2))
    var qs = ArrayList<Point>()
    for (p in ps) { qs.add(Point(p.x * 10)) }
    if (qs.size == 2 && qs[0].x == 10 && qs[1].x == 20) { r = r + 8 }

    return r
}
