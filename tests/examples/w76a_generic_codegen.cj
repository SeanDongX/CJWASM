// w76a：泛型代码生成回归（D1 非法 wasm / D5 Float64 转发 / D2 嵌套隐式泛型）
//  1 泛型调用转发链（Float64 不得按整数截断）
//  2 递归泛型类 + 方法级泛型 fold<V>（函数值形参，Int64/String 载荷）
//  3 泛型类隐式方法级泛型链 map/filter/each（Wrap<Int64>/<String>）
//  4 嵌套两层隐式泛型（Box<Int64>.map 返回 Box<Int64>）
// 对照 cjc 1.0.5 实测 stdout（逐字节一致）。
import std.collection.*

func c3<T>(x: T): T { return x }
func b3<T>(x: T): T { return c3<T>(x) }
func a3<T>(x: T): T { return b3<T>(x) }

class Node<T> {
    let val: T
    let children: ArrayList<Node<T>>
    init(val: T) { this.val = val; this.children = ArrayList<Node<T>>() }
    func add(c: Node<T>): Unit { children.add(c) }
    func fold<V>(f: (T) -> V, zero: V, add: (V, V) -> V): V {
        var acc = add(zero, f(val))
        for (c in children) { acc = add(acc, c.fold<V>(f, zero, add)) }
        return acc
    }
}

class Wrap<T> {
    let items: ArrayList<T>
    init(items: ArrayList<T>) { this.items = items }
    func map<U>(f: (T) -> U): Wrap<U> {
        let out = ArrayList<U>()
        for (x in items) { out.add(f(x)) }
        return Wrap<U>(out)
    }
    func filter(p: (T) -> Bool): Wrap<T> {
        let out = ArrayList<T>()
        for (x in items) { if (p(x)) { out.add(x) } }
        return Wrap<T>(out)
    }
    func each(f: (T) -> Unit): Unit {
        for (x in items) { f(x) }
    }
}

class Box<T> {
    let v: T
    init(v: T) { this.v = v }
    func map<U>(f: (T) -> U): Box<U> { return Box<U>(f(v)) }
    func get(): T { return v }
}

main(): Int64 {
    // 1
    println(a3<Float64>(1.5))
    println(a3<String>("hi"))
    // 2
    let root = Node<Int64>(1)
    let n2 = Node<Int64>(2)
    root.add(n2)
    n2.add(Node<Int64>(3))
    println(root.fold<Int64>({ x => x }, 0, { p, q => p + q }))
    let rs = Node<String>("r")
    rs.add(Node<String>("a"))
    rs.add(Node<String>("b"))
    println(rs.fold<String>({ x => x }, "", { p, q => p + q }))
    // 3
    let w = Wrap<Int64>(ArrayList<Int64>([1, 2, 3, 4, 5]))
    let r = w.map { x => x * 2 }.filter { y => y > 4 }.map { z => z + 1 }
    r.each({ x => print("${x},") })
    println()
    w.map { x => "n${x}" }.each({ s => print(s + ";") })
    println()
    // 4
    let nested = Box<Int64>(3).map { x => Box<Int64>(x).map { y => y * 10 } }.get().get()
    println(nested)
    return 0
}

// 预期输出: 0
