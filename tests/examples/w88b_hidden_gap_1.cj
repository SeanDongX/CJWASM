// w88b: 局部函数对捕获的外层可变变量赋值（赋值左值也须参与捕获分析）
main() {
    var p = 0
    func foo(a: Int64, b: Int64) { p = a + b }
    foo(1, 2)
    println(p)
}
// 预期输出: 3
