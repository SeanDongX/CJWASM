// 阶段 19a：自动 proto 前置的另三处接口承载点装箱（STAGE18_EVALUATION §1.2）。
// 1) 构造器实参：init 重载消歧失败（NO-SIG 回退）时，接口形参位收到线性
//    struct 实现者，此前直接传入 i32 → proto 下非法 wasm。
// 2) 静态接口字段写 `C.item = P(..)`（目标 CHIRLValue::Global）。
// 3) `ArrayList<接口>` 元素写 `a.add(P(..))`（GC 模式为 array-of-ref）。
// 默认 / --gc / --gc+proto 输出一致，且与 cjc 相同（7 + 5 + 4 = 16）。
import std.collection.*

interface I {
    func val(): Int64
}

struct P <: I {
    var x: Int64
    init(x: Int64) { this.x = x }
    public func val(): Int64 { return x }
}

class Holder {
    var item: I
    init(i: I) { this.item = i }
    public func get(): Int64 { return item.val() }
}

class C {
    static var item: I = P(1)
    static func set(i: I) { item = i }
}

main(): Int64 {
    // 1) 构造器实参（Holder(P(7)) → 7）
    let h = Holder(P(7))
    // 2) 静态接口字段直接写（3）与经静态方法接口形参写（5）
    C.item = P(3)
    C.set(P(5))
    // 3) ArrayList<I> 元素写（4）
    let a = ArrayList<I>()
    a.add(P(4))
    // 7 + 5 + 4 = 16
    return h.get() + C.item.val() + a[0].val()
}

// 预期输出: 16
