// w137b：泛型用户 Iterator<T> for-in（单态实参代入）+ 小写类型名前向引用
// 构造 + 非迭代器用户类型 for-in 拒收面的回归示例。
// 语义依据 cjc 1.0.5 实测；被拒收形态见 .compat-run/diff-findings/probes/b137b_n*。

class GIntIter<T> <: Iterator<T> {
    var n: Int64
    var cur: T
    init(k: T) {
        n = 2
        cur = k
    }
    public func next(): Option<T> {
        if (n > 0) { n--; cur } else { None }
    }
}

class GStrIter<T> <: Iterator<T> {
    var n: Int64 = 3
    var cur: T
    init(c: T) { cur = c }
    public func next(): Option<T> {
        if (n > 0) { n--; Some(cur) } else { None }
    }
}

class GFloatIter<T> <: Iterator<T> {
    var n: Int64 = 2
    var cur: T
    init(c: T) { cur = c }
    public func next(): Option<T> {
        if (n > 0) { n--; Some(cur) } else { None }
    }
}

main() {
    // 1) 泛型 Iterator<Int64>：循环变量按单态实参代入为 Int64
    var s1 = 0
    for (x in GIntIter<Int64>(3)) { s1 += x }
    println("generic_i64=${s1}")          // 6

    // 2) 泛型 Iterator<String>：指针载荷
    var out = ""
    for (x in GStrIter<String>("hi")) { out += x }
    println("generic_str=${out}")         // hihihi

    // 3) 泛型 Iterator<Float64>：f64 载荷
    var f = 0.0
    for (x in GFloatIter<Float64>(1.5)) { f += x }
    println("generic_f64=${f}")           // 3.000000

    // 4) 泛型迭代器先绑定局部变量
    let g = GIntIter<Int64>(7)
    var s2 = 0
    for (y in g) { s2 += y }
    println("generic_local=${s2}")        // 14

    // 5) where 守卫对泛型循环变量做算术
    var s3 = 0
    for (x in GIntIter<Int64>(2) where x % 2 == 0) { s3 += x }
    println("generic_guard=${s3}")        // 4

    // 6) 声明在 main 之后的小写 struct / class / 泛型迭代器前向引用
    let p = pt2(2, 3)
    println("forward_struct=${p.a * p.b}") // 6
    let q = point2(5)
    println("forward_class=${q.x}")        // 5
    var s4 = 0
    for (x in genit2<Int64>(2)) { s4 += x }
    println("forward_iter=${s4}")          // 4

    // 7) 内建 for-in 不受影响
    var s5 = 0
    for (x in [1, 2, 3]) { s5 += x }
    for (c in "ab") { s5 += Int64(c) }
    for (i in 0..2) { s5 += i }
    println("builtin=${s5}")               // 202
}

struct pt2 {
    var a: Int64
    var b: Int64
    init(x: Int64, y: Int64) {
        a = x
        b = y
    }
}

class point2 {
    var x: Int64
    init(a: Int64) { x = a }
}

class genit2<T> <: Iterator<T> {
    var n: Int64
    var cur: T
    init(k: T) {
        n = 2
        cur = k
    }
    public func next(): Option<T> {
        if (n > 0) { n--; Some(cur) } else { None }
    }
}
