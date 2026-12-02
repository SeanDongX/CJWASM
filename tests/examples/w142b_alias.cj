// w142b: 扩展别名申报面收紧 + 绑定残余回归
//
// 覆盖：
// - Array.size / Array.iterator().count() 合法；Array.count() 已按 cjc 收紧拒收
//   （本示例不调用）。
// - trimStart 的合法实参组合：0 参恒等、单个 String（字符集）、多个 Rune 变长、
//   单个 Array<Rune>；两个 String / Array+Rune 等混排按 cjc 拒收。
// - String.lines() for-in 迭代（cjc 返回 Iterator<String>，cjwasm 申报为
//   Array<String>，B 类差异保留；探针 b142b_p09/p10 记录）。
// - String.runes() 为 cjc 真实成员（Iterator<Rune>，cjwasm 申报为 Array<Rune>，
//   返回类型差异见探针 b142b_p09，本示例不取 size/count 以免受该差异影响）。
// - 保留的本地扩展：isBlank()/toInt64()/trim()（cjc 1.0.5 无，C 类申报）。
// - 无标注算术绑定：同型 UInt8/Float32 二元式结果类型登记，传对应形参合法。
// - 命名实参：`h!` 命名形参按类型核验（Float64 变量传 Float32 已收紧拒收）。
func takeF32(h: Float32): Float32 {
    return h
}

func takeU8(n: UInt8): UInt8 {
    return n
}

func takeNamed(h!: Float32): Float32 {
    return h
}

main(): Int64 {
    var ck: Int64 = 0

    // Array 合法成员面。
    let a = [10, 20, 30]
    ck += a.size
    ck += a.iterator().count()

    // trimStart 合法实参组合。
    ck += "abc".trimStart().size
    ck += "abc".trimStart("ab").size
    ck += "abc".trimStart(r'a', r'b').size
    ck += "abc".trimStart([r'a', r'b']).size

    // lines() for-in。
    for (line in "x\ny".lines()) {
        ck += line.size
    }

    // 保留的本地扩展（C 类申报）。
    if ("  ".isBlank()) {
        ck += 1
    }
    if ("42".toInt64() == 42) {
        ck += 1
    }
    ck += " x ".trim().size

    // 同型算术绑定 + 形参类型匹配。
    let u = 1u8 + 2u8
    ck += Int64(takeU8(u))
    let f = 1.5f32 + 0.5f32
    if (takeF32(f) == 2.0f32) {
        ck += 1
    }

    // 命名实参类型匹配。
    if (takeNamed(h: 3.5f32) == 3.5f32) {
        ck += 1
    }

    println("check=${ck}")
    return ck
}

// 预期输出: 22
