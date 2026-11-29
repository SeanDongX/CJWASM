// w98b: 包内无修饰成员（默认 internal）在同包内可见，跨包可见性校验不误伤
struct S {
    func get(): Int64 { 42 }
}

main() {
    let s = S()
    println(s.get())
}
// 预期输出: 42
