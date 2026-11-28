// w56a 回归：class 声明 / 初始化器 / static / 引用语义
// cjc 可编译，stdout 与 cjwasm 应字节一致。

class Point {
    var x: Int64 = 7
    var y: Int64 = 100
    static var created: Int64 = 0
    static let label: String = "P"
    init() { Point.created = Point.created + 1 }
    init(a: Int64, b!: Int64) { x = a; y = b; Point.created = Point.created + 1 }
    static func bump(): Int64 { created = created + 1; return created }
    func sum(): Int64 { return x + y }
}

struct Pair {
    var a: Int64
    init(a: Int64) { this.a = a }
}

class Box {
    var v: Int64
    init(v: Int64) { this.v = v }
}

func setBox(b: Box, v: Int64) { b.v = v }
func makeBox(v: Int64): Box { return Box(v) }

main(): Int64 {
    var total: Int64 = 0

    // 1. 字段初始化器必须在无参 init 构造时应用
    let p0 = Point()
    println(p0.x)
    println(p0.y)
    total = total + p0.x + p0.y

    // 2. 命名实参绑定到 String/引用形参 & 带参 init
    let p1 = Point(42, b: 8)
    println(p1.x)
    println(p1.y)
    println(p1.sum())
    total = total + p1.x + p1.y + p1.sum()

    // 3. static var 跨实例/跨方法共享；static let 只读
    println(Point.created)
    println(Point.bump())
    println(Point.label)
    total = total + Point.created

    // 4. struct 值语义（复制）
    var s1 = Pair(5)
    var s2 = s1
    s2.a = 9
    println(s1.a)
    println(s2.a)
    total = total + s1.a + s2.a

    // 5. class 引用语义（别名）：var 绑定 / 参数 / 返回 / 字段 / 数组元素
    var b1 = Box(1)
    var b2 = b1
    b2.v = 55
    println(b1.v)
    setBox(b1, 66)
    println(b1.v)
    var b3 = makeBox(3)
    b3.v = 77
    println(b3.v)
    var arr = [b1]
    arr[0].v = 88
    println(b1.v)
    total = total + b1.v + b3.v

    return total  // 预期输出: 389
}
