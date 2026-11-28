// 泛型继承链方法（函数类型形参）+ 泛型枚举变体构造示例
//
// 覆盖 w60c：
//   - `class B<T> <: A<T>` 的方法带函数类型形参 `(T) -> T`，经泛型单态化后
//     父类方法 `A<Int64>.get` 须按类型实参特化，闭包调用 ABI（__env 首参 +
//     声明实参）与函数表签名一致，避免 indirect call type mismatch。
//   - 泛型枚举显式类型实参变体构造 `Box2<Int64>.Has(3)` / `Box2<Int64>.Empty`
//     须构造出正确判别值与载荷，`match(this)` 方法返回正确计数。

open class A<T> {
    var v: T
    init(v: T) {
        this.v = v
    }
    func get(): T {
        return v
    }
}

class B<T> <: A<T> {
    init(v: T) {
        super(v)
    }
    func twice(f: (T) -> T): T {
        return f(get())
    }
}

enum Box2<T> {
    | Empty
    | Has(T)
    func count(): Int64 {
        match (this) {
            case Empty => 0
            case Has(_) => 1
        }
    }
}

main(): Int64 {
    let b = B<Int64>(5)
    let g = b.get()
    let t = b.twice({ x: Int64 => x * 3 })
    let hc = Box2<Int64>.Has(3).count()
    let ec = Box2<Int64>.Empty.count()
    println(g)
    println(t)
    println(hc)
    println(ec)
    return g + t + hc + ec  // 5 + 15 + 1 + 0  // 预期输出: 21
}
