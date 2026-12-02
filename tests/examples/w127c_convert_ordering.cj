// w127c：std.convert parse/tryParse/toString(radix:) + 内建 Ordering 裸变体 + struct static 自身初始化
import std.convert.*
struct Vec2 {
    let x: Int64
    let y: Int64
    static let origin = Vec2(0, 0)
    public init(x: Int64, y: Int64) { this.x = x; this.y = y }
}
main() {
    println(Int64.parse("0x2A"))
    println(255.toString(radix: 16))
    println(Int64.tryParse("bad"))
    let t = Int64.tryParse("7")
    println("${t}")
    println(Vec2.origin.x + Vec2.origin.y)
    let o = 5.compare(3)
    match (o) {
        case LT => println("lt")
        case EQ => println("eq")
        case GT => println("gt")
    }
}
// 预期输出: gt
