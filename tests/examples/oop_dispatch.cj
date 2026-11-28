// OOP 虚派发 / as-is / operator 重载回归示例
interface Shape {
    func area(): Int64
}

class Rect <: Shape {
    var w: Int64
    var h: Int64
    init(w: Int64, h: Int64) { this.w = w; this.h = h }
    public func area(): Int64 { return w * h }
}

class Sq <: Shape {
    var a: Int64
    init(a: Int64) { this.a = a }
    public func area(): Int64 { return a * a }
}

open class Animal {
    public open func sound(): Int64 { return 0 }
    public func describe(): Int64 { return 1 + sound() }
    public open func tag(): Int64 { return 3 }
}

class Dog <: Animal {
    public func sound(): Int64 { return 10 }
    public override func tag(): Int64 { return super.tag() + 4 }
}

class V {
    var x: Int64
    init(x: Int64) { this.x = x }
    operator func +(o: V): V { return V(this.x + o.x) }
    operator func ==(o: V): Bool { return this.x == o.x }
    operator func [](i: Int64): Int64 { return this.x + i }
}

main(): Int64 {
    let xs: Array<Shape> = [Rect(2, 3), Sq(4)]
    var tot = 0
    for (s in xs) { tot = tot + s.area() }

    let d = Dog()
    let b: Animal = d
    var bonus = 0
    if (b is Dog) { bonus = bonus + 1 }
    if (b is Sq) { bonus = bonus + 1000 }
    match (b as Dog) {
        case Some(x) => bonus = bonus + x.sound()
        case None => bonus = bonus + 0
    }

    let sum = (V(10) + V(3)).x
    let eq = if (V(5) == V(5)) { 100 } else { 0 }
    let idx = V(10)[5]
    let tg = d.tag()

    // tot=22, describe=11, bonus=1+10=11, sum=13, eq=100, idx=15, tag=3+4=7
    let total = tot + d.describe() + bonus + sum + eq + idx + tg
    return total  // 预期输出: 179
}
