// Rune → 整数转换链回归（w55a）
// cjc 仅允许 Rune → UInt32 显式转换（Rune 不是数值类型，不能直接 Int32(r)），
// 再由 UInt32 转出其它整型；本示例覆盖字面量与变量形态，要求与 cjc 字节一致。
//
// 说明：cjwasm 中 Rune 以 i32 存放码点。修复前 `UInt32(r'f')` 的结果类型仍被
// 当作 Rune，println 会打印字符 'f'；链式 `UInt8(UInt32(r'f'))` 则落入未知构造
// 返回 0。修复后均应打印码点数值。

func runeOf(): Rune {
    return r'f'
}

main() {
    // 字面量链
    println(UInt32(r'f'))            // 102
    println(UInt8(UInt32(r'f')))     // 102
    println(UInt8(UInt32(r'Z')))     // 90
    println(UInt16(UInt32(r'A')))    // 65
    println(UInt64(UInt32(r'a')))    // 97
    println(Int64(UInt32(r'a')))     // 97

    // 变量形态
    let ch: Rune = r'f'
    println(UInt32(ch))              // 102
    println(UInt8(UInt32(ch)))       // 102
    println(UInt32(runeOf()))        // 102

    // 码点运算（经 UInt32）
    let base: UInt32 = UInt32(r'a')
    println(base + UInt32(1))        // 98
    println(UInt8(UInt32(ch)) + 1)   // 103

    let sum: Int64 = Int64(UInt32(r'a')) + Int64(UInt32(r'b')) + Int64(UInt32(r'c'))
    println(sum)                     // 294
    // 预期输出: 294
    return 0
}
