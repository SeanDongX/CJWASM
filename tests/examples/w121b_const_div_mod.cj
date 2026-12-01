// w121b：常量除法/取模的边界（非溢出形态）编译期折叠，stdout 与 cjc 1.0.5 一致
main() {
    let a: Int64 = -9223372036854775808
    let b: Int64 = -2
    println(a / b)
    println(a % b)
    let c: Int64 = 0
    println(c / -1)
    println(9223372036854775807 / 3)
}
// 预期输出: 3074457345618258602
