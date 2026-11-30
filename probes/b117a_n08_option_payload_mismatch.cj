// b117a_n08: Option<Int64> == Some(String)（载荷类型不符）
main() {
    let o: Option<Int64> = Some(3)
    println(o == Some("x"))
}
// 预期输出: 编译失败（cjc 1.0.5 同拒）
