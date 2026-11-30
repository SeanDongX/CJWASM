// b117a_s01: Option<Int64> == 裸 Int64（== / != 双向唯一合法方向 + None/Some 混合）
main() {
    let o: Option<Int64> = Some(3)
    let n: Option<Int64> = None
    println(o == 3)
    println(o != 3)
    println(o == 4)
    println(o != 4)
    println(n == 3)
    println(n != 3)
    println(o == Some(3))
    println(o == Some(4))
    println(n == None)
    println(o == None)
    println(n != None)
    println(o != None)
}
// 预期输出: true
