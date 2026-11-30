// b117a_n03: print(Ok(...)) —— print 族同样拒收 Result
main() {
    print(Ok(1))
}
// 预期输出: 编译失败（cjc 1.0.5 同拒）
