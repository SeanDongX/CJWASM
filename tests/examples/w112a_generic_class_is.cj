// w112a 回归：泛型 class 的运行期 type-id 判型。
// 每个可见单态化实例（C$Int64 / C$String）有独立运行期 type-id；
// `x is C<Int64>` 只匹配 C<Int64> 实例，`x is C<String>` 只匹配 C<String>。
// 此前以模板名 C 求祖先链 → 恒 false（b110a_s03 固化面）。
class C<T> {
    C(let v: T) {}
}

open class D {
    D() {}
}

class E<T> <: D {
    E(let v: T) { super() }
}

class Plain {
    Plain() {}
}

main(): Int64 {
    let ci = C<Int64>(5)
    let cs = C<String>("x")
    let x: Any = ci
    let y: Any = cs
    // 精确到实例化
    println(x is C<Int64>)
    println(x is C<String>)
    println(y is C<String>)
    println(y is C<Int64>)
    // 与无关类
    println(x is D)
    println(x is Plain)
    // 非 Any 静态主体
    println(ci is C<Int64>)
    println(ci is C<String>)
    println(cs is C<String>)
    // 泛型 class 继承链：E<Int64> <: D
    let e = E<Int64>(3)
    let z: Any = e
    println(z is D)
    println(z is E<Int64>)
    println(z is E<String>)
    println(e is E<Int64>)
    println(e is E<String>)
    return 0
}
// 预期输出: 0
