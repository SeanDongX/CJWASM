// w117b 回归：局部函数可声明在表达式内嵌块（if/match/try）与 λ 体内，并被提升；
// 捕获同一块内声明的变量按引用/值正确传递。修复前这些 func 从未被提升，
// 调用点解析为空（输出 Unit）或读取未初始化闭包槽（打印垃圾）。
main() {
    var total = 0
    if (total >= 0) {
        var inner = 1
        func bump() {
            inner = inner + 1
            total = total + inner
        }
        bump()
        bump()
    }
    let r = match (2) {
        case 2 =>
            var off = 100
            func add(k: Int64): Int64 {
                off = off + k
                off
            }
            add(1) + add(2)
        case _ => 0
    }
    println(total)
    println(r)
    let f: (Int64) -> Int64 = { k =>
        func sq(v: Int64): Int64 {
            v * v
        }
        sq(k) + 1
    }
    println(f(4))
    func makeAdder(b: Int64): (Int64) -> Int64 {
        func add2(v: Int64): Int64 {
            v + b
        }
        return add2
    }
    println(makeAdder(7)(5))
}
// 预期输出: 12
