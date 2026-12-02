// w116a 回归：隐式静态泛型方法（变量/构造转换实参）+ 元组元素 Option<T> 载荷绑定。
// 1) `Wrap<String>.wrap(n)` / `wrap(Int64(5))` 的方法级类型实参由实参类型推断，
//    返回 Wrap<Int64>（修复前调用点按类级实参误判，字段读零值）；
// 2) 元组 (Int64, Option<String>) 的 `case (n, Some(s))` 载荷按元素内层类型 T
//    绑定（修复前 String 载荷被当 Int64，打印指针垃圾）。
// 预期输出: 0
struct Wrap<T> {
    Wrap(let v: T) {}
    static func wrap<U>(x: U): Wrap<U> { return Wrap<U>(x) }
}

class CWrap<T> {
    CWrap(let v: T) {}
    static func wrap<U>(x: U): CWrap<U> { return CWrap<U>(x) }
}

func firstOf(t: (Int64, Option<String>)): String {
    match (t) {
        case (_, Some(s)) => s
        case (_, None) => "none"
    }
}

main(): Int64 {
    let n: Int64 = 4
    let a = Wrap<String>.wrap(n)
    println(a.v)
    let b = Wrap<String>.wrap(Int64(5))
    println(b.v)
    let c = CWrap<String>.wrap(n)
    println(c.v)

    let t: (Int64, Option<String>) = (7, Some("v"))
    match (t) {
        case (num, Some(s)) => println("${num} ${s}")
        case (num, None) => println("${num} none")
    }
    let (tn, topt) = t
    println("${tn} ${topt.isSome()} ${topt.getOrThrow()}")
    println(firstOf(t))
    let t2: (Option<String>, Int64) = (Some("w"), 8)
    match (t2) {
        case (Some(s), num) => println("${s} ${num}")
        case (None, num) => println("none ${num}")
    }

    let r: Any = 1..3
    match (r) {
        case rg: Range<Int64> =>
            var s = 0
            for (i in rg) { s = s + i }
            println(s)
        case _ => println("no")
    }
    return 0
}
