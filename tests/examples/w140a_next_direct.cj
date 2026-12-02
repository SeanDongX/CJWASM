// w140a：非 for-in 的直接 `.next()` —— 静态类型为 Iterator<T> 时按生产者/迭代器
// 形态选择 next 协议（内建数组迭代器三元组 vs 用户迭代器对象虚派发）。
// 预期输出: OK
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

class CountIter <: Iterator<Int64> {
    var n: Int64
    let limit: Int64
    init(l: Int64) { n = 0; limit = l }
    public func hasNext(): Bool { return n < limit }
    public func next(): Option<Int64> {
        if (n >= limit) { return None }
        let v = n
        n++
        return Some(v)
    }
}

main() {
    // 局部绑定的用户迭代器
    let b = Base<Int64>([1, 2])
    let it = b.iterator()
    print("${it.next().getOrThrow()},${it.next().getOrThrow()};")
    // 链式调用
    print("${b.iterator().next().getOrThrow()};")
    // 接口类型注解直接构造
    let it2: Iterator<String> = ArrIter<String>(["a", "b"])
    print("${it2.next().getOrThrow()}${it2.next().getOrThrow()};")
    // 嵌套包装（iterator() 返回 inner.iterator()）
    let w = Wrapper<Int64>(Base<Int64>([3, 4]))
    let itw = w.iterator()
    print("${itw.next().getOrThrow()}${itw.next().getOrThrow()};")
    // 混合程序：用户迭代器与内建迭代器实现共存，各自协议互不干扰
    let bi = BuiltinInts([7, 8])
    let ib = bi.iterator()
    print("${ib.next().getOrThrow()}${ib.next().getOrThrow()};")
    // 内建数组迭代器局部/链式
    let arr = [5, 6]
    let ia = arr.iterator()
    print("${ia.next().getOrThrow()}${arr.iterator().next().getOrThrow()};")
    // 自定义 hasNext + while 循环直接 next
    let c = CountIter(3)
    var sum = 0
    var o = c.next()
    while (o.isSome()) {
        sum += o.getOrThrow()
        o = c.next()
    }
    print("${c.hasNext()},${sum};")
    println("")
    println("OK")
}
