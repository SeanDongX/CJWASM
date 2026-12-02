// w145c 回归示例：局部函数（含遮蔽同名全局函数）语义
func f(x: Int64): Int64 { return 100 }

func basic(): Int64 {
    func add(a: Int64, b: Int64): Int64 { return a + b }
    return add(2, 3)
}

func capture(): Int64 {
    let k = 10
    var acc = 0
    func add(x: Int64): Int64 { return x + k }
    func bump(n: Int64): Unit { acc = acc + n }
    bump(3)
    bump(4)
    return add(acc)
}

func recur(n: Int64): Int64 {
    func fact(x: Int64): Int64 {
        if (x <= 1) { return 1 }
        return x * fact(x - 1)
    }
    return fact(n)
}

func shadow(): Int64 {
    func f(x: Int64): Int64 { return x + 1 }
    return f(5)
}

func shadowRet(): String {
    func f(x: Int64): String { return "local" }
    let s: String = f(1)
    return s
}

func lambdaShadow(): Int64 {
    let g = { x: Int64 => x * 2 }
    return g(3)
}

class C {
    var base: Int64 = 7
    public func run(): Int64 {
        func add(x: Int64): Int64 { return x + base }
        return add(2)
    }
}

main() {
    println(basic())
    println(capture())
    println(recur(5))
    println(shadow())
    println(f(5))
    println(shadowRet())
    println(lambdaShadow())
    println(C().run())
}
