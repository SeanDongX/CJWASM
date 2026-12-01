// w135c 探底 LIII 回归示例：for-in where 守卫（逐元素过滤）+ 转换链。
// cjc 1.0.5 与 cjwasm stdout 逐字节一致。
var evals = 0

func isEven(x: Int64): Bool {
    evals++
    x % 2 == 0
}

main() {
    var total = 0
    // Range 守卫：只累加偶数 0+2+4+6
    for (x in 0..7 where x % 2 == 0) {
        total += x
    }
    println(total) // 12

    // 守卫中的副作用函数每个元素调用一次（7 个元素）
    var acc = 0
    for (x in 0..7 where isEven(x)) {
        acc += x
    }
    println("${acc} ${evals}") // 12 7

    // 字符串按 UTF-8 字节迭代 + 守卫；continue/break 与守卫共存
    var bytes = 0
    for (c in "hello" where c > 100) {
        if (c == 108) { continue }
        bytes += Int64(c)
    }
    println(bytes) // 104 + 101 + 111 = 316

    // 元组解构 + 守卫
    let pairs = [(1, 10), (2, 20), (3, 30)]
    var sum = 0
    for ((a, b) in pairs where a >= 2) {
        sum += b
    }
    println(sum) // 50

    // 守卫全不匹配时零次迭代
    for (x in [1, 2, 3] where x > 99) {
        total += 1000
    }
    println(total) // 12

    // 多跳数值转换链：Int64 -> Float64 -> Int64，以及向零截断
    let a: Int64 = 65
    println(Int64(Float64(a))) // 65
    println(Int64(-2.9)) // -2
    println(Int32(UInt16(65535))) // 65535
}
