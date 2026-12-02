// w142c 回归示例：std.convert 数值解析（Float 特殊串/十六进制/-0/前导 +）
// 与有符号除法 INT_MIN/-1 的 try 体饱和 / try 外异常语义。
import std.convert.*
import std.collection.*

func parseOr(s: String) {
    try { println("F[${s}]=${Float64.parse(s)}") } catch (e: Exception) { println("F[${s}] E=${e.message}") }
}

func divInTry(a: Int64, b: Int64) {
    try {
        let c = a / b
        println("try ${c}")
    } catch (e: Exception) {
        println("try E=${e.message}")
    }
}

func divCallee(a: Int64, b: Int64): Int64 { a / b }

@OverflowWrapping
func divWrap(a: Int64, b: Int64): Int64 { a / b }

@OverflowSaturating
func divSat(a: Int64, b: Int64): Int64 { a / b }

func getMin(): Int64 {
    let a = ArrayList<Int64>()
    a.add(Int64.Min)
    return a[0]
}

main() {
    // 十进制 / 特殊串 / 十六进制浮点
    parseOr("3.14")
    parseOr("1e-2")
    parseOr(".5")
    parseOr("5.")
    parseOr("inf")
    parseOr("-Infinity")
    parseOr("nan")
    parseOr("  inf")
    parseOr("inf ")
    parseOr("0x1p3")
    parseOr("0x1.8p1")
    parseOr("0x.8")
    parseOr("0X1P-2")
    parseOr("0x1p3 ")

    // 前导 +、符号串、-0 符号位
    println(Float64.parse("+45"))
    println(Float64.parse("+0x1p3"))
    println(Float64.parse("+"))
    println(1.0 / Float64.parse("-"))
    println(Float64.parse("-0.0").toString())
    println(1.0 / Float64.parse("-0.0"))

    // 整数 parse：前缀 / radix / 非法
    println(Int64.parse("0x1F"))
    println(Int64.parse("0b101"))
    println(Int64.parse("zz", radix: 36))
    println(UInt64.parse("18446744073709551615"))
    try { println(Int64.parse("9223372036854775808")) } catch (e: Exception) { println("I E=${e.message}") }
    println(Int64.tryParse("abc"))
    println(Float64.tryParse("inf"))

    // 有符号除法边界：try 体内饱和 / 调用方 try 内调用函数仍抛
    let m = getMin()
    let n = Int64.parse("-1")
    divInTry(m, n)
    try { println(divCallee(m, n)) } catch (e: Exception) { println("caught ${e.message}") }
    println(divWrap(m, n))
    println(divSat(m, n))
    try { println(m % n) } catch (e: Exception) { println("mod E=${e.message}") }
    try { println(Int64.parse("1") / Int64.parse("0")) } catch (e: Exception) { println("zero E=${e.message}") }
}
