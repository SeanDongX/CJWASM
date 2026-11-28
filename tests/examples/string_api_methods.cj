// 回归测试 (w54b)：String API 与迭代/插值
// 覆盖：split（空串/空分隔符/连续分隔符边界）、区间切片（含端）、trimAscii、
// padStart/padEnd（padding: 命名参数）、toAsciiLower/Upper（多字节保持）、
// count（非重叠/空子串）、compare（Ordering.LT/EQ/GT）、lines（CRLF/末尾空行）、
// for-in 逐字节 UInt8、Rune 按字符插值、Array 插值 "[1, 2]"（含嵌套/空数组）。
// cjc 1.0.5 可直接编译运行，输出与 main 返回值应与 cjwasm 一致。
main(): Int64 {
    let s = "Hello,World,Foo"
    let p = s.split(",")
    println("${p.size}:${p[0]}:${p[2]}")
    println("[${s[0..5]}][${s[2..=4]}][${"héllo"[0..3]}]")
    println("[${"  hi  ".trimAscii()}][${"é x".trimAscii()}]")
    println("[${"5".padStart(3, padding: "0")}][${"5".padEnd(3, padding: "0")}][${"é".padStart(3, padding: "0")}]")
    println("${"AbC".toAsciiLower()}:${"AbC".toAsciiUpper()}:${"éÉ".toAsciiUpper()}")
    println("${"banana".count("na")}:${"aaa".count("aa")}:${"abc".count("")}")
    println("${"abc".compare("abd")}:${"abc".compare("abc")}:${"abd".compare("abc")}")
    let t = "a\nb\r\nc"
    var n = 0
    for (line in t.lines()) {
        n++
        println("<${line}>")
    }
    var sum = 0
    for (ch in "abc") { sum += Int64(ch) }
    println("${sum}")
    println("${'x'}|${[1, 2, 3]}|${[[1], [2]]}")
    let empty: Array<Int64> = []
    println("${empty}")
    println("${s.split("").size}:${"".split(",").size}:${"a,,b,".split(",").size}")
    // 汇总校验和（覆盖以上各结果）
    var ord = 0
    if ("abc".compare("abd") == Ordering.LT) { ord = 1 }
    return p.size * 100000
        + Int64(p[0].size) * 10000
        + Int64(p[2].size) * 1000
        + Int64(s[0..5].size) * 100
        + Int64("  hi  ".trimAscii().size) * 10
        + "banana".count("na") * 1000
        + n * 100
        + sum * 10
        + ord
    // 预期输出: 358761
}
