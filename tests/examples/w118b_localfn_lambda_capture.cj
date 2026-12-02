// w118b：互斥分支同名局部函数各用各自闭包体；λ 直接调用按引用捕获可变变量
// （含 λ 体内局部函数穿透 λ 的 cell 写回外层）
main() {
    let a = 3
    var r = 0
    if (a > 2) {
        func f(x: Int64): Int64 {
            x + 10
        }
        r = f(a)
    } else {
        func f(x: Int64): Int64 {
            x - 10
        }
        r = f(a)
    }
    println(r)
    var total = 0
    let inc = { n: Int64 =>
        func add(x: Int64): Int64 {
            total = total + x
            total
        }
        add(n)
    }(4)
    println(inc)
    println(total)
    var acc = 1
    func nest(k: Int64): Int64 {
        func mid(x: Int64): Int64 {
            func inner(y: Int64): Int64 {
                acc = acc + y
                acc
            }
            inner(x) + acc
        }
        mid(k) + acc
    }
    println(nest(3))
    println(acc)
}
// 预期输出: 4
