// w126b：字符串插值深水（ArrayList/Option/UInt64 文本化、多次求值顺序）+ 比较/
// 排序深水（浮点/无符号 compare、max 多值、Comparable 降序排序）。
import std.collection.*
import std.sort.*

var calls: Int64 = 0
func next(tag: String): String {
    calls++
    return "${tag}${calls}"
}

class Item <: Comparable<Item> {
    let k: Int64
    init(k: Int64) { this.k = k }
    public func compare(o: Item): Ordering {
        if (k < o.k) { Ordering.LT } else if (k > o.k) { Ordering.GT } else { Ordering.EQ }
    }
}

main() {
    let xs = ArrayList<Int64>([4, 5])
    println("${xs}")
    println(xs.toString())
    let o: Option<Int64> = Some(5)
    let n: Option<Int64> = None
    println("${o}/${n}")
    println("${18446744073709551615u64}")
    println("a${next("A")}b${next("B")}c=${calls}")
    println((2.5).compare(1.5))
    let u: UInt32 = 4294967295
    println(u.compare(1))
    let a: Int64 = 1
    let b: Int64 = 7
    let c: Int64 = 3
    println(max(a, b, c))
    let items = ArrayList<Item>([Item(3), Item(1), Item(2)])
    sort<Item>(items, descending: true)
    for (it in items) { print("${it.k},") }
    println("")
    println(items[0].k)
}
// 预期输出: 3
