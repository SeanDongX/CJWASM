// 预期输出: 0
// w65c 回归：运算符重载（** / 调用运算符 / 前缀负号）、struct 进入容器/元组的值
// 语义、Option.filter 与 Option<T>.None/Some 静态访问、Float 除零（IEEE 754）、
// UInt 溢出可被 ArithmeticException 捕获。
struct Vec2 {
    let x: Int64
    let y: Int64
    init(x: Int64, y: Int64) {
        this.x = x
        this.y = y
    }
    operator func -(): Vec2 { return Vec2(-x, -y) }
    operator func ()(d: Int64): Vec2 { return Vec2(x + d, y + d) }
}

class Counter <: ToString {
    var n: Int64
    init(n: Int64) {
        this.n = n
    }
    operator func **(e: UInt64): Int64 {
        var r = 1
        var i = 0u64
        while (i < e) {
            r = r * n
            i++
        }
        return r
    }
    operator func ()(x: Int64): Int64 { return n * x }
    public func toString(): String { return "C(${n})" }
}

struct Point {
    var x: Int64
    var y: Int64
    init(x: Int64, y: Int64) {
        this.x = x
        this.y = y
    }
}

main(): Int64 {
    // D8: `**` 运算符重载返回 Int64（而非把对象指针当底数）
    let c = Counter(5)
    println("pow ${c ** 3u64}")
    // D9: 调用运算符返回值不再被当 Unit 丢弃
    println("call-class ${c(4)}")
    let vec = Vec2(2, 3)
    let shifted = vec(10)
    println("call-struct ${shifted.x},${shifted.y}")
    // D10: struct 前缀 - （无参运算符，按值返回，不越界）
    let neg = -vec
    println("neg ${neg.x},${neg.y}")
    // D7: struct 进入数组/元组按值拷贝，修改源变量不影响元素
    var a = Point(1, 2)
    let arr = [a]
    a.x = 50
    println("container ${a.x} ${arr[0].x}")
    let tup = (a, 0)
    a.y = 77
    println("tuple ${a.y} ${tup[0].y}")
    // D16: Option.filter 与 Option<T>.None / Some 静态构造
    let opt: Option<Int64> = Some(5)
    println(opt.filter({ x: Int64 => x > 3 }))
    println(opt.filter({ x: Int64 => x > 9 }))
    println(Option<Int64>.None)
    println(Option<Int64>.Some(7))
    // D18: Float 除零走 IEEE 754（inf / NaN），不抛整数除零异常
    println(1.0 / 0.0)
    println(-1.0 / 0.0)
    println(0.0 / 0.0)
    // D19: checked 模式下 UInt64 溢出抛 OverflowException，可被 ArithmeticException 捕获
    var mx: UInt64 = UInt64.Max
    try {
        let over = mx + 1u64
        println("no-throw ${over}")
    } catch (e: ArithmeticException) {
        println("overflow-caught")
    }
    return 0
}
