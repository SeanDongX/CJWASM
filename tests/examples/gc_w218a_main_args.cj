// w218a: GC 模式下带参数主函数 main(args: Array<String>) 的入口包装——
// 包装函数须以空 GC argv 数组调用 main（普通模式的线性数组布局在 GC 模式下
// 类型不匹配）。系统测试以 WASI 直接运行（_start 包装）核对；--gc 与默认
// 路径输出必须一致。
// 预期输出：0
main(args: Array<String>) {
    println(args.size)
}
