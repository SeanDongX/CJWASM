// w123b：容器 get 家族返回 Option<T>（cjc 1.0.5 实测）；getOrThrow 载荷为引用类型时可写。
import std.collection.*

class Box {
    public var v: Int64
    public init(v: Int64) {
        this.v = v
    }
}

main() {
    let bs = ArrayList<Box>()
    bs.add(Box(10))
    bs.get(0).getOrThrow().v = 42
    println(bs.get(0).getOrThrow().v)

    let m = HashMap<String, Int64>()
    m["k"] = 5
    println(m.get("k").getOrThrow())
}
// 预期输出: 5
