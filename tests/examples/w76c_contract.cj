// w76c: 解析/语义/容器契约回归示例
// 覆盖：match case 裸 return、struct where-after-supertype、struct 运算符接口
// conformance（泛型约束）、自定义 Comparable class 的全局稳定排序、
// 递归泛型枚举 Tree 的构造/中序遍历。
import std.collection.*
import std.sort.*

// 递归泛型枚举 + 裸 return 作 match case 体
enum Tree<T> {
    | Leaf
    | Node(Tree<T>, T, Tree<T>)
}
func insert<T>(t: Tree<T>, x: T, lt: (T, T) -> Bool): Tree<T> {
    match (t) {
        case Leaf => return Node<T>(Leaf, x, Leaf)
        case Node(l, v, r) =>
            if (lt(x, v)) {
                return Node<T>(insert<T>(l, x, lt), v, r)
            } else {
                return Node<T>(l, v, insert<T>(r, x, lt))
            }
    }
}
func inorder<T>(t: Tree<T>, f: (T) -> Unit): Unit {
    match (t) {
        case Leaf => return
        case Node(l, v, r) =>
            inorder<T>(l, f)
            f(v)
            inorder<T>(r, f)
    }
}

// struct 运算符接口 + where-after-supertype 结构体约束
interface Addable<T> {
    operator func +(o: T): T
}
struct V <: Addable<V> {
    let n: Int64
    init(n: Int64) { this.n = n }
    public operator func +(o: V): V { return V(n + o.n) }
}
struct Key<T> <: Hashable & Equatable<Key<T>> where T <: Hashable & Equatable<T> {
    let v: T
    init(v: T) { this.v = v }
    public func hashCode(): Int64 { return 0 }
    public operator func ==(o: Key<T>): Bool { return v == o.v }
}
func sum<T>(xs: Array<T>): T where T <: Addable<T> {
    var acc = xs[0]
    for (i in 1..xs.size) { acc = acc + xs[i] }
    return acc
}

// 自定义 Comparable class：全局稳定排序
class Item <: Comparable<Item> {
    let k: Int64
    let id: Int64
    init(k: Int64, id: Int64) { this.k = k; this.id = id }
    public func compare(o: Item): Ordering {
        if (k < o.k) { return Ordering.LT }
        if (k > o.k) { return Ordering.GT }
        return Ordering.EQ
    }
}

main() {
    var t: Tree<Int64> = Leaf
    for (x in [5, 2, 8, 1, 9, 3]) { t = insert<Int64>(t, x, { a, b => a < b }) }
    inorder<Int64>(t, { v => print("${v},") })
    println()

    let vs: Array<V> = [V(1), V(2), V(3), V(4)]
    println(sum<V>(vs).n)

    let items = ArrayList<Item>([Item(2, 10), Item(1, 20), Item(2, 30), Item(1, 40)])
    sort<Item>(items, stable: true)
    for (it in items) { print("${it.k}:${it.id},") }
    println()
}
