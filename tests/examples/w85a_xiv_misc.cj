// w85a: 探底 XIV 余项回归 — Array<UInt8> 元素赋值、UInt32 构造表达式显示、std.math round
import std.math.*

main() {
    // D14: Array<UInt8> 元素按 1/4 字节槽写不得清零相邻字节 / 丢写
    let bytes: Array<UInt8> = [10, 20, 30, 40]
    bytes[0] = 99
    for (b in bytes) { print("${b} ") }
    println("")
    bytes[2] = 200
    for (b in bytes) { print("${b} ") }
    println("")
    let buf: Array<UInt8> = [1, 2, 3, 4, 5, 6, 7, 8]
    buf[7] = 255
    buf[3] = 111
    for (b in buf) { print("${b} ") }
    println("")
    // 经 String.fromUtf8 往返
    let text: Array<UInt8> = [65, 66, 67]
    text[1] = 90
    println(String.fromUtf8(text))

    // D7: UInt32 构造表达式直接显示须按无符号（此前打印 -1）
    println(UInt32(4294967295))
    println("${UInt32(4294967295)}")
    println("${UInt32(3000000000)}")
    let u: UInt32 = 4294967295
    println("${u}")

    // D11: std.math round（银行家舍入，half-to-even）
    let y: Float64 = 2.7
    println("round=${Int64(round(y))}")
    println("roundHalf=${Int64(round(2.5))},${Int64(round(-2.5))}")
    // 末行固定为 0 供 system_test 比对（round(2.7)=3 → 3-3=0）
    println(Int64(round(y)) - 3)
}
// 预期输出: 0
