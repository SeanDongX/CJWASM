// w88b: 类名形式主构造函数的成员变量参数隐式成为字段（含泛型单态化）
class A {
    A(public var x: Int64) {}
    init() { x = 7 }
}
main() {
    let a = A()
    println(a.x)
}
// 预期输出: 7
