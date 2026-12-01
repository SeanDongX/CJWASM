// w122a：接口静态 owner 实例的泛型 struct 返回 + 实现类方法级类型实参 + 多接口同名静态消歧
struct Holder<T> {
    public let v: T
    public init(v: T) { this.v = v }
}

interface I<T> {
    static func boxed<U>(x: U): Holder<U> { return Holder<U>(x) }
}

class C <: I<Int64> {
    public init() {}
}

interface I1<T> { static func f(x: T): T { return x } }
interface I2<T> { static func f(x: T): T { return x } }
class D <: I1<Int64> & I2<Int64> {
    public init() {}
    public static func f(x: Int64): Int64 { return x * 10 }
}

main() {
    let h = I<String>.boxed<String>("ok")
    println(h.v)
    println(I<String>.boxed<String>("raw").v)
    println(C.boxed<Int64>(7).v)
    let h2 = C.boxed<String>("hi")
    println(h2.v)
    println(I1<Int64>.f(1))
    println(I2<Int64>.f(2))
    println(D.f(3))
}
// 预期输出: 30
