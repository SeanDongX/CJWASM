// w124b：synchronized 块体内初始化无初值 let，其后闭包捕获应通过（5.6(16) 流敏感）
import std.sync.*

main() {
    let m = Mutex()
    let a: Int64
    let b: Int64
    synchronized(m) {
        (a, b) = (3, 4)
    }
    let f = { => println(a + b) }
    f()
}
// 预期输出: 7
