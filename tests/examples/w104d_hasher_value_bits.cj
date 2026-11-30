// w104d 回归：@Derive[Hashable] 派生 hashCode 逐字段混入字段值（同型不同值异 hash、
// 同值同 hash），以及派生类型作为 HashSet 元素（Hashable + Equatable 登记）。
import std.collection.*
import std.deriving.*

@Derive[Hashable]
struct Key {
    Key(let a: Int64, let b: Int64) {}
}

@Derive[Hashable]
enum Tag {
    | A
    | B(Int64)
    | C(Int64)
}

@Derive[Hashable]
struct Inner {
    Inner(let v: Int64) {}
}

@Derive[Hashable]
struct Outer {
    Outer(let i: Inner, let s: String) {}
}

@Derive[Hashable, Equatable]
struct P {
    P(let x: Int64, let y: Int64) {}
}

main() {
    var ok = 0
    // struct：字段值参与 hash（同值同 hash、任一字段不同则异 hash）
    if (Key(1, 2).hashCode() == Key(1, 2).hashCode()) { ok = ok + 1 }
    if (Key(1, 2).hashCode() != Key(1, 3).hashCode()) { ok = ok + 1 }
    if (Key(1, 2).hashCode() != Key(2, 2).hashCode()) { ok = ok + 1 }
    // enum：变体判别与载荷值都参与 hash
    if (Tag.B(1).hashCode() == Tag.B(1).hashCode()) { ok = ok + 1 }
    if (Tag.B(1).hashCode() != Tag.B(2).hashCode()) { ok = ok + 1 }
    if (Tag.B(1).hashCode() != Tag.A.hashCode()) { ok = ok + 1 }
    if (Tag.B(1).hashCode() != Tag.C(1).hashCode()) { ok = ok + 1 }
    // 嵌套派生字段 + 字符串内容字段
    if (Outer(Inner(1), "hi").hashCode() == Outer(Inner(1), "hi").hashCode()) { ok = ok + 1 }
    if (Outer(Inner(1), "hi").hashCode() != Outer(Inner(2), "hi").hashCode()) { ok = ok + 1 }
    if (Outer(Inner(1), "hi").hashCode() != Outer(Inner(1), "ho").hashCode()) { ok = ok + 1 }
    // 派生类型作 HashSet 元素（@Derive 合成 hashCode/op_eq → 视为实现 Hashable/Equatable）
    let s = HashSet<P>()
    s.add(P(1, 2))
    s.add(P(1, 2))
    s.add(P(1, 3))
    if (s.size == 2) { ok = ok + 1 }
    if (s.contains(P(1, 3))) { ok = ok + 1 }
    if (!s.contains(P(2, 2))) { ok = ok + 1 }
    println(ok)
}
// 预期输出: 13