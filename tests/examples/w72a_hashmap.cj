// w72a: HashMap 以「实现 Hashable 的 struct」为键（D5）+ 嵌套泛型 HashMap 值（D6）
//
// cjc 1.0.5 语义要点：
//   - struct K <: Hashable & Equatable<K> 作 HashMap/HashSet 键时，按用户
//     hashCode()/operator == 判定相等（不同实例只要 id 相等即同键）
//   - 从 ArrayList<HashMap<..>> 取出的内层 HashMap 仍为引用类型，条目完好
import std.collection.*

struct Key <: Hashable & Equatable<Key> {
    let id: Int64
    init(id: Int64) { this.id = id }
    public func hashCode(): Int64 { return id }
    public operator func ==(other: Key): Bool { return id == other.id }
    public operator func !=(other: Key): Bool { return id != other.id }
}

main(): Int64 {
    // D5：Hashable struct 作 HashMap 键
    let m = HashMap<Key, Int64>()
    m[Key(1)] = 10
    m[Key(2)] = 20
    println(m.get(Key(1)).getOrThrow())
    println(m.get(Key(2)).getOrThrow())
    println(m.contains(Key(3)))
    println(m.size)
    m[Key(1)] = 11
    println(m.get(Key(1)).getOrThrow())
    m.remove(Key(2))
    println(m.size)
    println(m.contains(Key(2)))

    // D5 对照：HashSet<Key> 去重
    let s = HashSet<Key>()
    s.add(Key(1))
    s.add(Key(1))
    s.add(Key(2))
    println(s.size)
    println(s.contains(Key(2)))

    // D6：嵌套泛型 HashMap 值经 ArrayList 取出后仍可检索
    let outer = HashMap<String, ArrayList<HashMap<Int64, Int64>>>()
    let inner = HashMap<Int64, Int64>()
    inner[1] = 100
    inner[2] = 200
    let list = ArrayList<HashMap<Int64, Int64>>()
    list.add(inner)
    outer["a"] = list
    let got = outer.get("a").getOrThrow()
    println(got.size)
    println(got[0].get(1).getOrThrow())
    println(got[0].get(2).getOrThrow())
    println(got[0].size)
    println("done")
    return 0
}

// 预期输出: 0
