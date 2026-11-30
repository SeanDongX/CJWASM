// b117a_n04: 裸 Int64 == Some(Int64) —— 接收者须为 Option
main() {
    println(3 == Some(3))
}
// 预期输出: 编译失败（cjc 1.0.5 同拒）
