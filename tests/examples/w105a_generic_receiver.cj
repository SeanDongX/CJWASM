// w105a 回归：泛型接收者方法派发——插值/派生体中的泛型实例按单态化实现文本化。
// 覆盖：非泛型派生 struct 的字段为泛型实例（b103_p05 形状）、泛型方法体内的
// 插值、嵌套泛型实例化、非 Int64 实参。
import std.deriving.*

struct Inner<T> <: ToString where T <: ToString {
    Inner(let v: T) {}
    public func toString(): String {
        return "Inner<" + v.toString() + ">"
    }
}

struct Nested<T> <: ToString where T <: ToString {
    Nested(let v: T) {}
    public func toString(): String {
        return "N[${v}]"
    }
}

@Derive[ToString]
struct Outer {
    Outer(let i: Inner<Int64>) {}
}

@Derive[ToString]
struct Deep {
    Deep(let n: Nested<Inner<Int64>>) {}
}

main() {
    println(Outer(Inner<Int64>(5)).toString())
    println(Deep(Nested<Inner<Int64>>(Inner<Int64>(6))).toString())
    let x = Inner<String>("s")
    println("x=${x}")
}
// 预期输出: x=Inner<s>
