// w69a: 闭包纵深回归（捕获函数值 / 捕获循环变量 / 捕获 this / throwing lambda）
import std.collection.*

func adder(n: Int64): (Int64) -> Int64 {
    return { x: Int64 => x + n }
}

func compose2(f: (Int64) -> Int64, g: (Int64) -> Int64): (Int64) -> Int64 {
    return { x: Int64 => f(g(x)) }
}

class Counter {
    var n: Int64 = 0
    public func inc(): Int64 {
        n = n + 1
        return n
    }
    public func makeMethod(): () -> Int64 {
        return { => inc() }
    }
    public func makeField(): () -> Int64 {
        return { => n }
    }
    public func makeThisField(): () -> Int64 {
        return { => this.n + 100 }
    }
    public func makeThisMethod(): () -> Int64 {
        return { => this.inc() }
    }
}

main(): Int64 {
    // 捕获函数值（闭包环境内存函数值再间接调用）
    let inc = adder(1)
    let dbl = { x: Int64 => x * 2 }
    let both = compose2(inc, dbl)
    println(both(7))

    // 捕获循环变量：cjc 每次迭代新绑定
    let fns = ArrayList<() -> Int64>()
    for (i in 0..3) {
        fns.add({ => i })
    }
    for (f in fns) {
        println(f())
    }

    // 捕获 this（方法 / 字段 / this.field / this.method）
    let c = Counter()
    let m = c.makeMethod()
    println(m())
    println(m())
    let fld = c.makeField()
    println(fld())
    c.inc()
    println(fld())
    let tf = c.makeThisField()
    println(tf())
    let tm = c.makeThisMethod()
    println(tm())

    // lambda 体内 throw，被外层 try/catch 捕获
    try {
        let t = { => throw Exception("lam-x") }
        t()
        println("unreachable")
    } catch (e: Exception) {
        println("caught ${e.message}")
    }
    try {
        let g = { n: Int64 =>
            if (n > 0) {
                throw Exception("pos-${n}")
            }
            return n
        }
        println(g(5))
    } catch (e: Exception) {
        println("caught2 ${e.message}")
    }

    println("done")
    return 0
}
// 预期输出: 0
