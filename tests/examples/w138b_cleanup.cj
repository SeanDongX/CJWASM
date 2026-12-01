// batch-138 w138b 回归示例：
// 1) 二元操作数抛出时首异常即停（e.message 保留，右操作数不求值）；
// 2) 合法构造重载（不同参数类型 + 带默认值形参的委派）仍可编译并按类型选择；
// 3) parser 预扫描跳过 quote 模板内的类名（同名函数调用不被误判为构造调用）。
import std.ast.*

class PErr <: Exception {
    init(msg: String) { super(msg) }
}

func boom(): Int64 { throw PErr("pay") }
func boom2(): Int64 { throw PErr("two") }
func one(): Int64 { 1 }

struct Box2 {
    let a: Int64
    let b: Int64
    init(x: Int64) { this(x, 0) }
    init(x: Int64, y: Int64) { a = x
        b = y }
}

struct Shape2 {
    let v: Int64
    init(x: Int64) { v = x }
    init(s: String, n!: Int64 = 0) { v = s.size + n }
}

func tri(x: Int64): Int64 { x * 3 }

main() {
    try {
        let x = boom() - boom2()
        println(x)
    } catch (e: PErr) {
        println("exc=" + e.message)
    }
    try {
        let y = boom() + 10 / (one() - 1)
        println(y)
    } catch (e: PErr) {
        println("exc2=" + e.message)
    }
    let b = Box2(7, 5)
    println("box=" + b.a.toString() + "," + b.b.toString())
    let s = Shape2("abcd")
    println("shape=" + s.v.toString())
    let t: Tokens = quote (class tri { })
    println("q=" + tri(2).toString())
    let t2: Tokens = quote(class tri { })
    println("q2=" + tri(3).toString())
}
