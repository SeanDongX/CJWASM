// w88b: 可选链字段自增与读取（m?.x：Option<字段值>）
class S { var x = 0 }
main() {
    var m: ?S = S()
    m?.x++
    println(m?.x ?? 9)
}
// 预期输出: 1
