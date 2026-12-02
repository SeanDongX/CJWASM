// w136b：自定义 Iterator<T>/Iterable<T> 的 for-in（iterator()/next() 协议）
// 与 Option 尾分支隐式提升、小写类型名构造调用的回归示例。
// 语义依据 cjc 1.0.5 实测（conformance 04_05_01 a07/a08/a09_02）。

class myIterator <: Iterator<Int64> {
    var start: Int64
    let end: Int64
    init(start: Int64, end: Int64) {
        this.start = start
        this.end = end
    }
    public func next(): Option<Int64> {
        if (start <= end) { start++; start - 1 } else { None }
    }
}

class Iter <: Iterable<Int64> {
    var iter: myIterator
    init(start: Int64, end: Int64) {
        iter = myIterator(start, end)
    }
    public func iterator(): Iterator<Int64> {
        this.iter
    }
}

class lowercaseBox {
    var v: Int64
    init(v: Int64) { this.v = v }
    public func get(): Int64 { v }
}

func pick(c: Bool): Option<Int64> {
    if (c) { 7 } else { None }
}

main() {
    // 1) Iterable<T>：for-in 调用一次 iterator()，逐个 next() 直到 None
    var s1 = 0
    for (x in Iter(1, 3)) { s1 += x }
    println("iterable=${s1}")          // 6

    // 2) 直接实现 Iterator<T> + where 守卫
    var s2 = 0
    for (x in myIterator(1, 4) where x % 2 == 0) { s2 += x }
    println("guard=${s2}")             // 6

    // 3) 小写类型名构造调用
    let b = lowercaseBox(9)
    println("lowercase=${b.get()}")    // 9

    // 4) Option 尾 if 表达式（裸 T 分支 + None 分支）
    println("some=${pick(true)}")      // Some(7)
    println("none=${pick(false)}")     // None

    // 5) 接口类型局部变量承接用户迭代器
    let it: Iterator<Int64> = myIterator(1, 2)
    var s3 = 0
    for (x in it) { s3 += x }
    println("local=${s3}")             // 3

    println("PASS")
    // 预期输出: PASS
}
