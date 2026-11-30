// b117a_n02: println(Err(...)) —— cjc 1.0.5 无内建 Result/Err
main() {
    println(Err("boom"))
}
// 预期输出: 编译失败（cjc 1.0.5 同拒）
