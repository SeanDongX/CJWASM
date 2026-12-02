// w141a: 内建 String 方法签名矩阵 + Iterator.count() 消费式语义回归
//
// 覆盖：
// - String 合法签名（removePrefix/removeSuffix、trim 家族、startsWith/endsWith、
//   indexOf(String/UInt8)、replace、split(1/2 参)、get、count、compare、isEmpty、
//   toAsciiLower、toArray/toRuneArray 等）；
// - Iterator.count() 的 cjc 1.0.5 消费式语义：耗尽剩余元素后返回个数，
//   再次调用返回 0（内建迭代器三元组与用户 Iterator 实现者均如此）。
class MyIter <: Iterator<Int64> {
    var i = 0
    public func next(): Option<Int64> {
        if (i < 3) {
            i++
            return Some(i)
        }
        return None
    }
}

main(): Int64 {
    let s = "hello world"
    println(s.removePrefix("hello ").removeSuffix("d"))
    println(s.trimAscii().size)
    println("  x  ".trimStart().size)
    println("xxabc".trimStart([r'x']))
    println("abcxx".trimEnd([r'x']))
    println("abc".startsWith("ab"))
    println("abc".endsWith("bc"))
    println("abc".indexOf("bc"))
    println("abc".indexOf(UInt8(98)))
    println("a-b-c".replace("-", "+"))
    println("a,b,c".split(",").size)
    println("a,b,c".split(",", 1).size)
    println("abc".get(0))
    println("aaa".count("a"))
    println("abc".compare("abd"))
    println("".isEmpty())
    println("ABC".toAsciiLower())
    println("abc".toRuneArray().size)

    // 内建三元组迭代器：count() 消费，随后再次 count() 为 0
    let it = [1, 2, 3].iterator()
    println(it.count())
    println(it.count())

    // 枚举迭代器同样消费
    let e = [1, 2].iterator().enumerate()
    println(e.count())
    println(e.count())

    // 接口类型用户迭代器：按 next() 消费计数
    let u: Iterator<Int64> = MyIter()
    println(u.count())
    println(u.count())

    // 直接类类型用户迭代器
    let v = MyIter()
    println(v.count())

    0
}

// 预期输出: 0
