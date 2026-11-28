// w67d: 容器/数值回归示例
// - HashSet<struct> 按用户 hashCode/operator == 去重与查找（D7）
// - Rune(Int64) 构造与校验（D11）
// - 数组区间切片边界按 Int64 有符号求值 + 越界异常（D13）
import std.collection.*

struct Pt <: Hashable & Equatable<Pt> {
    var x: Int64
    var y: Int64
    init(x: Int64, y: Int64) { this.x = x; this.y = y }
    public func hashCode(): Int64 { return x * 31 + y }
    public operator func ==(o: Pt): Bool { return x == o.x && y == o.y }
    public operator func !=(o: Pt): Bool { return !(this == o) }
}

main(): Int64 {
    let s = HashSet<Pt>()
    s.add(Pt(1, 2))
    s.add(Pt(1, 2))
    s.add(Pt(3, 4))
    println(s.size)
    println(s.contains(Pt(1, 2)))
    println(s.contains(Pt(9, 9)))

    let rn = Rune(98)
    println(rn.toString())
    let ra: Rune = r'a'
    println(ra < rn)

    let a = [10, 20, 30, 40, 50]
    let sl = a[a.size-2..a.size]
    println("${sl.size} ${sl[0]} ${sl[1]}")
    try {
        let n: Int64 = -1
        let bad = a[n..2]
        println("no-exc ${bad.size}")
    } catch (e: Exception) {
        println("neg-oob")
    }
    try {
        let bad = a[2..10]
        println("no-exc ${bad.size}")
    } catch (e: Exception) {
        println("range-oob")
    }
    return 0
}
