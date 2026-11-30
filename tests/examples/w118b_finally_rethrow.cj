// w118b：catch 体内重新抛出异常时，finally 必须先于外层 catch 执行
func run() {
    try {
        throw Exception("a")
    } catch (e: Exception) {
        println("catch")
        throw Exception("b")
    } finally {
        println("finally")
    }
}

main() {
    try {
        run()
    } catch (e: Exception) {
        println("outer:${e.message}")
    }
}
// 预期输出: outer:b
