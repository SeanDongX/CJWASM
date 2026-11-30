// 任务包 #5（阶段 4c）：HashMap 引用键的 GC 表示（String / 类；枚举键保持线性）。
// String 键与类键在 --gc 下走 $GHashMap$K$V（开放寻址 + 插入序表），
// 默认路径走既有线性哈希表；两种模式输出一致。
// 预期输出: 2
import std.collection.*
import std.deriving.*

// w98c NS9：HashMap 键须实现 Hashable + Equatable<自身>（cjc 9.2 约束）。
@Derive[Hashable]
@Derive[Equatable]
class Item {
    Item(public var id: Int64) {}
}

@Derive[Hashable]
@Derive[Equatable]
enum Color {
    Red | Green | Blue
}

main() {
    // 1. String 键：churn 2000 次插入 + 覆写，size/get/contains/remove/for-in。
    let m = HashMap<String, Int64>()
    var i = 0
    while (i < 2000) {
        m.add("k${i}", i)
        i = i + 1
    }
    m.add("k0", 1000)
    var j = 0
    while (j < 2000) {
        if (j % 2 == 0) {
            m.add("k${j}", j + 10000)
        }
        j = j + 1
    }
    println(m.size)
    println(m["k0"])
    println(m.get("k1999").getOrThrow())
    println(m.contains("k1234"))
    var sum = 0
    for ((k, v) in m) {
        sum = sum + v
    }
    println(sum)
    let removed = m.remove("k1")
    println(removed.getOrThrow())
    println(m.size)
    m.clear()
    println(m.size)

    // 2. 类键：按对象引用哈希/相等（同一实例命中）。
    let cm = HashMap<Item, String>()
    let a = Item(1)
    let b = Item(2)
    cm.add(a, "one")
    cm.add(b, "two")
    println(cm.size)
    println(cm[a])
    println(cm.contains(b))
    println(cm.get(a).getOrThrow())

    // 3. 枚举键：枚举仍为线性表示，走既有线性哈希表（两种模式一致）。
    let em = HashMap<Color, Int64>()
    em.add(Color.Red, 1)
    em.add(Color.Green, 2)
    println(em.size)
    println(em[Color.Green])

    return 2000
}
