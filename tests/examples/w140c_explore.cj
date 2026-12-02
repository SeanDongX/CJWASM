// w140c 回归示例：String trim 家族（trimAscii / trimStart / trimEnd / trimAsciiStart /
// trimAsciiEnd，含 Array<Rune> / String 字符集重载）与 removePrefix / removeSuffix、
// Rune 数组互转。cjc 1.0.5 与修复后 cjwasm 的 stdout 逐字节一致。
main() {
    // trimAscii：ASCII 空白集合 {space, \t, \n, \v, \f, \r}
    let s1 = " \t\n abc \r\n "
    println("[${s1.trimAscii()}] ${s1.trimAscii().size}")
    println("${s1.trimAsciiStart().size} ${s1.trimAsciiEnd().size}")

    // 控制字符（0x00、0x1F、0x7F）不是空白
    let s2 = "\u{0}\u{1f} x \u{7f}"
    println(s2.trimAscii().size)

    // 无参 trimStart / trimEnd：cjc 1.0.5 实测为恒等（默认空 Rune 集）
    println("  x  ".trimStart().size)
    println("  x  ".trimEnd().size)

    // Array<Rune> 字符集重载
    println("aababc".trimStart([r'a']))
    println("abcxx".trimEnd([r'x']))
    println("xyxabcxy".trimStart([r'x', r'y']))
    println("日本語abc".trimStart([r'日', r'本']))

    // String 字符集重载（按其中的 Rune 构成集合）
    println("aababc".trimStart("ab"))
    println("xyxabcxy".trimEnd("xy"))
    println("abc".trimStart(""))
    println("  x  ".trimStart(" ").size)

    // removePrefix / removeSuffix（未匹配返回原串；多字节按字节偏移截取）
    println("abc".removePrefix("ab"))
    println("abc".removeSuffix("bc"))
    println("abc".removePrefix("x"))
    println("éabc".removePrefix("é"))
    println("日本語abc".removeSuffix("abc"))

    // 局部变量（类型推断返回 String）
    let t = "  hi  ".trimAsciiStart()
    println(t.size)
    println(t)

    // Rune 数组互转
    let a = "héllo日本".toRuneArray()
    println(a.size)
    println(String(a))
}
