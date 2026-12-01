// w121a：泛型接口静态方法（owner 类型实参 / 继承链 / 实现类侧 / 代入后推断）
interface I<T> {
    static func id(x: T): T { return x }
    static func twice<U>(x: U): U { return x }
}

interface Base<T> {
    static func make(x: T): T { return x }
}

interface Derived<T> <: Base<T> {
}

class C <: I<Int64> {
    public init() {}
}

func f<T>(x: T): T {
    return I<T>.id(x)
}

main() {
    println(I<Int64>.id(7))
    println(I<String>.id("ok"))
    println(I<Int64>.twice<String>("ab"))
    println(Derived<Int64>.make(9))
    println(C.id(4))
    println(f(11))
}
// 预期输出: 11
