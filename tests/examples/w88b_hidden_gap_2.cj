// w88b: 类方法内局部函数继承实例/静态类上下文（裸字段/static 访问）
class C {
    static var s = 0
    var t = 0
    func foo() {
        func bar() { s = 3; t = 4 }
        bar()
    }
}
main() {
    let c = C()
    c.foo()
    println(C.s)
    println(c.t)
}
// 预期输出: 4
