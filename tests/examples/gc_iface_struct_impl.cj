// 阶段 16a：struct/枚举接口实现者装箱（GC 接口原型）。
// 覆盖：Array<接口> 混合 struct 实现者、接口值接收者派发、is/as 判型与下转、
// 枚举实现接口的派发。默认 / --gc / --gc+proto 三模式输出一致。
interface Shape {
    func area(): Int64
}

struct Sq <: Shape {
    let s: Int64
    init(s: Int64) { this.s = s }
    public func area(): Int64 { return s * s }
}

struct Rect <: Shape {
    var w: Int64
    var h: Int64
    init(w: Int64, h: Int64) { this.w = w; this.h = h }
    public func area(): Int64 { return w * h }
}

interface Named {
    func name(): String
}

enum Op <: Named {
    Add | Sub
    public func name(): String {
        match (this) {
            case Add => "add"
            case Sub => "sub"
        }
    }
}

main(): Int64 {
    let xs: Array<Shape> = [Sq(3), Rect(2, 5)]
    var r = 0
    for (x in xs) { r = r + x.area() }               // 9 + 10

    let a: Shape = Sq(4)
    r = r + a.area()                                 // + 16
    if (a is Sq) { r = r + 1 }                       // + 1
    if (a is Rect) { r = r + 100 } else { r = r + 2 } // + 2
    let os = a as Sq
    if (let Some(q) <- os) { r = r + q.area() }      // + 16

    let n: Named = Op.Add
    println(n.name())                                // add

    return r                                         // 19+16+1+2+16 = 54
}

// 预期输出: 54
