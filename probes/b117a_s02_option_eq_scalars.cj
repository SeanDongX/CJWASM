// b117a_s02: Option<String>/Option<Bool>/Option<Rune>/Option<Float64> == 裸值
main() {
    let s: Option<String> = Some("hi")
    println(s == "hi")
    println(s != "hi")
    println(s == "no")
    let b: Option<Bool> = Some(true)
    println(b == true)
    println(b != true)
    println(b == false)
    let r: Option<Rune> = Some(r'x')
    println(r == r'x')
    println(r != r'x')
    let f: Option<Float64> = Some(1.5)
    println(f == 1.5)
    println(f != 1.5)
}
// 预期输出: false
