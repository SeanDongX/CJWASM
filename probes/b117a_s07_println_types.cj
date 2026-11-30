// b117a_s07: println/print 对 Option/Array/String/数值/Bool/Rune 仍接受（不得误拒）
main() {
    let o: Option<Int64> = Some(6)
    println(o)
    let a = [1, 2, 3]
    println(a)
    println("str")
    println(42)
    println(true)
    println(1.5)
    println(r'Z')
    print("tail\n")
}
// 预期输出: tail
