// 预期输出: 0
// w61a: 类型化异常子类 catch 匹配（OverflowException / IndexOutOfBoundsException /
// ArithmeticException）+ 窄整数 checked 语义（+ - * 溢出与窄化转换范围检查）。
func mkI8(v: Int64): Int8 { return Int8(v) }
func add8(a: Int8, b: Int8): Int8 { return a + b }
func addU8(a: UInt8, b: UInt8): UInt8 { return a + b }
func subI16(a: Int16, b: Int16): Int16 { return a - b }
func idx(): Int64 { return 5 }
func zero(): Int64 { return 0 }

main(): Int64 {
    try {
        let x = add8(Int8(127), Int8(1))
        println(x)
    } catch (e: OverflowException) {
        println("add:${e.message}")
    }
    try {
        let x = mkI8(200)
        println(x)
    } catch (e: OverflowException) {
        println("cast:${e.message}")
    }
    try {
        let x = addU8(UInt8(255), UInt8(1))
        println(x)
    } catch (e: OverflowException) {
        println("uadd:${e.message}")
    }
    try {
        let x = subI16(Int16(-32768), Int16(1))
        println(x)
    } catch (e: OverflowException) {
        println("isub:${e.message}")
    }
    try {
        let xs = [1, 2, 3]
        println(xs[idx()])
    } catch (e: IndexOutOfBoundsException) {
        println("oob:${e.message}")
    }
    try {
        let q = 5 / zero()
        println(q)
    } catch (e: ArithmeticException) {
        println("div:${e.message}")
    }
    try {
        throw Exception("inner")
    } catch (e: OverflowException) {
        println("wrong")
    } catch (e: Exception) {
        println("base:${e.message}")
    }
    println("done")
    return 0
}
