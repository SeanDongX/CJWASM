// w135b 回归示例：局部 const 类型、static const 成员、mut 接收者、
// 非 mut 函数经 class 引用写、Range 变量切片 step 校验。
class Vals {
    static const SCALE: Int64 = 6 * 7
    static const BUF: VArray<Int64, $2> = [3, 4]
}

struct Counter {
    var value: Int64 = 0
    mut func inc() { value += 1 }
}

class Ref { var n: Int64 = 0 }

struct Holder {
    var c: Counter = Counter()
    let r: Ref = Ref()
    func touchRef() { r.n += 1 }
}

main() {
    const S: String = "ab"
    const T = "cd" + "ef"
    println(S + T)
    println(Vals.BUF.size)

    var h = Holder()
    h.c.inc()
    h.touchRef()
    println(h.c.value)
    println(h.r.n)

    let a = [0, 1, 2, 3, 4, 5]
    let r = 1..4
    println(a[r].size)
    try {
        let bad = 1..5:2
        println(a[bad].size)
    } catch (e: IllegalArgumentException) {
        println(e.message)
    }
    println(Vals.SCALE)
}
// 预期输出: 42
