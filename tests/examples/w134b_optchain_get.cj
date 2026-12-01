// w134b：Option 链 followup —— StringBuilder.capacity 接受面 + 容器 get 的 Option 语义。
//
// cjc 1.0.5 实测：
//   - `Option<StringBuilder>?.capacity` → Some(32)（空串）/ None
//   - `ArrayList.get(i)` / `Array.get(i)` 返回 Option<T>，越界/负下标 → None
//   - `Option<ArrayList>?.get(i)` 为 Option<Option<T>>（Some(Some(v))/Some(None)）
//   - `HashMap.get(k)` 缺失键 → None
import std.collection.*

main(): Int64 {
    var ok: Int64 = 0

    // StringBuilder.capacity：cjc 空串 32；33 字符后 48。
    let sb = StringBuilder()
    if (sb.capacity == 32) { ok = ok + 1 }
    var i = 0
    while (i < 33) { sb.append("a"); i++ }
    if (sb.capacity == 48) { ok = ok + 1 }

    let ob: Option<StringBuilder> = Some(StringBuilder())
    println(ob?.capacity)
    let nb: Option<StringBuilder> = None
    println(nb?.capacity)
    if ((ob?.capacity).getOrThrow() == 32) { ok = ok + 1 }

    // ArrayList.get → Option<T>；越界/负下标 None。
    let a = ArrayList<Int64>([7, 8])
    println(a.get(0))
    println(a.get(9))
    println(a.get(-1))
    println(a.get(0).getOrThrow())
    if (a.get(1).getOrThrow() == 8) { ok = ok + 1 }

    // Option<ArrayList>?.get → Option<Option<T>>。
    let oa: Option<ArrayList<Int64>> = Some(ArrayList<Int64>([7, 8]))
    println(oa?.get(1))
    println(oa?.get(9))
    let na: Option<ArrayList<Int64>> = None
    println(na?.get(0))
    let inner: Option<Int64> = (oa?.get(1)).getOrThrow()
    if (inner.getOrThrow() == 8) { ok = ok + 1 }

    // Array.get → Option<T>（动态越界 None）。
    let arr: Array<Int64> = [7, 8]
    println(arr.get(0))
    let box = ArrayList<Int64>([9])
    let idx = box[0]
    println(arr.get(idx))
    if (arr.get(0).getOrThrow() == 7) { ok = ok + 1 }

    // HashMap.get 缺失/命中（既有 Option 语义，回归保护）。
    let m = HashMap<String, Int64>()
    m["k"] = 5
    println(m.get("k"))
    println(m.get("zz"))
    if (m.get("zz").isNone()) { ok = ok + 1 }

    // 预期输出: 7
    return ok
}
