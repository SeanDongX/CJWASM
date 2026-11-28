// w69d: 字符串/容器细节（D14 isEmpty、D15 UTF-8 toRuneArray/切片边界、
// D18 HashMap.toArray/Array.map、D19 HashMap 插入序迭代）
//
// cjc 1.0.5 语义要点：
//   - "" .isEmpty() == true
//   - String.toRuneArray() 按 UTF-8 逐 Rune 解码，size 为 Rune 数
//   - s[a..b] 为字节切片，起点/终点须落在 UTF-8 字符边界，否则抛
//     IllegalArgumentException（"Invalid utf8 byte sequence."）
//   - HashMap.toArray().size == 元素数
//   - Array.map(λ) 结果长度 == 源长度
//   - HashMap 的 for-in 按插入序迭代

import std.collection.*

main(): Int64 {
    // D14：空串判空
    println("".isEmpty())
    println("x".isEmpty())

    // D15：UTF-8 Rune 数组与字节切片
    let s = "a\u{4e2d}b"
    println(s.size)
    let rs: Array<Rune> = s.toRuneArray()
    println(rs.size)
    for (r in rs) {
        println(r.toString())
    }
    println(String(rs))
    try {
        println(s[1..3])
    } catch (e: IllegalArgumentException) {
        println("bad-slice")
    }

    // D18：HashMap.toArray 尺寸 / Array.map
    let m = HashMap<String, Int64>()
    m["b"] = 2
    m["a"] = 1
    m["c"] = 3
    println(m.toArray().size)
    let a = [1, 2, 3]
    let sq = a.map({ x: Int64 => x * x })
    println(sq.size)
    for (x in sq) {
        println(x)
    }

    // D19：HashMap 插入序迭代
    for ((k, v) in m) {
        println("${k}=${v}")
    }
    return 0
}

// 预期输出: 0
