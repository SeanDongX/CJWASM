// w103b 回归：泛型 struct 的 @Derive 展开（每个可见实例化生成派生实现）。
// 覆盖单/多类型形参、Int64/String 实例化，以及 ToString/Equatable/Hashable。
import std.deriving.*

@Derive[ToString, Equatable]
struct Box<T> {
    let value: T
    init(v: T) {
        this.value = v
    }
}

@Derive[ToString, Equatable, Hashable]
struct Pair<A, B> {
    let first: A
    let second: B
    init(x: A, y: B) {
        this.first = x
        this.second = y
    }
}

main(): Int64 {
    var ok = 0
    if (Box<Int64>(42).toString() == "Box(value: 42)") { ok = ok + 1 }
    if (Box<String>("hi").toString() == "Box(value: hi)") { ok = ok + 1 }
    if (Box<Int64>(1) == Box<Int64>(1)) { ok = ok + 1 }
    if (Box<Int64>(1) != Box<Int64>(2)) { ok = ok + 1 }
    if (Pair<Int64, String>(7, "z").toString() == "Pair(first: 7, second: z)") { ok = ok + 1 }
    if (Pair<Int64, String>(7, "z") == Pair<Int64, String>(7, "z")) { ok = ok + 1 }
    if (Pair<Int64, String>(7, "z").hashCode() == Pair<Int64, String>(7, "z").hashCode()) { ok = ok + 1 }
    return ok
}
// 预期输出: 7
