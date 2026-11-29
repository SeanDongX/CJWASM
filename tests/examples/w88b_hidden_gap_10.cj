// w88b: 无标注局部函数返回类型推断（return 局部变量 / 末尾表达式）
main() {
    func local(x: Bool) {
        var z = 1
        if (x) { z++ }
        return z
    }
    println(local(true))
    func twice(a: Int64) { a * 2 }
    println(twice(4))
}
// 预期输出: 8
