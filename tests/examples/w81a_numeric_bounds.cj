// w81a 回归：数值边界与溢出（batch-81）。
// 覆盖：Float64.±Inf 串化、String(Rune)、UInt32 显示/零扩展、Float64→整数
// 越界/NaN 的可捕获 OverflowException、INT64_MIN 字面量、INT64_MIN/-1 的
// ArithmeticException、以及 std.overflow 的 checked 运算返回真实 Option。
import std.overflow.*

func f2i(x: Float64): String {
    try {
        return Int64(x).toString()
    } catch (e: ArithmeticException) {
        return "overflow"
    }
}

func f2u(x: Float64): String {
    try {
        return UInt64(x).toString()
    } catch (e: ArithmeticException) {
        return "overflow"
    }
}

func divv(a: Int64, b: Int64): Int64 {
    return a / b
}

main() {
    println("inf=${Float64.Inf} neg=${-Float64.Inf} nan=${Float64.NaN}")
    let r = Rune(UInt32(r'a') + 1)
    println("rune=${String(r)}")
    let u: UInt32 = 4294967295
    println("u32=${u} widen=${Int64(u)}")
    println("trunc=${Int64(3.99)} ${Int64(0.0 - 3.99)}")
    println("f2i=${f2i(Float64.NaN)} ${f2i(Float64.Inf)} ${f2u(0.0 - 1.0)}")
    let minLit: Int64 = -9223372036854775808
    println("minlit=${minLit}")
    let mn: Int64 = 0 - 9223372036854775807 - 1
    var dq = "no"
    try {
        dq = divv(mn, 0 - 1).toString()
    } catch (e: ArithmeticException) {
        dq = "arith"
    }
    println("div=${dq}")
    let a: Int64 = 5
    println("chk=${a.checkedAdd(7).getOrThrow()} ${a.checkedMul(7).getOrThrow()} ${a.checkedPow(3).getOrThrow()}")
    let big: Int64 = 9223372036854775807
    println("ovf=${big.checkedAdd(1).isNone()}")
    println(big.checkedSub(1).getOrThrow())
}
// 预期输出: 9223372036854775806
