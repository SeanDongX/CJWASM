// w103a：线性默认路径「接口默认方法 + 多实现者」静态误派发修复。
// struct Sq 不覆写默认方法 f，应走 I.f（100）；struct Rect 覆写 f（返回 w）。
// 此前 struct 未登记接口 supers，Sq 不产生派发候选，唯一候选 Rect.f 被静态直调，
// 读取 Sq 载荷得 7。修复后按运行期 type-id 派发。DK 实现子接口 J（J 覆写默认
// f → 200），未覆写者同样应走 J 的默认体。cjc 1.0.5 可编译，stdout 逐字节一致。
interface I {
    func f(): Int64 { return 100 }
}

interface J <: I {
    func f(): Int64 { return 200 }
    func g(): Int64 { return 7 }
}

struct Sq <: I {
    let s: Int64
    init(s: Int64) { this.s = s }
    // 不覆写 f：应走 I.f → 100
}

struct Rect <: I {
    var w: Int64
    init(w: Int64) { this.w = w }
    public func f(): Int64 { return w }
}

struct DK <: J {
    let k: Int64
    init(k: Int64) { this.k = k }
    // 不覆写 f/g：应走 J 的默认体（f → 200，g → 7）
}

main(): Int64 {
    let a: I = Sq(7)
    let b: I = Rect(5)
    let c: I = DK(9)
    println(a.f())
    println(b.f())
    println(c.f())
    let dj: J = DK(3)
    println(dj.g())
    // 多实现者的数组派发：100 + 2 + 200 = 302
    let xs: Array<I> = [Sq(1), Rect(2), DK(4)]
    var sum = 0
    for (x in xs) {
        sum += x.f()
    }
    println(sum)
    return a.f() + b.f()
}

// 预期输出: 105
