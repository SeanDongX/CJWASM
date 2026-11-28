// 预期输出: 0
// w59a: --checked 运行时助手异常化 —— 溢出 / 越界 / 除零 / 移位 / 幂 均以
// 可捕获异常抛出（cjc 语义），并验证 finally 与 catch 顺序。
// 默认编译模式为 checked（对齐 cjc）：下述 try/catch 均能捕获对应运行期异常。
func big(): Int64 { return 9223372036854775807 }
func zero(): Int64 { return 0 }
func shift64(): Int64 { return 64 }
func powexp(): UInt64 { return 64 }
func idx(): Int64 { return 10 }

main(): Int64 {
    try {
        let a = big()
        let x = a + 1
        println("add-no ${x}")
    } catch (e: Exception) {
        println("overflow:${e.message}")
    }
    try {
        let arr = [1, 2, 3]
        let i = idx()
        println("oob-no ${arr[i]}")
    } catch (e: Exception) {
        println("oob-caught")
    }
    try {
        let q = 5 / zero()
        println("div-no ${q}")
    } catch (e: Exception) {
        println("div:${e.message}")
    }
    try {
        let s = 1 << shift64()
        println("sh-no ${s}")
    } catch (e: Exception) {
        println("shift:${e.message}")
    }
    try {
        let p = 2 ** powexp()
        println("pow-no ${p}")
    } catch (e: Exception) {
        println("pow:${e.message}")
    }
    try {
        let a = big()
        let x = a + 1
        println("unreachable ${x}")
    } catch (e: Exception) {
        println("fin-catch:${e.message}")
    } finally {
        println("finally-ran")
    }
    println("done")
    return 0
}
