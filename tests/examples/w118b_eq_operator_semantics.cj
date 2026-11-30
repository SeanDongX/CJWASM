// w118b：用户类型相等性/运算符重载与 Option 载荷 Equatable 语义
// （==/!=、+-一元、复合赋值、class Equatable、Option<T> 与裸值比较）
struct Vec2 {
    var x: Int64
    var y: Int64
    public init(x: Int64, y: Int64) {
        this.x = x
        this.y = y
    }
    public operator func +(o: Vec2): Vec2 {
        Vec2(x + o.x, y + o.y)
    }
    public operator func -(o: Vec2): Vec2 {
        Vec2(x - o.x, y - o.y)
    }
    public operator func -(): Vec2 {
        Vec2(-x, -y)
    }
    public operator func *(k: Int64): Vec2 {
        Vec2(x * k, y * k)
    }
    public operator func ==(o: Vec2): Bool {
        x == o.x && y == o.y
    }
    public operator func !=(o: Vec2): Bool {
        x != o.x || y != o.y
    }
}

class Counter <: Equatable<Counter> {
    var v: Int64
    public init(v: Int64) {
        this.v = v
    }
    public func equals(o: Counter): Bool {
        v == o.v
    }
    public operator func ==(o: Counter): Bool {
        v == o.v
    }
    public operator func !=(o: Counter): Bool {
        v != o.v
    }
}

main() {
    var a = Vec2(1, 2)
    a += Vec2(3, 4)
    println(a == Vec2(4, 6))
    println(a != Vec2(4, 7))
    let n = -a
    println(n.x)
    let k = a * 2
    println(k.y)
    let c1 = Counter(5)
    let c2 = Counter(5)
    println(c1 == c2)
    let o: Option<Counter> = Some(Counter(5))
    println(o == Counter(5))
    let s: Option<String> = Some("hi")
    println(s == "hi")
    let none: Option<Int64> = None
    println(none == None)
}
// 预期输出: true
