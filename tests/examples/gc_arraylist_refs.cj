// GC 任务包 #4(c)：ArrayList 载荷按元素类型分派的行为一致性回归示例。
// 说明：当前 --gc 下 String/类/Any 进入 ArrayList 时仍经线性回退表示
//       （gc_arraylist_refs 的 --gc 与默认产物当前逐字节相同）；本示例锁定
//       「按元素类型分派」在两种模式下的可观测行为一致，作为后续将载荷迁移到
//       GC array-of-ref 的回归护栏。
// 覆盖：ArrayList<Int64> sort/for-in；ArrayList<String> 增删改排序 for-in；
//       ArrayList<类> add/get/字段/remove/set；ArrayList<Any> add + 取出为 Any
//       后 is/toString；大循环 churn（add 2000 + 逐个 remove）验证无 trap。
// --gc 与默认路径输出必须一致。最终经 main 返回值输出整数校验和。
// 预期输出：2047
class Point {
    var x: Int64
    init(v: Int64) { this.x = v }
}

main(): Int64 {
    var r = 0

    // (1) ArrayList<Int64>：sort + for-in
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

    // (3) ArrayList<Point>：add/get/字段/remove/set
    var pts = ArrayList<Point>()
    pts.add(Point(5))
    pts.add(Point(6))
    pts.add(Point(7))
    if (pts.size == 3 && pts[1].x == 6) { r = r + 32 }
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

    // (5) churn：add 2000 个、求和、逐个 remove 到空，验证无 trap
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

    // 校验和经 main 返回值输出（wasmtime --invoke main 打印返回值）。
    return r
}
