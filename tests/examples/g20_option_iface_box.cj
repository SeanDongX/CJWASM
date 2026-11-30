// 阶段 20a：Option<接口> Some 构造侧装箱（GC/proto）。
// 此前 `Some(<线性 struct 实现者>)` 在 proto 下把 i32 写进 `(ref null $GObject)`
// 槽 → 非法 wasm（阶段 18 收尾二进制可复现，非 19a 引入）。本阶段复用
// 16a/18a/19a 的 insert_cast_if_needed → `$IBox$<T>` 装箱：Some 的表示即该
// 非空装箱 ref（可空 `$GObject` 槽的子类型）。
// 覆盖：Option<I> = Some(struct 实现者) + match 取值调方法；None 分支；
//       ArrayList<I>.add(变量)（非字面量）装箱 + 读回。
// 默认 / --gc / --gc+proto 输出一致，且与 cjc 相同（7 + 1 + 3 = 11）。
import std.collection.*

interface I {
    func val(): Int64
}

struct P <: I {
    var x: Int64
    init(x: Int64) { this.x = x }
    public func val(): Int64 { return x }
}

main(): Int64 {
    var r = 0
    // 1) Option<接口> = Some(struct 实现者)，is Some + 取值调方法
    let o: Option<I> = Some(P(7))
    match (o) {
        case Some(v) => r = r + v.val()   // 7
        case None => ()
    }
    // 2) Option<接口> = None
    let n: Option<I> = None
    match (n) {
        case Some(_) => ()
        case None => r = r + 1            // +1 = 8
    }
    // 3) ArrayList<接口>.add(变量) 装箱 + 读回
    let p = P(3)
    let a = ArrayList<I>()
    a.add(p)
    r = r + a[0].val()                    // +3 = 11
    return r
}

// 预期输出: 11
