// w120b：接口静态泛型方法按调用点类型实参单态化（显式 I.id<Int64> / 隐式 I.id(7)，
// 含接口继承链访问、方法体内互调、泛型结构体返回）。
interface Base {
    static func id<T>(x: T): T {
        return x
    }
    static func twice<T>(x: T): T {
        return id<T>(id<T>(x))
    }
}

interface Derived <: Base {}

struct Box<T> {
    let v: T
    init(v: T) {
        this.v = v
    }
}

interface Factory {
    static func boxed<T>(x: T): Box<T> {
        return Box<T>(x)
    }
}

main() {
    println(Base.id<Int64>(7))
    println(Base.id("ok"))
    println(Derived.id<Int64>(11))
    println(Base.twice<Int64>(21))
    println(Base.twice(21))
    let b = Factory.boxed<Int64>(42)
    println(b.v)
}
// 预期输出: 42
