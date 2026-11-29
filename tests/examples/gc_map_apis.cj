// 阶段 5a：GC HashMap 方法补全示例（clone/keys/values/remove/clear 等）。
// 默认路径与 --gc 输出一致；类键族在 --gc 下走 GC 表 + GC 数组快照。
import std.collection.*

class Key <: Hashable & Equatable<Key> {
    var id: Int64
    init(i: Int64) { id = i }
    public func hashCode(): Int64 { id }
    public operator func ==(o: Key): Bool { id == o.id }
}

main() {
    let m = HashMap<String, Int64>()
    m["one"] = 1
    m["two"] = 2
    m["three"] = 3
    println(m.size)
    println(m.contains("two"))
    println(m["two"])
    // clone：独立副本，后续写入不影响源表
    let c = m.clone()
    c["four"] = 4
    println(c.size)
    println(m.size)
    m.remove("one")
    println(m.size)
    println(m.isEmpty())
    m.clear()
    println(m.size)
    // 类键族：keys()/values() 数组快照（--gc 下为 GC 数组）
    let mk = HashMap<Key, Int64>()
    mk[Key(1)] = 10
    mk[Key(2)] = 20
    let ks = mk.keys()
    let vs = mk.values()
    println(ks.size)
    println(vs.size)
    println(ks[0].id + ks[1].id)
    println(vs[0] + vs[1])
    println("map-done")
}
// 预期输出: map-done
