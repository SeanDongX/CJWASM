// 预期输出: 0
// w65a: 模式匹配细则 —— D3 类型模式（Any 装箱 + 运行期 tag/RTTI 判别，含 Float64/Bool/
//       Rune/自定义 class/子类匹配父类）、D4 枚举 pattern where 守卫、D5 嵌套 Option 载荷、
//       D6 Rune 常量模式、D20 局部枚举变体名遮蔽 core Option。

// D4：枚举载荷 pattern 的 where 守卫
enum Shape {
    | Circle(Int64)
    | Rect(Int64, Int64)
}

func describe(s: Shape): String {
    match (s) {
        case Circle(r) where r > 10 => "big-circle ${r}"
        case Circle(r) => "circle ${r}"
        case Rect(w, h) where w == h => "square ${w}"
        case Rect(w, h) => "rect ${w}x${h}"
    }
}

// D20：局部枚举 Opt 的 Some/None 不得遮蔽主体类型 Option<...> 的模式名
enum Opt {
    | None
    | Some(Int64)
}

func depth(o: Opt): String {
    match (o) {
        case Some(x) where x > 5 => "deep ${x}"
        case Some(x) => "shallow ${x}"
        case None => "opt-none"
    }
}

// D5：嵌套 Option 载荷
func nest(o: Option<Option<Int64>>): String {
    match (o) {
        case Some(Some(x)) => "some-some ${x}"
        case Some(None) => "some-none"
        case None => "none"
    }
}

// D6：Rune 常量模式 + 绑定守卫
func sign(n: Int64): String {
    match (n) {
        case x where x < 0 => "neg ${x}"
        case x where x == 0 => "zero"
        case x => "pos ${x}"
    }
}

func rune(r: Rune): String {
    match (r) {
        case r'a' => "alpha"
        case r'b' => "beta"
        case _ => "other"
    }
}

// D3：类型模式（Any 主体）
open class Animal {
    public var n: Int64
    init(n: Int64) { this.n = n }
    public open func name(): String { "animal" }
}

class Dog <: Animal {
    init(n: Int64) { super(n) }
    public override func name(): String { "dog" }
}

func classify(v: Any): String {
    match (v) {
        case i: Int64 where i > 100 => "big-int ${i}"
        case i: Int64 => "int ${i}"
        case s: String => "str ${s}"
        case f: Float64 => "float ${f}"
        case b: Bool => "bool ${b}"
        case r: Rune => "rune ${r}"
        case d: Dog => "dog ${d.name()} ${d.n}"
        case a: Animal => "animal ${a.name()} ${a.n}"
        case _ => "other"
    }
}

main(): Int64 {
    // D4
    println(describe(Circle(3)))
    println(describe(Circle(30)))
    println(describe(Rect(4, 4)))
    println(describe(Rect(2, 5)))

    // D20
    println(depth(Some(9)))
    println(depth(Some(2)))
    println(depth(None))

    // D5
    println(nest(Some(Some(42))))
    let inner_none: Option<Int64> = None
    println(nest(Some(inner_none)))
    println(nest(None))

    // D6
    println(rune(r'a'))
    println(rune(r'b'))
    println(rune(r'z'))
    println(sign(-3))
    println(sign(0))
    println(sign(8))

    // D3
    println(classify(7))
    println(classify(200))
    println(classify("ab"))
    println(classify(2.5))
    println(classify(true))
    println(classify(r'z'))
    println(classify(Dog(3)))
    println(classify(Animal(4)))

    return 0
}
