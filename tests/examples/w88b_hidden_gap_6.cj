// w88b: super.field = v 赋值（父类普通字段）
open class A { var x = 1 }
class B <: A {
    func f() { super.x = 9 }
}
main() {
    let b = B()
    b.f()
    println(b.x)
}
// 预期输出: 9
