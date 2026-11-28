// w69c: 泛型嵌套字段布局 / UInt64 逻辑右移与 checked 转换 /
// 多参数下标运算符 / 一元 ! 重载 / abs(Int64) / Rune(Int64).toString 回归
import std.math.*

struct Pair<A, B> {
    let first: A
    let second: B
    init(a: A, b: B) { first = a; second = b }
}

struct Box<T> {
    let p: Pair<T, T>
    let tag: String
    init(p: Pair<T, T>, tag: String) {
        this.p = p
        this.tag = tag
    }
}

class Flag {
    let v: Bool
    init(v: Bool) { this.v = v }
    public operator func !(): Flag { return Flag(!v) }
    public func get(): Bool { return v }
}

class Matrix {
    var d: Array<Int64> = [1, 2, 3, 4, 5, 6, 7, 8, 9]
    public operator func [](i: Int64, j: Int64): Int64 {
        return d[i * 3 + j]
    }
}

main(): Int64 {
    // D8：泛型 struct 内嵌泛型字段（Box<Int64>.p: Pair<Int64,Int64>）
    let b = Box<Int64>(Pair<Int64, Int64>(3, 4), "w")
    println(b.p.first)
    println(b.p.second)
    println(b.tag)

    // D9：UInt64 逻辑右移 + Int64↔UInt64 checked 转换
    let one: UInt64 = 1
    println((one << 63) >> 63)
    let u: UInt64 = 0xF0F0
    println(u >> 4)
    let negs: Array<Int64> = [-1]
    try {
        println(UInt64(negs[0]))
    } catch (e: Exception) {
        println("neg-to-uint-threw")
    }
    let bigs: Array<UInt64> = [0xFFFFFFFFFFFFFFFF]
    try {
        println(Int64(bigs[0]))
    } catch (e: Exception) {
        println("big-to-int-threw")
    }
    let smalls: Array<UInt64> = [42]
    println(Int64(smalls[0]))

    // D12：多参数下标运算符
    let m = Matrix()
    println(m[0, 0])
    println(m[1, 2])
    println(m[2, 1])

    // D13：一元 ! 重载结果带出
    println((!Flag(true)).get())
    println((!Flag(false)).get())
    println((!(!Flag(true))).get())

    // D10：abs 的整数重载返回整数
    println(abs(-5))
    println(abs(5))

    // D11：Rune(Int64).toString 按字符输出
    println(Rune(97 + 1).toString())
    println(Rune(65).toString())

    return 0
}
