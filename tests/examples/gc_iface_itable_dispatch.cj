// 阶段 13c：接口多实现 × 多方法虚派发正确性锚点（itable O(1) 派发落地后的回归基准）。
//
// 四个实现类（Sq / Rect / Circle / Tri）实现同一接口的四个方法（area / perimeter /
// kind / scale(k)，其中 scale 带一个 Int64 参数）。接口静态值经 $GObject 共同根 +
// 虚派发。默认路径与 --gc 路径输出必须一致；无论派发走 ref.test 链（兜底）还是
// itable 槽 → call_indirect（O(1)），本示例的可观测结果恒定，用作 O(1) 派发切换的
// 正确性护栏。
//
// 覆盖接收者形态：直接变量、函数参数、字段、数组元素、容器（ArrayList）迭代、
// 方法链式基址、带参方法。阶段 14a 追加引用返回（label）与引用参数 + 引用返回
// （tagged(prefix)）两类槽，验证 O(1) 派发在 ref 表示下的签名归一化。
// 固定期望总分见末尾。
interface Shape {
    func area(): Int64
    func perimeter(): Int64
    func kind(): Int64
    func scale(k: Int64): Int64
    func label(): String
    func tagged(prefix: String): String
}

class Sq <: Shape {
    var a: Int64
    init(a: Int64) { this.a = a }
    public func area(): Int64 { return a * a }
    public func perimeter(): Int64 { return a * 4 }
    public func kind(): Int64 { return 1 }
    public func scale(k: Int64): Int64 { return a * a * k }
    public func label(): String { return "Sq" }
    public func tagged(prefix: String): String { return "${prefix}sq" }
}

class Rect <: Shape {
    var w: Int64
    var h: Int64
    init(w: Int64, h: Int64) { this.w = w; this.h = h }
    public func area(): Int64 { return w * h }
    public func perimeter(): Int64 { return (w + h) * 2 }
    public func kind(): Int64 { return 2 }
    public func scale(k: Int64): Int64 { return w * h * k }
    public func label(): String { return "Rect" }
    public func tagged(prefix: String): String { return "${prefix}rect" }
}

class Circle <: Shape {
    var r: Int64
    init(r: Int64) { this.r = r }
    public func area(): Int64 { return r * r * 3 }
    public func perimeter(): Int64 { return r * 6 }
    public func kind(): Int64 { return 3 }
    public func scale(k: Int64): Int64 { return r * r * 3 * k }
    public func label(): String { return "Circle" }
    public func tagged(prefix: String): String { return "${prefix}circle" }
}

class Tri <: Shape {
    var b: Int64
    var h: Int64
    init(b: Int64, h: Int64) { this.b = b; this.h = h }
    public func area(): Int64 { return b * h }
    public func perimeter(): Int64 { return b + h }
    public func kind(): Int64 { return 4 }
    public func scale(k: Int64): Int64 { return b * h * k }
    public func label(): String { return "Tri" }
    public func tagged(prefix: String): String { return "${prefix}tri" }
}

class Holder {
    var s: Shape
    init(s: Shape) { this.s = s }
    func score(): Int64 { return s.area() + s.perimeter() + s.kind() + s.scale(2) }
}

func score(s: Shape): Int64 {
    return s.area() + s.perimeter() + s.kind() + s.scale(2)
}

// 阶段 14a：引用返回槽（label）经接口接收者派发。
func labelIs(s: Shape, want: String): Int64 {
    if (s.label() == want) { return 1 }
    return 0
}

// 阶段 14a：引用参数 + 引用返回槽（tagged(prefix)）。
func tagIs(s: Shape, p: String, want: String): Int64 {
    if (s.tagged(p) == want) { return 1 }
    return 0
}

main() {
    // 直接变量接收者
    let a: Shape = Sq(3)        // 9 + 12 + 1 + 18 = 40
    let b: Shape = Rect(2, 5)   // 10 + 14 + 2 + 20 = 46
    let c: Shape = Circle(2)    // 12 + 12 + 3 + 24 = 51
    let d: Shape = Tri(3, 4)    // 12 + 7 + 4 + 24 = 47
    // 参数接收者
    let p = score(a) + score(b) + score(c) + score(d)    // 184
    // 字段接收者
    let h1 = Holder(Sq(4))      // 16 + 16 + 1 + 32 = 65
    let h2 = Holder(Tri(2, 3))  // 6 + 5 + 4 + 12 = 27
    let f = h1.score() + h2.score()                      // 92
    // 数组元素 + 容器迭代接收者
    let arr: Array<Shape> = [a, b, c, d]
    var t = 0
    for (x in arr) { t = t + score(x) }                  // 184
    let list = ArrayList<Shape>()
    list.add(a); list.add(b)
    var u = 0
    for (y in list) { u = u + score(y) }                 // 86
    // 直接方法接收者 + 带参方法
    let g = a.area() + b.perimeter() + c.kind() + d.scale(2)  // 9 + 14 + 3 + 24 = 50
    // 阶段 14a：引用返回 / 引用参数 + 引用返回（直接变量、字段、数组元素接收者）
    let rl = a.label() == "Sq" && b.label() == "Rect"
        && c.label() == "Circle" && d.label() == "Tri"
    let rg = a.tagged("x") == "xsq" && b.tagged("x") == "xrect"
        && c.tagged("x") == "xcircle" && d.tagged("x") == "xtri"
    // 参数接收者形态（helper 内接口派发）
    let r = labelIs(a, "Sq") + labelIs(b, "Rect") + labelIs(c, "Circle") + labelIs(d, "Tri")
        + labelIs(h1.s, "Sq") + labelIs(arr[2], "Circle")                     // 6
    let q = tagIs(a, "p", "psq") + tagIs(b, "p", "prect") + tagIs(c, "p", "pcircle")
        + tagIs(d, "p", "ptri") + tagIs(h2.s, "p", "ptri") + tagIs(arr[1], "p", "prect") // 6
    let checks = if (rl && rg) { 12 } else { 0 }
    println(p + f + t + u + g + r + q + checks)  // 184+92+184+86+50+6+6+12 = 620
}
// 预期输出: 620
