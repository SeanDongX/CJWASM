// w122c：Int32/UInt32/窄整型与无后缀字面量的混合算术保持原生位宽（不再提升到 Int64）
main() {
    let a: Int32 = 100
    println(a + 1)
    println(a - 200)
    println(a * 3)
    let b: UInt32 = 4000000000
    println(b - 1)
    println(b + 100)
    let c: Int16 = 1000
    println(c + 1)
    let d: UInt8 = 200
    println(d + 55)
    let e: Int64 = 9223372036854775806
    println(e + 1)
}
// 预期输出: 9223372036854775807
