// w128c：std.convert 整数 parse/tryParse 的 radix 语义、窄类型范围校验与 UInt64 全范围
import std.convert.*
main() {
    println(Int64.parse("1f", radix: 16))
    println(Int64.parse("z", radix: 36))
    println(Int64.parse("-ff", radix: 16))
    println(Int64.parse("0x1f"))
    println(UInt64.parse("ffffffffffffffff", radix: 16))
    println(Int64.tryParse("12", radix: 2))
    try {
        println(Int8.parse("80", radix: 16))
    } catch (e: Exception) {
        println("iae: ${e.message}")
    }
    try {
        println(Int64.parse("9223372036854775808"))
    } catch (e: Exception) {
        println("ovf: ${e.message}")
    }
    println("ok")
}
// 预期输出: ok
