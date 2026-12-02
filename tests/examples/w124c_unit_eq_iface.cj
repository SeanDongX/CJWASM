// w124c：Unit 单值相等语义（== 恒真、!= 恒假）+ 接口多态派发与默认方法。
interface Shape {
    func area(): Int64
    func label(): String { "shape" }
}
class Square <: Shape {
    var s: Int64 = 0
    init(s: Int64) { this.s = s }
    public func area(): Int64 { s * s }
}
class Circle <: Shape {
    var r: Int64 = 0
    init(r: Int64) { this.r = r }
    public func area(): Int64 { 3 * r * r }
}
func noop(): Unit { let z = 1 }
main() {
    let shapes: Array<Shape> = [Square(2), Circle(1)]
    var total = 0
    for (sh in shapes) { total += sh.area() }
    let u = noop()
    let same = (u == ())
    let diff = (u != ())
    println(total)
    println(same)
    println(diff)
    println(shapes[0].label())
}
// 预期输出: shape
