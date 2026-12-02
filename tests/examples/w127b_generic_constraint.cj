// w127b 回归：泛型约束正确使用不被误拒（sort<T> 元素类型匹配、Comparable 实现
// 完整、显式类型实参转发）。
import std.collection.*
import std.sort.*

class Score <: Comparable<Score> {
    let v: Int64
    init(v: Int64) { this.v = v }
    public func compare(o: Score): Ordering {
        if (v < o.v) {
            return Ordering.LT
        }
        if (v > o.v) {
            return Ordering.GT
        }
        return Ordering.EQ
    }
}

func countOf<T>(xs: ArrayList<T>): Int64 { xs.size }

main() {
    let xs = ArrayList<Score>([Score(3), Score(1), Score(2)])
    sort<Score>(xs)
    for (s in xs) { print("${s.v},") }
    println("")
    let ns = ArrayList<Int64>([5, 2, 9])
    sort<Int64>(ns)
    for (n in ns) { print("${n},") }
    println("")
    println(countOf<Score>(xs))
}
// 预期输出: 3
