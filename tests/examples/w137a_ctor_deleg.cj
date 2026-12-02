// w137a 回归示例：struct 次构造器 this(...) 委托（值类型直接调用目标重载，
// 不走 call_indirect）。cjc 1.0.5 与 cjwasm stdout 逐字节一致。
// 预期 stdout：
// 3,6
// 5,10
// 5,6
// hello:5
// T(11)
// T(4)
// 9,18
// 2,4
struct Pair {
    var x: Int64
    var y: Int64
    init(x: Int64, y: Int64) {
        this.x = x
        this.y = y
    }
    init(v: Int64) {
        this(v, v * 2)
    }
    init() {
        this(3)
    }
}

struct Named {
    let name: String
    let n: Int64
    init(name: String, n: Int64) {
        this.name = name
        this.n = n
    }
    init(name: String) {
        this(name, name.size)
    }
}

interface Desc {
    func desc(): String
}

struct Tagged <: Desc {
    let v: Int64
    init(v: Int64) {
        this.v = v
    }
    init() {
        this(11)
    }
    public func desc(): String {
        return "T(${this.v})"
    }
}

class Ctl {
    var a: Int64
    var b: Int64
    init(x: Int64, y: Int64) {
        this.a = x
        this.b = y
    }
    init(v: Int64) {
        this(v, v * 2)
    }
    init() {
        this(9)
    }
}

main() {
    println("${Pair().x},${Pair().y}")
    println("${Pair(5).x},${Pair(5).y}")
    println("${Pair(5, 6).x},${Pair(5, 6).y}")
    println("${Named("hello").name}:${Named("hello").n}")
    println(Tagged().desc())
    let d: Desc = Tagged(4)
    println(d.desc())
    println("${Ctl().a},${Ctl().b}")
    println("${Ctl(2).a},${Ctl(2).b}")
}
