// w146b: 用户键 contains/get 的 hashCode 预筛（哈希表查找语义）＋ HashSet/用户键与
// HashMap<Option<...>,V> 结构性相等（hashCode + operator== 双通道）＋ 类方法体内
// 容器 == 的 Equatable 核验正例（cjc 1.0.5 实测对齐）。
import std.collection.*

struct Key <: Hashable & Equatable<Key> {
    let id: Int64
    let h: Int64
    init(id: Int64, h: Int64) { this.id = id; this.h = h }
    public func hashCode(): Int64 { return h }
    public operator func ==(other: Key): Bool { return id == other.id }
}

class Checker {
    init() {}
    public func listEq(a: ArrayList<Int64>, b: ArrayList<Int64>): Bool { return a == b }
}

main() {
    var ok = 0
    // 1. contains/get：同 operator== 但 hashCode 不同 → 不存在（cjc: false / None）
    let m = HashMap<Key, Int64>()
    m.add(Key(1, 1), 10)
    if (!m.contains(Key(1, 2))) { ok += 1 }
    if (m.get(Key(1, 2)).isNone()) { ok += 1 }
    if (m.contains(Key(1, 1))) { ok += 1 }
    if ((m.get(Key(1, 1)) ?? -1) == 10) { ok += 1 }
    // 2. HashSet 用户键 ==：内容比较（hash+eq），哈希不同则不等
    let s1 = HashSet<Key>(); s1.add(Key(2, 5)); s1.add(Key(3, 6))
    let s2 = HashSet<Key>(); s2.add(Key(3, 6)); s2.add(Key(2, 5))
    if (s1 == s2) { ok += 1 }
    let s3 = HashSet<Key>(); s3.add(Key(2, 5)); s3.add(Key(3, 7))
    if (s1 != s3) { ok += 1 }
    // 3. HashMap<Option<Int64>, Int64> ==：内容比较（无序）
    let o1: HashMap<Option<Int64>, Int64> = HashMap<Option<Int64>, Int64>()
    o1.add(Some(1), 100); o1.add(None, 0)
    let o2: HashMap<Option<Int64>, Int64> = HashMap<Option<Int64>, Int64>()
    o2.add(None, 0); o2.add(Some(1), 100)
    if (o1 == o2) { ok += 1 }
    let o3: HashMap<Option<Int64>, Int64> = HashMap<Option<Int64>, Int64>()
    o3.add(None, 0); o3.add(Some(2), 100)
    if (o1 != o3) { ok += 1 }
    // 4. 类方法体内合法容器 == 仍接受并正确求值
    let c = Checker()
    let a1 = ArrayList<Int64>(); a1.add(7)
    let a2 = ArrayList<Int64>(); a2.add(7)
    if (c.listEq(a1, a2)) { ok += 1 }
    println(ok)
}
// 预期输出: 9
