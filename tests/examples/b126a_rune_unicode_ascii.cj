// b126a：std.unicode Rune 扩展方法 ASCII 子集（isLetter/isAsciiNumber/toUpperCase/toLowerCase 等）。
import std.unicode.*
main() {
    let text = "AbZ09!"
    var letters = 0
    var digits = 0
    for (c in text.runes()) {
        if (c.isLetter()) {
            letters++
        }
        if (c.isAsciiNumber()) {
            digits++
        }
        println("${c}:${c.isAsciiLetter()}:${c.toUpperCase()}:${c.toLowerCase()}")
    }
    println(letters)
    println(digits)
    println(Rune(65).isAsciiUpperCase())
    println(Rune(32).isAsciiWhiteSpace())
}
// 预期输出: true
