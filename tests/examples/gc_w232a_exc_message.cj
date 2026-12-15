// w232a: GC 模式下的异常类型名/消息文本化（成员 message 与 toString）。
// checked 算术助手抛 OverflowException 时把类型名/消息写入 __exc_name/__exc_msg
// 线性串全局；GC 模式字面量数据段为被动段（内存中未初始化），这些全局读到空串，
// 未捕获异常打印出 "OverflowException: add" 这一行为空。修复：checked 助手在
// --gc 下用字面量的 GC 串全局经 __gc_str_to_linear 物化线性副本再写全局。
// 说明：未捕获打印本身走 stderr 且进程非零退出，系统测试只能比较返回值；
// 此处用 try/catch 校验同一套类型名/消息文本（message 与实例 toString），
// 未捕获全局路径由差分随机程序与 GC 探针长期覆盖。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：3
main(): Int64 {
    var r = 0
    try {
        let a: Int64 = 9223372036854775807
        let b: Int64 = 2
        let c = a + (b - 1)
        println(c * b)
    } catch (e: OverflowException) {
        if (e.message == "add") { r = r + 1 }
        if ("${e}" == "OverflowException: add") { r = r + 2 }
    }
    return r
}
