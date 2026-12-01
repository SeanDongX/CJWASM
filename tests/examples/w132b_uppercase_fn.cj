// w132b: 大写首字母的顶层函数以标量类型返回（parser 记为 ConstructorCall）。
// 修复前 CHIR 类型推断一律回落 Struct(name)（i32 引用），与函数实际返回
// （Int64/String/Bool）失配，生成非法 wasm（i32.store 收到 i64）。
// 本示例同时回归类构造调用仍按 Struct 布局工作。
class Point {
    var x: Int64
    init(x: Int64) { this.x = x }
}

func Twice(v: Int64): Int64 { v * 2 }
func Label(v: Int64): String { "v=${v}" }
func Invert(b: Bool): Bool { !b }

main() {
    println(Twice(21))
    println(Label(5))
    println(Invert(false))
    let p = Point(7)
    println(p.x)
}
// 预期输出: 7
