// w132c: 元组解构/赋值、闭包与循环控制的正向回归
func pair(): (Int64, Int64) { (7, 8) }

class Acc {
    var total: Int64 = 0
    func add(v: Int64): Unit { total += v }
}

main() {
    var (a, b) = pair()
    (a, b) = (b, a)
    println("${a} ${b}")
    var ((x, y), z) = ((1, 2), 3)
    ((x, y), z) = ((x + 10, y + 10), z + 10)
    println("${x} ${y} ${z}")
    var sum = 0
    for (i in 0..5) {
        if (i == 2) { continue }
        sum += i
    }
    var k = 0
    do {
        k += 1
    } while (k < 3)
    let acc = Acc()
    acc.add(sum + k)
    println("${sum} ${k} ${acc.total}")
    let add5 = { v: Int64 => v + 5 }
    println(add5(acc.total))
}
// 预期输出: 16
