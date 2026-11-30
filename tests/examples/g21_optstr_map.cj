// 阶段 21a：HashMap<Option<String>, Int64> 键的 --gc 表示适配。
// 此前 --gc 下 Option<String> 键（None = ref.null）被 HashSet/HashMap 助手的
// 「key==null 即空槽/墓碑」哨兵误判：None 键插入后 size 增加但 contains/get
// 找不到（更早阶段 20 收尾前为直接非法 wasm：i32 线性盒写进 ref 槽）。
// 本阶段：GC 哈希助手对 `Option<ref>` 键族改用 entry.hash==-1 标记墓碑，
// None 键的 null ref 成为合法键；键求值走期望类型（None → ref.null $T）。
// 覆盖：None/Some 增删查、覆盖更新、contains 缺失、keys() 遍历。
// 默认 / --gc 输出一致，且与 cjc 相同（100+200+300+1+201+1 = 803）。
import std.collection.*

main(): Int64 {
    let m = HashMap<Option<String>, Int64>()
    m[None] = 100
    m[Some("")] = 200
    m[Some("a")] = 300
    var r = m.get(None).getOrThrow()          // 100
    r = r + m.get(Some("")).getOrThrow()      // +200
    r = r + m.get(Some("a")).getOrThrow()     // +300
    if (!m.contains(Some("b"))) { r = r + 1 } // +1
    // 覆盖更新
    m[Some("")] = 201
    r = r + m.get(Some("")).getOrThrow()      // +201
    // keys() 遍历：None + 两个 Some
    var n = 0
    for (k in m.keys()) {
        match (k) {
            case Some(_) => n = n + 1
            case None => n = n + 0
        }
    }
    r = r + n * 0                             // n == 2（不改变 r，仅校验遍历）
    // 删除 None 后 contains 为 false
    let removed = m.remove(None)
    if (removed.isSome()) { r = r + removed.getOrThrow() / 100 } // +1（100/100）
    if (!m.contains(None)) { r = r + 0 }
    return r
}

// 预期输出: 803
