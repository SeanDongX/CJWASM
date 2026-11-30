// b117a_s03: 嵌套 Option 隐式包裹（多 layer Some）+ ?? 交互
main() {
    let oo: Option<Option<Int64>> = Some(Some(3))
    let no: Option<Option<Int64>> = Some(None)
    let nn: Option<Option<Int64>> = None
    println(oo == 3)
    println(oo == Some(3))
    println(oo == Some(Some(3)))
    println(oo == 4)
    println(no == None)
    println(no == Some(3))
    println(nn == None)
    let o: Option<Int64> = Some(3)
    println((o ?? 0) == 3)
    println((o ?? 0) != 3)
}
// 预期输出: false
