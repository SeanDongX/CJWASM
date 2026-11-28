// w59b 回归：字符串插值 Option/ToString 文本化 + 局部函数名作用域 +
// try-finally 内嵌套块 return。返回值用于 system_test 比对。
// 预期输出: 123

class Pt <: ToString {
    var x: Int64
    init(x: Int64) {
        this.x = x
    }
    public func toString(): String {
        return "Pt(${x})"
    }
}

class Holder {
    var cb: (Int64) -> Int64
    init(cb: (Int64) -> Int64) {
        this.cb = cb
    }
    // 函数类型字段调用 cb(v)：不应因其它函数中同名局部函数而被误报越界。
    func apply(v: Int64): Int64 {
        return cb(v)
    }
}

func outer(n: Int64): Int64 {
    func dbl(x: Int64): Int64 {
        return x * 2
    }
    return dbl(n)
}

func withFinally(x: Int64): Int64 {
    try {
        if (x > 0) {
            return 10
        }
    } finally {
        println("fin")
    }
    return 0
}

main(): Int64 {
    let a: Option<Int64> = Some(7)
    let b: Option<Int64> = None
    println("a=${a} b=${b}")
    println("p=${Pt(5)}")
    let h = Holder({ x: Int64 => x + 1 })
    println(h.apply(41))
    println(outer(21))
    println(withFinally(1))
    return 123
}
