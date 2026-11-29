// w88b: extend 的 static 方法处于被扩展类型的静态上下文（裸 static 字段访问）
class Foo { static var p = 0 }
extend Foo {
    static func setP(v: Int64) { p = v }
}
main() {
    Foo.setP(5)
    println(Foo.p)
}
// 预期输出: 5
