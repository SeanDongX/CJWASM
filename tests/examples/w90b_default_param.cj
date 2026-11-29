// w90b: 默认参数表达式在调用点按已绑定前序形参求值（命名实参路径同样正确）
func f(a: Int64, b!: Int64 = a + 1): Int64 {
    return a + b
}
func g(s: String, t!: String = s + "!"): String {
    return t
}
func h(a: Int64, b!: Int64 = a + 1, c!: Int64 = b + 1): Int64 {
    return c
}
main() {
    println(f(10))
    println(f(10, b: 20))
    println(g("hi"))
    println(h(10))
    println(h(10, b: 5))
}
// 预期输出: 6
