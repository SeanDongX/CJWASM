// w67c：泛型/运算符组合回归
//  - D8  泛型类 operator < 在 ArrayList 元素比较／插入排序中正确派发（不取反）
//  - D9  extend<T> Array<T> where T <: Addable<T> 的 this[i] 读取按元素布局
//  - D14 柯里化 zip(b)(a) 返回可迭代的 (T, R) 序列（不触发间接调用 trap）
//  - D15 Array<Array<T>>.flatten() 展开内层数组
import std.collection.*

interface Lessable<T> {
    operator func <(o: T): Bool
}

class IntCmp <: Lessable<IntCmp> {
    var v: Int64
    init(v: Int64) { this.v = v }
    public operator func <(o: IntCmp): Bool { return v < o.v }
}

class Ver<T> where T <: Lessable<T> {
    let major: T
    let minor: T
    init(a: T, b: T) { major = a; minor = b }
    operator func <(o: Ver<T>): Bool {
        if (major < o.major) { return true }
        if (o.major < major) { return false }
        return minor < o.minor
    }
}

interface Addable<T> {
    operator func +(o: T): T
}

class Acc <: Addable<Acc> {
    var v: Int64
    init(v: Int64) { this.v = v }
    public operator func +(o: Acc): Acc { return Acc(v + o.v) }
}

extend<T> Array<T> where T <: Addable<T> {
    func sumWhere(): T {
        var acc = this[0]
        for (i in 1..this.size) {
            acc = acc + this[i]
        }
        return acc
    }
}

main(): Int64 {
    // D8：泛型类 operator <（经 ArrayList 动态下标比较）
    let xs = ArrayList<Ver<IntCmp>>([
        Ver<IntCmp>(IntCmp(2), IntCmp(1)),
        Ver<IntCmp>(IntCmp(1), IntCmp(9)),
        Ver<IntCmp>(IntCmp(1), IntCmp(2))
    ])
    let n = xs.size
    for (i in 1..n) {
        var j = i
        while (j > 0 && xs[j] < xs[j - 1]) {
            let tmp = xs[j]
            xs[j] = xs[j - 1]
            xs[j - 1] = tmp
            j = j - 1
        }
    }
    for (v in xs) {
        println("${v.major.v}.${v.minor.v}")
    }

    // D9：泛型 extend on Array<T>（this[i] 读取）
    let ys: Array<Acc> = [Acc(4), Acc(5), Acc(6)]
    println(ys.sumWhere().v)
    let zs: Array<Acc> = [Acc(7)]
    println(zs.sumWhere().v)

    // D14：柯里化 zip(b)(a)
    let a: Array<Int64> = [1, 2, 3]
    let b: Array<String> = ["x", "y", "z"]
    for ((num, s) in zip(b)(a)) {
        println("${num}${s}")
    }

    // D15：flatten（Array<Array<Int64>>）
    let nested: Array<Array<Int64>> = [[1, 2], [3], [4, 5, 6]]
    let flat = nested.flatten()
    var cnt = 0
    var sum = 0
    for (x in flat) {
        cnt = cnt + 1
        sum = sum + x
    }
    println("${cnt} ${sum}")
    return 0
}
// 预期输出: 0
