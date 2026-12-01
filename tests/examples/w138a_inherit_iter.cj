// w138a 回归示例：类继承链上的 Iterator 元素类型传播 + 构造委派顺序。
// for-in 沿继承链解析元素类型（非泛型链、泛型多级链、嵌套泛型元素、浮点元素），
// 构造委派按 cjc 语义执行（子类字段默认值先于 super，父 init 体后于子类字段）。
// cjc 1.0.5 与 cjwasm stdout 逐字节一致。
// 预期 stdout：
// A23
// G45
// N:12|3|
// F4.000000
// T:b56,10
// O:8,9,
open class NonGenIter <: Iterator<Int64> {
    var i: Int64 = 0
    let data: Array<Int64>
    init(d: Array<Int64>) { data = d }
    public func next(): Option<Int64> {
        if (i >= data.size) { return None }
        let v = data[i]
        i++
        return Some(v)
    }
}

class DerivedIter <: NonGenIter {
    init() { super([2, 3]) }
}

open class GenBase<T> <: Iterator<T> {
    var i: Int64 = 0
    let data: Array<T>
    init(d: Array<T>) { data = d }
    public func next(): Option<T> {
        if (i >= data.size) { return None }
        let v = data[i]
        i++
        return Some(v)
    }
}

open class GenMid<K> <: GenBase<K> {
    init(d: Array<K>) { super(d) }
}

class GenLeaf <: GenMid<Int64> {
    init() { super([4, 5]) }
}

open class NestedBase<T> <: Iterator<Array<T>> {
    var i: Int64 = 0
    let data: Array<Array<T>>
    init(d: Array<Array<T>>) { data = d }
    public func next(): Option<Array<T>> {
        if (i >= data.size) { return None }
        let v = data[i]
        i++
        return Some(v)
    }
}

class NestedLeaf<K> <: NestedBase<K> {
    init(d: Array<Array<K>>) { super(d) }
}

open class FloatBase<T> <: Iterator<T> {
    var i: Int64 = 0
    let data: Array<T>
    init(d: Array<T>) { data = d }
    public func next(): Option<T> {
        if (i >= data.size) { return None }
        let v = data[i]
        i++
        return Some(v)
    }
}

class FloatLeaf <: FloatBase<Float64> {
    init() { super([1.5, 2.5]) }
}

func bump(x: Int64): Int64 {
    print("b")
    return x
}

open class CtorA <: Iterator<Int64> {
    var i: Int64 = 0
    var data: Array<Int64> = [1]
    init(n: Int64) { data = [n, n + 1] }
    public func next(): Option<Int64> {
        if (i >= data.size) { return None }
        let v = data[i]
        i++
        return Some(v)
    }
}

open class CtorB <: CtorA {
    var tag: Int64 = bump(10)
    init(n: Int64) { super(n) }
}

class CtorC <: CtorB {
    init() { super(5) }
}

open class OvBase <: Iterator<Int64> {
    var i: Int64 = 0
    let data: Array<Int64>
    init(d: Array<Int64>) { data = d }
    public open func next(): Option<Int64> {
        if (i >= data.size) { return None }
        let v = data[i]
        i++
        return Some(v)
    }
}

class OvDerived <: OvBase {
    let extra: Int64 = 7
    init(d: Array<Int64>) { super(d) }
    public override func next(): Option<Int64> {
        let r = super.next()
        if (let Some(v) <- r) { return Some(v + extra) }
        return None
    }
}

main() {
    let a = DerivedIter()
    var sa = 0
    for (x in a) { sa = sa * 10 + x }
    println("A${sa}")

    var sg = 0
    for (x in GenLeaf()) { sg = sg * 10 + x }
    println("G${sg}")

    print("N:")
    for (row in NestedLeaf<Int64>([[1, 2], [3]])) {
        for (v in row) { print(v) }
        print("|")
    }
    println("")

    var sf = 0.0
    for (x in FloatLeaf()) { sf += x }
    println("F${sf}")

    let c = CtorC()
    print("T:")
    for (x in c) { print(x); print(",") }
    println(c.tag)

    print("O:")
    for (x in OvDerived([1, 2])) { print(x); print(",") }
    println("")
}
