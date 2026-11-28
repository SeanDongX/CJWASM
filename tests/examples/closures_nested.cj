// w58b 回归：局部函数与闭包 / 嵌套 λ / match-in-match
// cjc 1.0.5 可编译；stdout 与 cjwasm 一致，main 返回 0。

class Counter {
    var n: Int64 = 0
    func inc() {
        n = n + 1
    }
}

class Box {
    let f: (Int64) -> Int64
    init(f: (Int64) -> Int64) {
        this.f = f
    }
    func apply(x: Int64): Int64 {
        return f(x)
    }
}

// D5：局部函数捕获外层参数
func useParam(n: Int64): Int64 {
    func twice(): Int64 {
        return n * 2
    }
    return twice() + n
}

// D6：局部函数捕获 let 并作为函数值返回
func makeConst(base: Int64): (Int64) -> Int64 {
    let b = base
    func add(x: Int64): Int64 {
        return b + x
    }
    return add
}

// D6：局部函数捕获可变 var 并直接调用（修改回写外层）
func direct(): Int64 {
    var acc = 100
    func bump(x: Int64): Int64 {
        acc = acc + x
        return acc
    }
    let r1 = bump(1)
    let r2 = bump(2)
    return r1 * 1000 + r2
}

// D4：递归局部函数
func fact(n: Int64): Int64 {
    func fac(x: Int64): Int64 {
        if (x <= 1) {
            return 1
        }
        return x * fac(x - 1)
    }
    return fac(n)
}

// D13：嵌套 λ，内层捕获外层 λ 形参
func nested2d(): Int64 {
    let a = Array<Array<Int64>>(3, { i: Int64 => Array<Int64>(3, { j: Int64 => i * 3 + j }) })
    return a[1][2] + a[2][1] + a[0][0]
}

// match-in-match（通用）
func mimm(x: Int64): Int64 {
    return match (x) {
        case 1 => match (x + 1) {
            case 2 => 30
            case _ => 31
        }
        case _ => 32
    }
}

// match-in-match 作为循环体内语句（结果被丢弃，需栈平衡）
func mimmLoop(n: Int64): Int64 {
    var s = 0
    for (i in 0..n) {
        match (i) {
            case 1 => s = s + match (n) { case 1 => 100 case _ => 1 }
            case _ => s = s + 10
        }
    }
    return s
}

// match-in-match 作为 if 分支体
func mimmIf(x: Int64): Int64 {
    let z = if (x > 0) {
        match (x) {
            case 1 => 40
            case _ => 41
        }
    } else {
        match (x) {
            case 0 => 42
            case _ => 43
        }
    }
    return z
}

main(): Int64 {
    // D8：块体 λ（含局部 let）
    let h = { =>
        let k = 2
        k * 10
    }
    let q = { x: Int64 =>
        let y = x + 1
        y * 2
    }
    let r = { => 7 }
    println(h() + q(4) + r())

    // D7：闭包捕获 class 引用并调用其方法
    let c = Counter()
    let inc2 = { =>
        c.inc()
        c.n
    }
    inc2()
    inc2()
    println(c.n)

    // D9：闭包存入 class 字段后经方法调用
    let b = Box({ x: Int64 => x - 1 })
    println(b.apply(5))

    println(fact(5))
    println(useParam(7))
    let g = makeConst(100)
    println(g(1))
    println(direct())
    println(nested2d())
    println(mimm(1))
    println(mimm(9))
    println(mimmLoop(4))
    println(mimmIf(1))
    println(mimmIf(-3))
    return 0  // 预期输出: 0
}
