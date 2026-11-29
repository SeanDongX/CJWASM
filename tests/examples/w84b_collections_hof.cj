// w84b: 集合与高阶函数 —— sort 具名比较器 / stableSort / sortBy / sortDescending、
//       LinkedList / ArrayStack、Option map/filter/flatMap、HashMap addIfAbsent 与缺失键异常
import std.collection.*
import std.sort.*

struct P {
    var name: String
    var age: Int64
    init(n: String, a: Int64) {
        name = n
        age = a
    }
}

func cmpP(a: P, b: P): Ordering {
    if (a.age < b.age) { return Ordering.LT }
    if (a.age > b.age) { return Ordering.GT }
    return Ordering.EQ
}

func cmpI(a: Int64, b: Int64): Ordering {
    if (a < b) { return Ordering.LT }
    if (a > b) { return Ordering.GT }
    return Ordering.EQ
}

main() {
    // D1：具名函数引用作比较器（λ 形式此前已可用）
    let xs = [P("bob", 30), P("amy", 25), P("zoe", 40)]
    sort(xs, by: cmpP)
    print("sortRef:")
    for (p in xs) { print(" ${p.name}-${p.age}") }
    println("")

    // D2：stableSort / sortBy / sortDescending
    let ys = [5, 3, 8, 1]
    stableSort(ys, cmpI)
    print("stable:")
    for (v in ys) { print(" ${v}") }
    println("")

    let zs = [P("a", 3), P("b", 1), P("c", 2)]
    zs.sortBy(comparator: cmpP)
    print("sortBy:")
    for (p in zs) { print(" ${p.name}") }
    println("")

    let ns = [4, 1, 3, 2]
    ns.sortDescending()
    print("desc:")
    for (v in ns) { print(" ${v}") }
    println("")

    // D3：LinkedList
    let ll = LinkedList<Int64>()
    ll.addFirst(2)
    ll.addFirst(1)
    ll.addLast(3)
    ll.addLast(4)
    print("ll:")
    for (x in ll) { print(" ${x}") }
    println("")
    println("llSize=${ll.size} first=${ll.first} last=${ll.last}")
    println("rf=${ll.removeFirst()} rl=${ll.removeLast()} sz=${ll.size}")
    ll.clear()
    println("cleared=${ll.size} isEmpty=${ll.isEmpty()}")

    // D4：ArrayStack（add 入栈 / peek / remove 返回 Option）
    let st = ArrayStack<Int64>()
    st.add(10)
    st.add(20)
    println("stSize=${st.size} peek=${st.peek().getOrThrow()}")
    println("pop=${st.remove().getOrThrow()} sz=${st.size}")
    println("pop2=${st.remove().getOrThrow()} empty=${st.remove().isNone()}")

    // D5：Option 高阶方法（λ 实际调用）
    let s = Option<Int64>.Some(6)
    println("map=${s.map({x: Int64 => x * 3}).getOrThrow()}")
    println("filter=${s.filter({x: Int64 => x > 5}).isSome()} ${s.filter({x: Int64 => x > 9}).isNone()}")
    println("flat=${s.flatMap({x: Int64 => Option<Int64>.Some(x + 1)}).getOrThrow()}")
    let n = Option<Int64>.None
    println("noneMap=${n.map({x: Int64 => x + 1}).isNone()} noneFilter=${n.filter({x: Int64 => x > 0}).isNone()}")

    // D6：HashMap addIfAbsent + 缺失键下标抛异常
    let m = HashMap<String, Int64>()
    m.add("a", 1)
    m.addIfAbsent("b", 2)
    m.addIfAbsent("a", 100)
    println("mapA=${m["a"]} mapB=${m["b"]} size=${m.size}")
    try {
        let v = m["zz"]
        println("read=${v}")
    } catch (e: Exception) {
        println("missing=threw")
    }
}
// 预期输出: missing=threw
