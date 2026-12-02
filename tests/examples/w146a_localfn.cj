// w146a 回归示例：局部函数重载 / 默认参数 / 泛型（Int64 形态）
// 覆盖 w145c 遗留的三类运行期 trap：
//   1) 同块内不同 arity（或不同形参类型）的同名局部函数重载；
//   2) 局部函数默认参数（含默认值引用前序形参、命名实参乱序）；
//   3) 局部泛型函数 id<T> 的 Int64 实例（显式 + 隐式类型实参）。

func overload(): Int64 {
    func pick(x: Int64): Int64 { return x * 10 }
    func pick(x: Int64, y: Int64): Int64 { return x + y }
    func pick(x: Int64, y: Int64, z: Int64): Int64 { return x * 100 + y * 10 + z }
    func byType(x: Int64): Int64 { return x }
    func byType(x: String): Int64 { return x.size }
    let s: String = "abcd"
    return pick(4) + pick(1, 2) + pick(1, 2, 3) + byType(7) + byType(s)
}

func defaults(): Int64 {
    func add(a: Int64, b!: Int64 = a * 2): Int64 { return a + b }
    func named(a!: Int64, b!: Int64 = 100): Int64 { return a + b }
    return add(5) + add(2, b: 3) + named(b: 3, a: 2) + named(a: 7)
}

func generic(): Int64 {
    func id<T>(x: T): T { return x }
    return id<Int64>(7) + id(3)
}

main() {
    println(overload())
    println(defaults())
    println(generic())
    // 预期输出: 319
    println(overload() + defaults() + generic())
}
