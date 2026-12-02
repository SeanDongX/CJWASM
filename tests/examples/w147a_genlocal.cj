// w147a 回归：局部泛型函数真单态化 + 嵌套局部函数按（名, arity）多槽捕获。
// 期望输出（cjc 1.0.5 与 CJWasm 逐字节一致）：
//   5000000000
//   3.000000
//   ok!
//   x1
//   12
//   abab
//   nz
//   51
//   5

// 1) 局部泛型函数 Int64 实例（超出 i32 范围）
func wide(): Int64 {
    func id<T>(x: T): T { return x }
    return id<Int64>(5000000000)
}

// 2) Float64 实例
func f64v(): Float64 {
    func id<T>(x: T): T { return x }
    return id<Float64>(1.5) * 2.0
}

// 3) String 实例 + 拼接（调用点静态返回类型为 String）
func concat(): String {
    func id<T>(x: T): T { return x }
    return id<String>("ok") + id("!")
}

// 4) 双形参 + String/Int64 两实例
func two_args(): String {
    func pick<T>(a: T, b: T): T { return a }
    return pick<String>("x", "y") + pick<Int64>(1, 2).toString()
}

// 5) 嵌套控制流块中的调用点
func nested_block(): Int64 {
    func id<T>(x: T): T { return x }
    var r = 0
    for (i in 0..3) {
        if (i == 1) { r = r + id<Int64>(10) } else { r = r + id<Int64>(i) }
    }
    return r
}

// 6) 泛型局部函数捕获外层变量
func captured(): String {
    let s = "ab"
    func dup<T>(x: T): String { return s + s }
    return dup<Int64>(1)
}

// 7) 嵌套泛型局部调用作为拼接操作数（显式类型实参须保留）
func nested_call(): String {
    func id<T>(x: T): T { return x }
    let n = "n"
    return id<String>(n) + id<String>("z")
}

// 8) 嵌套局部函数按名捕获重载外层局部函数
func overload_capture(): Int64 {
    func f(x: Int64): Int64 { return x * 10 }
    func f(x: Int64, y: Int64): Int64 { return x + y }
    func g(): Int64 { return f(4) + f(5, 6) }
    return g()
}

// 9) 内层同签名局部函数遮蔽外层
func shadow(): Int64 {
    func f(x: Int64): Int64 { return x * 10 }
    if (true) {
        func f(x: Int64): Int64 { return x + 1 }
        return f(4)
    }
    return 0
}

main() {
    println(wide())
    println(f64v())
    println(concat())
    println(two_args())
    println(nested_block())
    println(captured())
    println(nested_call())
    println(overload_capture())
    println(shadow())
}
