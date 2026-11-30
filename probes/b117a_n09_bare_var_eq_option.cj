// b117a_n09: 裸 Int64 变量 == Option<Int64>
main() {
    let o: Option<Int64> = Some(3)
    let x: Int64 = 3
    println(x == o)
}
// 预期输出: 编译失败（cjc 1.0.5 同拒）
