class Box<T> {
    var v: T
    init(v: T) { this.v = v }
    func get(): T { return v }
}

func inc(x: Int64): Int64 { return x + 1 }
func callIt(f: (Int64) -> Int64, v: Int64): Int64 { return f(v) }
func wrap<T>(x: T): Box<T> { return Box<T>(x) }
func twice<T>(f: (T) -> T, x: T): T { return f(f(x)) }

main(): Int64 {
    // D4：一等函数值（作实参 / 赋给变量后调用）
    println(callIt(inc, 41))
    let g = inc
    println(g(10))
    // D7：泛型 String / 嵌套泛型实例化
    println(wrap<Int64>(7).get())
    println(wrap<String>("hi").get())
    println(wrap<Box<Int64>>(Box<Int64>(9)).get().get())
    println(twice<Int64>(inc, 10))
    // D2：String.runes() 逐 Rune 迭代
    var n = 0
    for (c in "aé中".runes()) {
        n = n + 1
        println(c)
    }
    println(n)
    return 0  // 预期输出: 0
}
