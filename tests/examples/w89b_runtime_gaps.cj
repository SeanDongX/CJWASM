// w89b: 运行期缺口回归——可选调用结果字段赋值、方法结果下标复合赋值、
// 运算符下标复合赋值、无标注方法返回类型、默认构造继承链字段初始化、函数组合。
open class C {
    var x: Int64 = 0
    operator func[](i: Int64): Int64 { x }
    operator func[](i: Int64, value!: Int64) { x = i + value }
}

class D <: C {
    func g() { this }
}

class Box {
    var v: Int64 = 0
}

func makeBox(x: Int64) { Box() }

open class Num {
    static let PI = 3.14
    var year = 2023
}

class Num2 <: Num {}

func add5(x: Int64) { x + 5 }
func sqr(x: Int64) { x * x }

main() {
    var d = D()
    d.g()[3] %= 4
    d[5] *= 2
    println(d.x)

    var b: ?(Int64) -> Box = makeBox
    b?(1).v = 9
    println("opt-ok")

    var z = Num2()
    println(z.year)
    println(Num.PI > 3.0)

    var f = add5 ~> sqr
    println(f(1))
}
// 预期输出: 36
