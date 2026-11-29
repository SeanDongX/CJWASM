import std.collection.*

struct P {
    var x: Int64
    init(x: Int64) { this.x = x }
    func make(): () -> Int64 {
        return { => this.x + 1 }
    }
}

struct EqPt <: Equatable<EqPt> {
    var x: Int64
    init(x: Int64) { this.x = x }
    public operator func ==(o: EqPt): Bool { return x == o.x }
    public operator func !=(o: EqPt): Bool { return x != o.x }
}

main() {
    // 项 1：zip(b) 部分应用绑定为一等函数值（携带 b 的闭包对象）。
    let a = [1, 2, 3]
    let b = ["x", "y", "z"]
    let z: (Iterable<Int64>) -> Iterator<(Int64, String)> = zip(b)
    for ((n, s) in z(a)) {
        println("${n}${s}")
    }

    // 项 3：HashMap.toArray() 返回 Array<(K, V)>（元组对数组）。
    let m = HashMap<String, Int64>()
    m["a"] = 1
    m["b"] = 2
    m["c"] = 3
    let arr = m.toArray()
    println(arr.size)
    for ((k, v) in arr) {
        println("${k}=${v}")
    }

    // 项 4：String 切片越界抛 IndexOutOfBoundsException（消息对齐 cjc）。
    let s = "abc"
    try {
        println(s[1..5])
    } catch (e: IndexOutOfBoundsException) {
        println("oob: ${e.message}")
    }
    println(s[1..3])

    // 项 5：Array<T>.indexOf/contains 对 Equatable 元素（内建）合法可用；
    // 对未派生 Equatable 的 struct/class/enum/tuple 元素则由语义检查拒绝。
    let nums = [10, 20, 30]
    println(nums.indexOf(20).isSome())
    println(nums.contains(10))

    // 项 6：struct 方法内 lambda 捕获 this 合法。
    let p = P(5)
    let g = p.make()
    println(g())
}
