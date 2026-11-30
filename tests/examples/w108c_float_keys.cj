// w108c: Float16/Float32/Float64 作 HashMap/HashSet 键 —— 位型编码回归
// （0.1 等浮点键不再被截断为 0；half 舍入/±0 归一与 cjc 一致）
import std.collection.*

main() {
    var ok = 0
    let m = HashMap<Float16, Int64>()
    m.add(0.1, 1)
    m.add(0.2, 2)
    m.add(0.1, 11)
    if (m.size == 2) { ok = ok + 1 }
    if (m.get(0.1).getOrThrow() == 11) { ok = ok + 1 }
    if (m.get(0.2).getOrThrow() == 2) { ok = ok + 1 }
    if (!m.contains(0.3)) { ok = ok + 1 }
    let removed = m.remove(0.1)
    if (removed.getOrThrow() == 11 && m.size == 1) { ok = ok + 1 }

    // 同一 half 值（1.0 与 1.0001 均舍入为 1.0）为同一键
    let s = HashSet<Float16>()
    s.add(1.0)
    s.add(1.0001)
    if (s.size == 1 && s.contains(1.0)) { ok = ok + 1 }

    let d = HashMap<Float32, Int64>()
    d[0.1] = 5
    d[0.2] = 6
    if (d[0.1] == 5 && d[0.2] == 6 && d.size == 2) { ok = ok + 1 }

    // ±0 为同一键（cjc：0.0 与 -0.0 相等）
    let z = HashMap<Float64, Int64>()
    z.add(0.0, 1)
    z.add(-0.0, 2)
    if (z.size == 1 && z.get(-0.0).getOrThrow() == 2) { ok = ok + 1 }

    println(ok)
}
// 预期输出: 8
