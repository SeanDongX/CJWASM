// w145b: 用户 Hashable/Equatable 键的 HashMap 结构性相等（cjc 1.0.5 实测对齐：
// hashCode 与 operator== 双通道）＋ ArrayList/HashMap 的 Equatable 约束正例。
import std.collection.*

struct Key <: Hashable & Equatable<Key> {
    let id: Int64
    let h: Int64
    init(id: Int64, h: Int64) { this.id = id; this.h = h }
    public func hashCode(): Int64 { return h }
    public operator func ==(other: Key): Bool { return id == other.id }
}

struct Val <: Equatable<Val> {
    let x: Int64
    init(x: Int64) { this.x = x }
    public operator func ==(other: Val): Bool { return x == other.x }
}

main() {
    var ok = 0
    // 用户键：内容 + 哈希一致 -> 相等（不同实例）
    let a = HashMap<Key, Int64>()
    a[Key(1, 100)] = 5
    let b = HashMap<Key, Int64>()
    b[Key(1, 100)] = 5
    if (a == b) { ok += 1 }
    // hashCode 不一致（== 为真）-> 不等（cjc 哈希表查找语义）
    let c = HashMap<Key, Int64>()
    c[Key(1, 200)] = 5
    if (a != c) { ok += 1 }
    // 哈希一致但 == 为假 -> 不等
    let d = HashMap<Key, Int64>()
    d[Key(2, 100)] = 5
    if (a != d) { ok += 1 }
    // 值不同 -> 不等
    let e = HashMap<Key, Int64>()
    e[Key(1, 100)] = 6
    if (a != e) { ok += 1 }
    // 用户键 + 用户 Equatable 结构体值
    let sv = HashMap<Key, Val>()
    sv[Key(1, 7)] = Val(3)
    let sv2 = HashMap<Key, Val>()
    sv2[Key(1, 7)] = Val(3)
    if (sv == sv2) { ok += 1 }
    // 无关键顺序
    let o1 = HashMap<Key, Int64>()
    o1[Key(1, 1)] = 10
    o1[Key(2, 2)] = 20
    let o2 = HashMap<Key, Int64>()
    o2[Key(2, 2)] = 20
    o2[Key(1, 1)] = 10
    if (o1 == o2) { ok += 1 }
    // 约束正例：嵌套 ArrayList / Map<String, ArrayList> / ArrayList<String>
    let n1 = ArrayList<ArrayList<Int64>>()
    let sub = ArrayList<Int64>([9])
    n1.add(sub.clone())
    let n2 = ArrayList<ArrayList<Int64>>()
    n2.add(sub.clone())
    if (n1 == n2) { ok += 1 }
    let l1 = HashMap<String, ArrayList<Int64>>()
    l1["k"] = sub.clone()
    let l2 = HashMap<String, ArrayList<Int64>>()
    l2["k"] = sub.clone()
    if (l1 == l2) { ok += 1 }
    let s1 = ArrayList<String>(["x"])
    let s2 = ArrayList<String>(["x"])
    if (s1 == s2) { ok += 1 }
    println(ok)
}
// 预期输出: 9
