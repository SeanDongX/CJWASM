// w74b: 容器键与装箱（D4 class 键 / D5 Option 键 / D7 Any 装箱 Option）
//
// cjc 1.0.5 语义要点：
//   - D4: 实现 Hashable & Equatable 的 class 作 HashMap 键时，按用户
//     hashCode()/operator == 判定相等（不同实例只要 id 相等即同键）
//   - D5: Option<Int64> 为 Hashable；None 固定哈希、Some(v) 按 v，相等按 tag+载荷
//   - D7: Any 装箱 Option 后，类型模式命中绑定的是 Option 盒引用（载荷不丢）
import std.collection.*

class KKey <: Hashable & Equatable<KKey> {
    let id: Int64
    let tag: String
    init(id: Int64, tag: String) { this.id = id; this.tag = tag }
    public func hashCode(): Int64 { return id * 31 }
    public operator func ==(o: KKey): Bool { return id == o.id }
    public operator func !=(o: KKey): Bool { return !(this == o) }
}

main(): Int64 {
    // D4：实现 Hashable 的 class 作 HashMap 键
    let cm = HashMap<KKey, Int64>()
    cm[KKey(1, "a")] = 10
    cm[KKey(2, "b")] = 20
    println(cm.get(KKey(1, "other")).getOrThrow())
    println(cm.get(KKey(2, "x")).getOrThrow())
    println(cm.size)
    println(cm.contains(KKey(3, "?")))
    cm[KKey(1, "z")] = 99
    println(cm.get(KKey(1, "q")).getOrThrow())
    println(cm.size)

    // D5：Option<Int64> 作 HashMap 键
    let om = HashMap<Option<Int64>, Int64>()
    om[Some(1)] = 10
    om[None] = 20
    om[Some(2)] = 30
    println(om.get(Some(1)).getOrThrow())
    println(om.get(None).getOrThrow())
    println(om.get(Some(2)).getOrThrow())
    println(om.size)
    println(om.contains(Some(3)))

    // D7：Any 装箱 Option，类型模式命中后保留 Option 盒（载荷不丢）
    let any: Any = Option<Option<Int64>>.Some(Option<Int64>.Some(42))
    match (any) {
        case x: Option<Option<Int64>> => println(x.getOrThrow().getOrThrow())
        case _ => println("other")
    }
    let nany: Any = Option<Option<Int64>>.None
    match (nany) {
        case x: Option<Option<Int64>> => println(x.isNone())
        case _ => println("other")
    }
    println("done")
    return 0
}

// 预期输出: 0
