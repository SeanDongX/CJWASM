// w138c 回归示例：泛型实参推断（字面量/数组/λ/命名实参/嵌套调用/泛型类构造）
// + match 或模式（常量/枚举常量并列）。
// 参考输出（cjc 1.0.5 与本实现逐字节一致）：
// 5
// s
// 6
// ab!
// 1
// x
// 9
// 9
// p
// k
// 42
// hi
// small
// plain
// 20

func id<T>(x: T): T {
    x
}

func pair<A, B>(a: A, b: B): (A, B) {
    (a, b)
}

func first<T>(a: Array<T>): T {
    a[0]
}

func apply<T>(x: T, f: (T) -> T): T {
    f(x)
}

func named<T>(a!: T, b!: T): T {
    a
}

func wrap<T>(x: T): Array<T> {
    [x]
}

class Box<T> {
    var value: T
    init(v: T) {
        value = v
    }
    func get(): T {
        value
    }
}

enum Color {
    | Red
    | Green
    | Blue
}

func kind(n: Int64): String {
    match (n) {
        case 1 | 2 | 3 => "small"
        case _ => "big"
    }
}

func colorName(c: Color): String {
    match (c) {
        case Red | Green => "plain"
        case Blue => "blue"
    }
}

func score(n: Int64): Int64 {
    let s = match (n) {
        case 0 | 1 => 10
        case 2 | 3 => 20
        case _ => 30
    }
    s * 2
}

main() {
    // 泛型函数：字面量推断
    println(id(5))
    println(id("s"))
    // 泛型函数：无标注 λ 推断（String 形参）
    println(apply(3, { x => x * 2 }))
    println(apply("ab", { s => s + "!" }))
    // 泛型函数：命名实参（乱序）
    println(named(a: 1, b: 2))
    println(named(b: "y", a: "x"))
    // 泛型函数：数组实参与元组返回
    println(first([9, 8]))
    let p = pair(9, "p")
    println(p[0])
    println(p[1])
    // 泛型函数：嵌套调用返回类型推断
    let w = id(wrap("k"))
    println(w[0])
    // 泛型类：隐式构造 Int64 / String 实例
    let b = Box(42)
    println(b.get())
    let s = Box("hi")
    println(s.get())
    // match 或模式：常量并列 / 枚举常量并列 / match 作值
    println(kind(2))
    println(colorName(Red))
    println(score(1))
}
