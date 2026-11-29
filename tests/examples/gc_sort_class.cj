// GC 任务包 #4 阶段 3：ArrayList<类>.sort()（Comparable<T> 派发）。
// 实现 Comparable 的类因接口值仍为线性（PLAN 决策 b，接口整体不迁 GC），
// 其 ArrayList<P> 保持线性表示，sort 走既有通用排序（linear 比较器 → compare）。
// --gc 与默认路径输出一致（均 1/2/3 + 校验和 3）。
// 预期输出：3
class P <: Comparable<P> {
    var x: Int64
    init(x: Int64) { this.x = x }
    public func compare(o: P): Ordering {
        if (this.x < o.x) { return Ordering.LT }
        if (this.x > o.x) { return Ordering.GT }
        return Ordering.EQ
    }
}

main(): Int64 {
    var a = ArrayList<P>()
    a.add(P(3))
    a.add(P(1))
    a.add(P(2))
    a.sort()
    var r = 0
    if (a[0].x == 1 && a[1].x == 2 && a[2].x == 3) { r = 3 }
    return r
}
