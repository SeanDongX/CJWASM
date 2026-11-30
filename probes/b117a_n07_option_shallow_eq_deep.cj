// b117a_n07: Option<Int64> == Option<Option<Int64>>（左侧更浅，cjc 拒收）
main() {
    let o: Option<Int64> = Some(3)
    let oo: Option<Option<Int64>> = Some(Some(3))
    println(o == oo)
}
// 预期输出: 编译失败（cjc 1.0.5 同拒）
