// 阶段 8c：接口容器 GC 化（8a Array<接口> / 8b Option<接口> / ArrayList<接口>）
// 默认路径与 --gc 输出一致；CJWASM_GC_IFACE_PROTO=1 --gc 下接口数组/列表/选项
// 经 GC 表示（$GArr$Iface 元素为可空 $GObject ref，ArrayList<接口> 走 $GArrayList
// 泛型实例，Option<接口> 为可空 $GObject ref）。三种模式输出一致。
import std.collection.*

interface Shape {
    func area(): Int64
}

class Sq <: Shape {
    var a: Int64
    init(a: Int64) { this.a = a }
    public func area(): Int64 { return a * a }
}

class Rect <: Shape {
    var w: Int64
    var h: Int64
    init(w: Int64, h: Int64) { this.w = w; this.h = h }
    public func area(): Int64 { return w * h }
}

func arrSum(xs: Array<Shape>): Int64 {
    var s = 0
    for (x in xs) { s = s + x.area() }
    return s
}

func listSum(xs: ArrayList<Shape>): Int64 {
    var s = 0
    for (x in xs) { s = s + x.area() }
    return s
}

func optArea(o: Option<Shape>): Int64 {
    match (o) {
        case Some(s) => s.area()
        case None => 0
    }
}

main() {
    var total = 0
    for (k in 0..6) {
        let xs: Array<Shape> = [Sq(k + 1), Rect(k + 1, 2), Sq(k + 2)]
        total = total + arrSum(xs)
        let list = ArrayList<Shape>()
        list.append(Sq(k + 1))
        list.append(Rect(2, k + 1))
        total = total + listSum(list)
        let o: Option<Shape> = Some(Rect(k + 1, k + 2))
        total = total + optArea(o)
        let none: Option<Shape> = None
        total = total + optArea(none)
    }
    println(total)
}
// 预期输出: 517
