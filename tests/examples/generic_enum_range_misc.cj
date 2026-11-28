// batch-58 w58c 回归：泛型约束 / 泛型 struct 字段 / 枚举 static func /
// 嵌套数组下标 / Range 值 / 短路求值。全部输出与 cjc 1.0.5 字节一致。
// 预期输出: 0

import std.collection.*

interface Named {
    func name(): String
    func id(): Int64
}

class Dog <: Named {
    public func name(): String {
        return "dog"
    }
    public func id(): Int64 {
        return 7
    }
}

func show<T>(x: T): String where T <: Named {
    return "${x.name()}#${x.id()}"
}

func pick<T>(a: T, b: T): T where T <: Named {
    if (a.id() > b.id()) {
        return a
    }
    return b
}

struct Pair<T> {
    let a: T
    let b: T
    init(a: T, b: T) {
        this.a = a
        this.b = b
    }
    func first(): T {
        return a
    }
    func second(): T {
        return b
    }
}

enum Color {
    | Red
    | Green
    | Blue
    func code(): Int64 {
        match (this) {
            case Red => 0
            case Green => 1
            case Blue => 2
        }
    }
    static func all(): Int64 {
        return 3
    }
}

func side(tag: String): Bool {
    println(tag)
    return true
}

func falsy(tag: String): Bool {
    println(tag)
    return false
}

main(): Int64 {
    // D10：where T <: 接口 的泛型函数内调用接口方法
    println(show(Dog()))
    println(pick(Dog(), Dog()).name())

    // D11：泛型 struct 的 String 字段及其方法
    let p = Pair<String>("x", "y")
    println(p.first())
    println(p.second())
    println(p.a)

    // D12：枚举 static func
    println(Color.all())
    println(Color.Green.code())

    // D13：嵌套数组多级下标读写（字面量构造，隔离 lambda 因素）
    let grid = [[0, 0, 0], [0, 0, 0], [0, 0, 0]]
    grid[1][2] = 9
    println(grid[1][2])
    println(grid[0][0])
    println(grid[2][1])

    // D14：HashMap<String, ArrayList<Int64>> 的链式下标
    let m = HashMap<String, ArrayList<Int64>>()
    m["a"] = ArrayList<Int64>()
    let la = m["a"]
    la.add(1)
    la.add(2)
    println(m["a"].size)
    println(m["a"][1])

    // D16：Range 值语义
    let r = 0..5
    println(r.isEmpty())
    var sum = 0
    for (i in r) {
        sum = sum + i
    }
    println(sum)
    let inc = 1..=5
    var c = 0
    for (i in inc) {
        c = c + 1
    }
    println(c)
    let stepped = 0..10:2
    var sc = 0
    for (i in stepped) {
        sc = sc + 1
    }
    println(sc)

    // D18：&& / || 短路求值（RHS 含副作用，不应执行）
    if (falsy("C") && side("D")) {
        println("bad")
    }
    if (side("E") || side("F")) {
        println("or")
    }
    return 0
}
