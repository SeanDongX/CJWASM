// w144c: 集合结构性相等（ArrayList / HashSet / HashMap，cjc 1.0.5 实测对齐）
// 以及 HashMap<K,V>([(k,v),…]) 键值对数组构造（此前静默得到空映射）。
import std.collection.*

main() {
    var ok = 0
    if (ArrayList<Int64>([1, 2, 3]) == ArrayList<Int64>([1, 2, 3])) { ok += 1 }
    if (ArrayList<String>(["a", "b"]) == ArrayList<String>(["a", "b"])) { ok += 1 }
    if (!(ArrayList<Float64>([0.0]) == ArrayList<Float64>([1.0]))) { ok += 1 }
    if (HashSet<Int64>([1, 2, 3]) == HashSet<Int64>([3, 2, 1])) { ok += 1 }
    if (HashSet<String>(["x", "y"]) != HashSet<String>(["x", "z"])) { ok += 1 }
    if (HashMap<Int64, Int64>([(1, 10), (2, 20)]) == HashMap<Int64, Int64>([(2, 20), (1, 10)])) { ok += 1 }
    let m = HashMap<String, Int64>([("a", 1), ("b", 2)])
    if (m.size == 2) { ok += 1 }
    if (m.get("a") == Some(1)) { ok += 1 }
    let s = HashSet<String>()
    s.add("x")
    s.add("y")
    let t = s.clone()
    if (s == t) { ok += 1 }
    println(ok)
}
// 预期输出: 9
