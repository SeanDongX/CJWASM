// w139a：Iterable.iterator() 返回用户迭代器对象 / 嵌套包装 / 与内建迭代器实现共存。
// 预期输出: ab
class ArrIter<T> <: Iterator<T> {
    let data: Array<T>
    var idx: Int64 = 0
    init(d: Array<T>) { data = d }
    public func next(): Option<T> {
        if (idx >= data.size) { return None }
        let v = data[idx]
        idx++
        return Some(v)
    }
}

class Base<T> <: Iterable<T> {
    let data: Array<T>
    init(d: Array<T>) { data = d }
    public func iterator(): Iterator<T> { return ArrIter<T>(data) }
}

class Wrapper<T> <: Iterable<T> {
    let inner: Iterable<T>
    init(i: Iterable<T>) { inner = i }
    public func iterator(): Iterator<T> { return inner.iterator() }
}

class BuiltinInts <: Iterable<Int64> {
    let data: Array<Int64>
    init(d: Array<Int64>) { data = d }
    public func iterator(): Iterator<Int64> { return data.iterator() }
}

main() {
    let b = Base<Int64>([1, 2, 3])
    for (x in b) { print(x) }
    println("")
    let w = Wrapper<Int64>(Base<Int64>([4, 5]))
    for (y in w) { print(y) }
    println("")
    let bi = BuiltinInts([7, 8, 9])
    for (z in bi) { print(z) }
    println("")
    let d = Base<String>(["a", "b"])
    for (c in d) { print(c) }
    println("")
}
