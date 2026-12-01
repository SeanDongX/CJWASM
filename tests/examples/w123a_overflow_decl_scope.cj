// w123a：溢出策略按声明粒度生效——同文件中 @OverflowSaturating 函数饱和、
// @OverflowWrapping 函数回绕、未标注函数运行期抛 OverflowException。
@OverflowSaturating
func sat(): Int64 {
    let a: Int64 = Int64.Min
    return a / -1
}
@OverflowWrapping
func wrap(): Int64 {
    let a: Int64 = Int64.Min
    return a / -1
}
func plain(): Int64 {
    let a: Int64 = Int64.Min
    return a / -1
}
main() {
    println(sat())
    println(wrap())
    try { println(plain()) } catch (e: OverflowException) { println("caught") }
}
// 预期输出: caught
