// w130b: 函数类型实参仅匹配单个重载时合法（10.1.2.1 重载决议，新歧义检查不误报）
open class Base {}
open class Sub <: Base {}

func apply(f: (Sub) -> Int64): Int64 { f(Sub()) }

func pick(x: Base): Int64 { 7 }
func pick(x: String): Int64 { 9 }

main() {
    println(apply(pick))
}
// 预期输出: 7
