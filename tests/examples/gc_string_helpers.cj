// GC String 助手顺序验证：contains / startsWith / endsWith。
// --gc 下这三个助手走 wasm array i8 运行时助手；此例确保三者的
// 名称→函数索引映射与代码发射顺序一致（含正反例）。
// 预期输出: 63
main(): Int64 {
    let s = "xxabyy"
    var r = 0
    // contains 正例 / 反例
    if (s.contains("ab")) {
        r = r + 1
    }
    if (!s.contains("zz")) {
        r = r + 2
    }
    // startsWith 正例 / 反例
    if (s.startsWith("xxa")) {
        r = r + 4
    }
    if (!s.startsWith("byy")) {
        r = r + 8
    }
    // endsWith 正例 / 反例
    if (s.endsWith("byy")) {
        r = r + 16
    }
    if (!s.endsWith("xxa")) {
        r = r + 32
    }
    return r
}
