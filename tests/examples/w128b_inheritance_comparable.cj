// w128b：接口继承链合法 + Comparable 完整实现（compare 返回 Ordering）
interface Shape {
    func area(): Int64
}
interface Named <: Shape {
    func name(): String
}
class Square <: Named & Comparable<Square> {
    let side: Int64
    init(side: Int64) { this.side = side }
    public func area(): Int64 { side * side }
    public func name(): String { "square" }
    public func compare(o: Square): Ordering {
        if (side < o.side) { LT } else if (side > o.side) { GT } else { EQ }
    }
}
main(): Unit {
    let a = Square(2)
    let b = Square(3)
    println(a.area())
    println(b.name())
    println(a.compare(b))
}
// 预期输出: Ordering.LT
