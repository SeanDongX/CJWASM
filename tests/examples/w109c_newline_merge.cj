// w109c：换行合并判定——换行后的前导 `-` 属新语句（一元取负，不并入上一 let 初始化式）；
// 而 `+` 及 `is` 等无一元前缀形式的记号换行后仍是表达式延续（cjc 1.0.5 实测口径）。
main(): Int64 {
    var acc: Int64 = 0

    let a = 1
    + 2                     // `+` 无前缀形式 → 延续，a = 3
    if (a == 3) {
        acc = acc + 1
    }

    let b = 10
    - 4                     // `-` 可作一元前缀 → 新语句，b 保持 10
    if (b == 10) {
        acc = acc + 10
    }

    let c = true
    is Bool                 // `is` 不能起始语句 → 延续，c = true
    if (c) {
        acc = acc + 100
    }

    return acc  // 预期输出: 111
}
