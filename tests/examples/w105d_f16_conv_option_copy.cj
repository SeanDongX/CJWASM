// w105d: Float16 显式转换（half 舍入）+ Option Some 值语义载荷拷贝
interface I {
    func val(): Int64
}

struct Inner {
    var x: Int64
    init(x: Int64) {
        this.x = x
    }
}

struct P <: I {
    var inner: Inner
    init(inner: Inner) {
        this.inner = inner
    }
    public func val(): Int64 {
        inner.x
    }
}

main() {
    println(Float16(1.1f32).toString())
    println(Float16(1.1f64).toString())
    println(Float16(3).toString())
    println(Float16(70000).toString())
    println(Float16(-0.0f32).toString())
    let a: Float16 = 1.1
    println(a.toString())

    var p = P(Inner(1))
    let o: Option<I> = Some(p)
    p.inner.x = 9
    var r: Int64 = 0
    if (let Some(q) <- o) {
        r = q.val()
    }
    println(r.toString())

    // 末行输出整数，供系统测试预期值提取
    var ok = 0
    if (Float16(1.5f32) + Float16(2.25f32) == 3.75f16) { ok = ok + 1 }
    if (r == 1) { ok = ok + 1 }
    println(ok.toString())
}
// 预期输出: 2
