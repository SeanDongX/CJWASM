// GC 任务包 #4(2.1b)：ArrayList<T_ref> 载荷迁移到 $GArrayList$T（GC array-of-ref）。
// 覆盖：ArrayList<Int64>（标量，保持线性）；ArrayList<String> 增删改排序 for-in
//       reverse/slice/clone；ArrayList<类> add/get/字段/remove/set/first/last；
//       ArrayList<Any> add + 取出为 Any 后 is/toString；GC churn（2000 个类元素
//       add → for-in 求和 → 逐个 remove 至空）。
// --gc 与默认路径输出必须一致。最终经 main 返回值输出整数校验和。
// 预期输出：65535
class Point {
    var x: Int64
    init(v: Int64) { this.x = v }
}

main(): Int64 {
    var r = 0

    // (1) ArrayList<Int64>：sort + for-in（标量元素保持线性布局）
    var ints = ArrayList<Int64>()
    ints.add(30)
    ints.add(10)
    ints.add(20)
    ints.sort()
    if (ints[0] == 10 && ints[1] == 20 && ints[2] == 30) { r = r + 1 }

    // (2) ArrayList<String>：add/get/set/remove/sort/for-in
    var strs = ArrayList<String>()
    strs.add("banana")
    strs.add("apple")
    strs.add("cherry")
    strs.sort()
    if (strs[0] == "apple" && strs[2] == "cherry") { r = r + 2 }
    var cnt = 0
    for (s in strs) { cnt = cnt + 1 }
    if (cnt == 3) { r = r + 4 }
    strs.set(0, "zzz")
    if (strs[0] == "zzz") { r = r + 8 }
    strs.remove(0)
    if (strs.size == 2 && strs[0] == "banana") { r = r + 16 }

    // (3) ArrayList<Point>：add/get/字段/remove/set，first/last（Option<类>）
    var pts = ArrayList<Point>()
    pts.add(Point(5))
    pts.add(Point(6))
    pts.add(Point(7))
    if (pts.size == 3 && pts[1].x == 6) { r = r + 32 }
    let pf = pts.first
    let pl = pts.last
    if (pf.isSome() && pf.getOrThrow().x == 5 && pl.isSome() && pl.getOrThrow().x == 7) {
        r = r + 2048
    }
    pts.remove(0)
    if (pts.size == 2 && pts[0].x == 6) { r = r + 64 }
    pts.set(0, Point(99))
    if (pts[0].x == 99) { r = r + 128 }

    // (4) ArrayList<Any>：add 标量/字符串载荷，取出为 Any 后判型与 toString
    var anys = ArrayList<Any>()
    anys.add(7)
    anys.add("hi")
    let a0: Any = anys[0]
    let a1: Any = anys[1]
    if (a0 is Int64 && a0.toString() == "7") { r = r + 256 }
    if (a1 is String && a1.toString() == "hi") { r = r + 512 }

    // (5) 增删改排序 + reverse/slice/clone（String / 类元素）
    var rev = ArrayList<String>()
    rev.add("a")
    rev.add("b")
    rev.reverse()
    if (rev[0] == "b" && rev[1] == "a") { r = r + 4096 }
    var base = ArrayList<String>()
    base.add("x")
    base.add("y")
    base.add("w")
    var sl = base.slice(0..2)
    if (sl.size == 2 && sl[1] == "y") { r = r + 8192 }
    var cl = base.clone()
    if (cl.size == 3) { r = r + 16384 }

    // (6) 标量 churn：add 2000 个、求和、逐个 remove 到空，验证无 trap
    var churn = ArrayList<Int64>()
    var i = 0
    while (i < 2000) {
        churn.add(i)
        i = i + 1
    }
    var sum = 0
    for (v in churn) { sum = sum + v }
    while (churn.size > 0) { churn.remove(0) }
    if (churn.size == 0 && sum == 1999000) { r = r + 1024 }

    // (7) GC churn：2000 个类元素（每元素一次 $GArrayList$Point.append），
    //      for-in 求和后逐个 remove 到空，验证 GC array 扩容/压缩无 trap。
    var gch = ArrayList<Point>()
    var j = 0
    while (j < 2000) {
        gch.add(Point(j))
        j = j + 1
    }
    var gs = 0
    for (p in gch) { gs = gs + p.x }
    while (gch.size > 0) { gch.remove(0) }
    if (gch.size == 0 && gs == 1999000) { r = r + 32768 }

    // 校验和经 main 返回值输出（wasmtime --invoke main 打印返回值）。
    return r
}
