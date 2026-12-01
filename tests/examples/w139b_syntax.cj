// w139b 回归示例：命名实参构造重载解析 + 泛型约束运算符 + match 或模式合法子集。
// 参考输出（cjc 1.0.5 与本实现逐字节一致）：
// P
// I
// S
// false
// true
// true
// low
// hit
// rg
// any
// any

open class Parent {}
class Child <: Parent {}

class NamedBox {
    init(x!: Parent) { println("P") }
    init(x!: Child) { println("C") }
}

class TagBox {
    init(x!: Int64) { println("I") }
    init(y!: String) { println("S") }
}

func same<T>(a: T, b: T): Bool where T <: Equatable<T> {
    return a == b
}

func less<T>(a: T, b: T): Bool where T <: Comparable<T> {
    return a < b
}

func contains<T>(arr: Array<T>, v: T): Bool where T <: Equatable<T> {
    for (x in arr) {
        if (x == v) {
            return true
        }
    }
    return false
}

enum Color { Red | Green | Blue }
enum E { A(Int64) | B(Int64) }

func colorName(c: Color): String {
    match (c) {
        case Red | Green => "rg"
        case Blue => "b"
    }
}

func hit(e: E): String {
    match (e) {
        case A(1) | B(2) => "hit"
        case _ => "miss"
    }
}

func anyOpt(o: Option<Int64>): String {
    match (o) {
        case Some(_) | None => "any"
    }
}

func lowOrHigh(n: Int64): String {
    match (n) {
        case 1 | 2 | 3 => "low"
        case _ => "hi"
    }
}

main(): Unit {
    let p: Parent = Parent()
    NamedBox(x: p)
    TagBox(x: 1)
    TagBox(y: "s")
    println(same(1, 2))
    println(same(1, 1))
    println(less(1, 2))
    println(lowOrHigh(2))
    println(hit(A(1)))
    println(colorName(Color.Green))
    println(anyOpt(Some(1)))
    println(anyOpt(None))
}
