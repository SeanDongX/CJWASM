// 阶段 24a：class 继承父类 + 实现接口（`class G <: M<Int64> & Tagged`）的
// GC 接口原型安全网缺口（b92_a2_grandparent_iface 最小化）。
//
// 解析器把首个超类型记入 `extends`（此处 M），其余接口记入 `implements`
// （Tagged）。`implements` 非空使 G 在 GC 候选中整体排除（保持线性），但
// 阶段 7c 安全网只检查「extends 指向接口」的实现者，漏掉了 implements 路径：
// 强制 proto（--gc+proto）下接口静态类型是 (ref null $GObject)，线性 G 指针
// 存入接口槽 → 非法 wasm（expected ref, found i32）。本阶段把安全网口径统一
// 为 extends/implements 任一指接口，命中即整体回退线性接口表示。
//
// 覆盖：接口方法体内读取泛型父类继承字段 val；泛型/父类方法派发。
// 默认 / --gc / --gc+proto 三模式输出一致，且与 cjc 一致。
interface Tagged {
    func tag(): Int64
}

open class P<T> {
    var val: T
    init(v: T) { this.val = v }
    func base(): Int64 { return 1 }
}

open class M<T> <: P<T> {
    init(v: T) { super(v) }
    func mid(): Int64 { return 2 }
}

class G <: M<Int64> & Tagged {
    init() { super(77) }
    public func tag(): Int64 {
        return val + mid() + base()   // 接口方法体内读继承字段 val
    }
}

main(): Int64 {
    let g = G()
    let t: Tagged = g
    return t.tag() + g.val            // (77 + 2 + 1) + 77 = 157
}

// 预期输出: 157
