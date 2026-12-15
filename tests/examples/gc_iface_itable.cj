// 阶段 12c：接口多实现 + 多方法虚派发正确性锚点（itable O(1) 派发的回归基准）。
//
// 三个实现类（Sq / Rect / Circle）实现同一接口的三个方法（area / perimeter /
// kind）。接口静态值经 $GObject 共同根 + 虚派发（G7 ref.test 链；12a itable 槽
// 结构基座已就位，O(1) call_indirect 派发为阶段 13）。本示例固定期望总分，
// 用于校验：多实现 × 多方法在参数、字段、数组元素、容器迭代四种接收者形态下
// 均派发到正确实现。
interface Shape {
    func area(): Int64
    func perimeter(): Int64
    func kind(): Int64
}

class Sq <: Shape {
    var a: Int64
    init(a: Int64) { this.a = a }
    public func area(): Int64 { return a * a }
    public func perimeter(): Int64 { return a * 4 }
    public func kind(): Int64 { return 1 }
}

class Rect <: Shape {
    var w: Int64
    var h: Int64
    init(w: Int64, h: Int64) { this.w = w; this.h = h }
    public func area(): Int64 { return w * h }
    public func perimeter(): Int64 { return (w + h) * 2 }
    public func kind(): Int64 { return 2 }
}

class Circle <: Shape {
    var r: Int64
    init(r: Int64) { this.r = r }
    // 以整数近似圆周率 3，保持全整型比较。
    public func area(): Int64 { return r * r * 3 }
    public func perimeter(): Int64 { return r * 6 }
    public func kind(): Int64 { return 3 }
}

class Holder {
    var s: Shape
    init(s: Shape) { this.s = s }
    func score(): Int64 { return s.area() + s.perimeter() + s.kind() }
}

func score(s: Shape): Int64 {
    return s.area() + s.perimeter() + s.kind()
}

main() {
    let a: Shape = Sq(3)        // 9 + 12 + 1 = 22
    let b: Shape = Rect(2, 5)   // 10 + 14 + 2 = 26
    let c: Shape = Circle(2)    // 12 + 12 + 3 = 27
    // 参数接收者
    let p = score(a) + score(b) + score(c)               // 75
    // 字段接收者
    let h1 = Holder(Sq(4))      // 16 + 16 + 1 = 33
    let h2 = Holder(Rect(3, 4)) // 12 + 14 + 2 = 28
    let f = h1.score() + h2.score()                      // 61
    // 数组元素 + 容器迭代接收者
    let arr: Array<Shape> = [a, b, c]
    var t = 0
    for (x in arr) { t = t + score(x) }
    // 直接变量接收者
    let d = a.area() + b.perimeter() + c.kind()          // 9 + 14 + 3 = 26
    println(p + f + t + d)                               // 75 + 61 + 75 + 26 = 237
}
// 预期输出: 237
