// w120a：括号 λ 立即调用 / 接口默认下标 getter / @Derive[ToString] enum / UInt64 范围内转换
import std.deriving.*

interface Indexed {
    operator func [](i: Int64): Int64 { return i + 100 }
}
class Box <: Indexed {}

@Derive[ToString]
enum Color { Red | Blue }

main() {
    let y = ({ => 42 })()
    let b = Box()
    let u: UInt64 = 7
    let i: Int64 = Int64(u)
    let es = Color.Red.toString()
    println(y + b[1] + i + es.size)
}
// 预期输出: 159
