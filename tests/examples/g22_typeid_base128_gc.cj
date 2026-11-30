// 阶段 22a：方案 A（class type-id 基址 = ENUM_DISC_LIMIT = 128）落地后，类实例与
// 带载荷枚举盒在**同一接口值域**混排时的派发/判别。class RTTI id 恒 >= 128、枚举
// 盒 head@0 判别值恒 < 128，两者区间不相交，is/as 与 match 类型模式均可正确分流。
// 默认路径与 --gc / --gc+proto 输出一致（= cjc）。
interface Shape {
    func area(): Int64
}

class Sq <: Shape {
    let s: Int64
    init(s: Int64) { this.s = s }
    public func area(): Int64 { s * s }
}

class Rect <: Shape {
    let w: Int64
    let h: Int64
    init(w: Int64, h: Int64) { this.w = w; this.h = h }
    public func area(): Int64 { w * h }
}

enum Kind <: Shape {
    | Circle(Int64)
    | Empty
    public func area(): Int64 {
        match (this) {
            case Circle(r) => r * r * 3
            case Empty => 0
        }
    }
}

main() {
    let shapes: Array<Shape> = [Sq(3), Kind.Circle(2), Rect(2, 5), Kind.Empty]
    var total = 0
    for (s in shapes) {
        total += s.area()
    }
    println(total)
    for (s in shapes) {
        if (s is Kind) {
            println("enum")
        } else if (s is Rect) {
            println("rect")
        } else {
            println("other")
        }
    }
    let e: Shape = Kind.Circle(4)
    println(e is Kind)
    println(e is Sq)
    match (e as Kind) {
        case Some(k) => println(k.area())
        case None => println("none")
    }
    let c: Shape = Sq(5)
    println(c is Kind)
    match (c as Kind) {
        case Some(k) => println("enum")
        case None => println("not-enum")
    }
}
// 预期输出: not-enum
