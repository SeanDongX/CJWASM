// w81d: 容器/字符串/闭包小边回归（ArrayList reverse+first/last Option、HashMap 迭代中改已有键值、Range.step、split(maxSplits)、值类型 is、闭包捕获 String 插值、getOrDefault(λ) 插值）
import std.collection.*

main() {
    let a = ArrayList<Int64>([5, 7, 8])
    a.reverse()
    println("rev=${a[0]},${a[1]},${a[2]} first=${a.first} last=${a.last}")

    let m = HashMap<String, Int64>()
    m["a"] = 1
    m["b"] = 2
    for ((k, v) in m) {
        m[k] = v * 10
    }
    println("sum=${m["a"] + m["b"]} empty=${m.isEmpty()}")

    println("step=${(1..10 : 3).step}")

    let parts = "a,b,c,d".split(",", 2)
    println("parts=${parts.size} tail=${parts[1]}")

    let bytes = "abc".toArray()
    println("isU=${bytes[1] is UInt8}")

    let prefix = "p-"
    let f = { name: String => "${prefix}${name}" }
    println("cap=${f("x")}")

    let z = m.get("z").getOrDefault({ => 7 })
    println("def=${z}")
    println("${z}")
}
// 预期输出: 7
