// w91c: 构造函数 this()/super() 委派（init 三态模型）回归示例
open class Base {
    var tag: Int64
    init() {
        tag = 7
    }
}

class Derived <: Base {
    var x: Int64
    init() {
        x = 1
    }
    init(a: Int64) {
        this()
        x = x + a
    }
}

open class P {
    var p: Int64
    init(v: Int64) {
        p = v
    }
}

class Q <: P {
    var q: Int64
    init() {
        super(9)
        q = 2
    }
}

main() {
    let d = Derived(5)
    println(d.x)
    let e = Derived()
    println(e.tag)
    println(e.x)
    let q = Q()
    println(q.p)
    println(q.q)
}
// 预期输出: 2
