import std.convert.*

// w62c 回归：std.convert 的 Int64/Float64.parse（D1）与元组解构 pattern 的
// where 守卫（D8）。非法串抛 IllegalArgumentException，经类型化 catch 捕获。
main(): Int64 {
    let a = Int64.parse("123")
    let b = Int64.parse("-45")
    let f = Float64.parse("2.5")

    // D8：元组解构 pattern + where 守卫（标量 where 正常，元组此前被忽略）
    let p = (3, 4)
    var eq = 0
    match (p) {
        case (x, y) where x == y => eq = 1
        case (x, y) => eq = 0
    }
    var eq2 = 0
    let q = (5, 5)
    match (q) {
        case (x, y) where x == y => eq2 = 1
        case (x, y) => eq2 = 0
    }

    // D1：非法串 / 空串抛 IllegalArgumentException（类型化 catch）
    var caught = 0
    try {
        let _ = Int64.parse("abc")
    } catch (e: IllegalArgumentException) {
        if (e.message.size > 0) {
            caught = 1
        }
    }

    println("a=${a} b=${b} f=${f} eq=${eq} eq2=${eq2} caught=${caught}")
    // 预期输出: 123
    return a
}
