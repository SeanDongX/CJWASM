// b117a_s04: as 表达式（Option<T> 语义）与 == 优先级交互（4.28 a26）
main() {
    let s = Option<String>.Some("hi")
    println("hi" as String == s)
    println(("hi" as String) == s)
    println(s == "hi" as String)
    println(s == ("hi" as String))
    println("no" as String == s)
    println(s != "no" as String)
}
// 预期输出: true
