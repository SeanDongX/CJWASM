// w118c：静态字段初始化顺序（6.1.2.2）—— 引用本文件内先声明的静态字段合法
class A {
    static var z = 1
    static var x = A.z + 1
    static var y = z * 10
}
class B {
    static var f = 7
}
class C {
    static var w = B.f + A.x
}
main(): Int64 {
    println(A.x)
    println(A.y)
    println(C.w)
    return 9
}
// 预期输出: 9
