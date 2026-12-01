// w123c：String split removeEmpty / padStart 整份 padding / String.join / 切片步长 1 深水回归
main() {
    let parts = "a,,b,,c".split(",", removeEmpty: true)
    println(parts.size)
    println(String.join(parts, delimiter: "-"))
    println("h".padStart(5, padding: "ab"))
    println("x".padStart(3))
    let a = [10, 20, 30, 40, 50, 60]
    println(a[1..4:1].size)
    println(a[0..=2:1][2])
}
// 预期输出: 30
