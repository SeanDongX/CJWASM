import std.collection.*
// w109c：HashSet.remove 返回 Bool（是否移除成功）；HashMap.addIfAbsent 返回 Option<V>
// （已存在 → Some(旧值)，新插入 → None）。cjc 1.0.5 实测口径。
main(): Int64 {
    var acc: Int64 = 0

    let s = HashSet<Int64>()
    s.add(1)
    s.add(2)
    s.add(3)
    let r1 = s.remove(2)      // true
    let r2 = s.remove(99)     // false
    if (r1) {
        acc = acc + 1
    }
    if (!r2) {
        acc = acc + 10
    }

    let m = HashMap<String, Int64>()
    let a = m.addIfAbsent("x", 10)   // None
    let b = m.addIfAbsent("x", 99)   // Some(10)
    match (a) {
        case None => acc = acc + 100
        case Some(_) => acc = acc + 1000
    }
    match (b) {
        case Some(v) =>
            if (v == 10) {
                acc = acc + 10000
            } else {
                acc = acc + 20000
            }
        case None => acc = acc + 100000
    }

    return acc  // 预期输出: 10111
}
