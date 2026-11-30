// w104c 回归：泛型 class/enum 的 @Derive 展开（每个可见实例化生成派生实现）。
// 覆盖泛型 class 的 ToString/Equatable/Comparable 与泛型 enum 的
// ToString/Equatable/Hashable（Hashable 以内容敏感性判定：等值同 hash、
// 异载荷 different hash）。
import std.deriving.*

@Derive[ToString, Equatable]
class Holder<T> {
    Holder(let item: T) {}
}

@Derive[ToString]
@Derive[Comparable]
class Score<T> {
    Score(let pts: T) {}
}

@Derive[ToString, Equatable]
enum Maybe<T> {
    | Just(T)
    | Empty
}

@Derive[Hashable]
enum Tag<T> {
    | Val(T)
    | Blank
}

main(): Int64 {
    var ok = 0
    let a = Holder<Int64>(7)
    let b = Holder<Int64>(7)
    let c = Holder<Int64>(8)
    if (a.toString() == "Holder(item: 7)") { ok = ok + 1 }
    if (a == b) { ok = ok + 1 }
    if (a != c) { ok = ok + 1 }
    let s1 = Score<Int64>(3)
    let s2 = Score<Int64>(5)
    if (s1.toString() == "Score(pts: 3)") { ok = ok + 1 }
    if (s1 < s2) { ok = ok + 1 }
    if (s2 > s1) { ok = ok + 1 }
    if (Maybe<Int64>.Just(9).toString() == "Maybe.Just(9)") { ok = ok + 1 }
    if (Maybe<Int64>.Empty.toString() == "Maybe.Empty") { ok = ok + 1 }
    if (Maybe<Int64>.Just(3) == Maybe<Int64>.Just(3)) { ok = ok + 1 }
    if (Maybe<Int64>.Just(3) != Maybe<Int64>.Just(4)) { ok = ok + 1 }
    let t1 = Tag<Int64>.Val(1)
    let t2 = Tag<Int64>.Val(1)
    let t3 = Tag<Int64>.Val(2)
    if (t1.hashCode() == t2.hashCode()) { ok = ok + 1 }
    if (t1.hashCode() != t3.hashCode()) { ok = ok + 1 }
    if (Tag<Int64>.Blank.hashCode() == Tag<Int64>.Blank.hashCode()) { ok = ok + 1 }
    return ok
}
// 预期输出: 13
