// w143b: String.lines()/runes()/iterator() 返回 Iterator<T> 回归示例
//
// cjc 1.0.5 的这三个成员返回 Iterator<…>（而非裸数组）。本示例覆盖：
// - lines() 的 for-in 迭代与 count()（消费式）；
// - iterator() 的逐字节迭代（多字节 UTF-8 拆分为字节）；
// - runes() 的 next() 与 toString()；
// - iterator().enumerate() 的 (Int64, UInt8) 元组迭代。
// 预期输出: 791
main(): Int64 {
    var sum: Int64 = 0

    // lines(): 行内容与行数。
    for (line in "ab\ncd".lines()) {
        sum += line.size
    }
    let ln = "x\ny\nz".lines()
    sum += ln.count() * 10

    // iterator(): 逐字节（"é" 为 0xC3 0xA9）。
    for (b in "aé".iterator()) {
        sum += Int64(b)
    }

    // runes(): next() 取 Rune 后转字符串长度。
    let rs = "abc".runes()
    sum += rs.next().getOrThrow().toString().size

    // iterator().enumerate(): (下标, 字节)。
    for ((i, b) in "ab".iterator().enumerate()) {
        sum += i * 100 + Int64(b)
    }

    println(sum)
    return sum
}
