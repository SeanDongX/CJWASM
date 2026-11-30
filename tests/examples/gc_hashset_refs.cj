// 任务包 #5（阶段 4c）：HashSet 引用元素的 GC 表示（String / 类）。
// --gc 下走 $GHashSet$T（开放寻址 + 插入序表），默认路径走既有线性哈希表。
// 预期输出: false
import std.collection.*
import std.deriving.*

// w98c NS9：HashSet 元素须实现 Hashable + Equatable<自身>（cjc 9.2 约束）。
@Derive[Hashable]
@Derive[Equatable]
class Tag {
    Tag(public var id: Int64) {}
}

main() {
    // 1. String 元素：去重、contains、size、remove。
    let s = HashSet<String>()
    s.add("alpha")
    s.add("beta")
    s.add("alpha")
    s.add("gamma")
    println(s.size)
    println(s.contains("beta"))
    println(s.contains("delta"))
    s.remove("beta")
    println(s.size)
    println(s.contains("beta"))

    // 2. 类元素：按对象引用去重/查找。
    let t1 = Tag(1)
    let t2 = Tag(2)
    let cs = HashSet<Tag>()
    cs.add(t1)
    cs.add(t1)
    cs.add(t2)
    println(cs.size)
    println(cs.contains(t1))
    println(cs.contains(Tag(3)))

    return 3
}
