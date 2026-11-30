// w101a 回归：@Derive[Comparable]（struct/enum）与 class 派生展开（ToString/Comparable）。
// 运行期可验证项（不涉及 DefaultHasher 运行期实现）：compare/比较运算符/ToString。
import std.deriving.*

@Derive[Comparable]
struct S {
    S(let b: Int64, let c: Int64) {}
    let a = 0
}

@Derive[Comparable]
enum E {
    | E1
    | E2(Int64)
    | E3(Int64, Int64)
}

@Derive[ToString]
@Derive[Comparable, Equatable]
class P {
    P(let id: Int64, let tag: String) {}
}

main(): Int64 {
    var ok = 0
    // struct 字典序：先 b 后 c 再 a
    if (S(1, 2) < S(2, 3)) { ok = ok + 1 }
    if (S(1, 2) < S(1, 3)) { ok = ok + 1 }
    if (S(1, 4) == S(1, 4)) { ok = ok + 1 }
    if (S(1, 4) != S(2, 4)) { ok = ok + 1 }
    if (S(3, 2).compare(S(1, 9)) == Ordering.GT) { ok = ok + 1 }
    if (S(1, 2) <= S(1, 2)) { ok = ok + 1 }
    if (S(2, 2) >= S(2, 2)) { ok = ok + 1 }
    // enum：判别式优先，再载荷字典序
    if (E.E1 < E.E2(1)) { ok = ok + 1 }
    if (E.E2(1) < E.E3(1, 2)) { ok = ok + 1 }
    if (E.E3(1, 1) < E.E3(1, 2)) { ok = ok + 1 }
    if (E.E2(1) == E.E2(1)) { ok = ok + 1 }
    if (E.E2(1).compare(E.E1) == Ordering.GT) { ok = ok + 1 }
    // class 派生（ToString + 逐字段比较）
    if (P(1, "a").toString() == "P(id: 1, tag: a)") { ok = ok + 1 }
    if (P(1, "a") == P(1, "a")) { ok = ok + 1 }
    if (P(1, "a") < P(2, "b")) { ok = ok + 1 }
    if (P(2, "a").compare(P(1, "z")) == Ordering.GT) { ok = ok + 1 }
    return ok
}
// 预期输出: 16
