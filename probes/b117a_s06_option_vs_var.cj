// b117a_s06: Option 变量与裸变量比较（非字面量）+ Option<String> 内容比较
main() {
    let o: Option<Int64> = Some(7)
    let x: Int64 = 7
    let y: Int64 = 8
    println(o == x)
    println(o != x)
    println(o == y)
    let s: Option<String> = Some("abc" + "def")
    let t: String = "abcdef"
    println(s == t)
    println(s != t)
    let b: Option<Bool> = Some(false)
    let flag: Bool = false
    println(b == flag)
}
// 预期输出: true
