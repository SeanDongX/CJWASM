// w62a 回归：无显式 init 的类字段初始化器（D3/D3b）、静态字段非字面量
// 初始化器（D5）、顶层 const/let 非字面量初始化器（D6）、Float64.NaN（D9）。
// cjc 可编译，stdout 与 cjwasm 应字节一致。

class E {
    var x: Int64 = 42
    var s: String = "hi"
    var b: Bool = true
}

class A {
    static var x: Int64 = initX()
    static func initX(): Int64 { println("A.initX"); return 5 }
    static init() { println("A.static-init"); x = x + 100 }
}

class B {
    static var y: Int64 = A.x + 1
    static init() { println("B.static-init") }
}

const BIG = 1 + 2 * 3
const NEG = 10 - 20
let g1 = 5
let g2 = g1 * 2
let g3 = g2 + g1
let gs = "hi" + "!"
let gf = 1.5 * 2.0

func useGlobal(): Int64 { return g3 }

main(): Int64 {
    // D3/D3b：无 init 类的字段初始化器 + 字段复合赋值
    let e = E()
    println(e.x)
    println(e.s)
    println(e.b)
    e.x += 5
    println(e.x)

    // D5：静态字段初始化器调用静态方法，且跨类按声明序执行
    println("main-start")
    println(A.x)
    println(B.y)

    // D6：顶层非常量初始化器按声明序求值
    println(BIG)
    println(NEG)
    println(g2)
    println(g3)
    println(useGlobal())
    println(gs)
    println(gf)

    // D9：Float64.NaN 的 IEEE 比较语义
    println(Float64.NaN == Float64.NaN)
    println(Float64.NaN != Float64.NaN)

    return e.x + A.x + B.y + BIG + NEG + g3
    // 预期输出: 270
}
