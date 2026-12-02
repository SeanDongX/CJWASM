// w147b：用户键 hashCode 插入预筛（等值但 hashCode 不同的键新建入口）+ 内部迭代 hash 对齐
// 预期输出: 25
import std.collection.*
struct K <: Hashable & Equatable<K> {
    let id: Int64
    let h: Int64
    public init(id: Int64, h: Int64) { this.id = id; this.h = h }
    public func hashCode(): Int64 { return h }
    public operator func ==(other: K): Bool { return id == other.id }
}
main() {
    let m = HashMap<K, Int64>()
    m.add(K(1, 1), 10)
    m.add(K(1, 2), 20)
    m.add(K(1, 1), 1)
    var sum = 0
    for (v in m.values()) { sum += v }
    let s = HashSet<K>()
    s.add(K(2, 1))
    s.add(K(2, 2))
    println(m.size + s.size + sum)
}
