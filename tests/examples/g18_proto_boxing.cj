// 阶段 18a：proto 接口静态槽的显式存储点装箱（GC 接口原型）。
//
// 阶段 17 记录的缺口：proto 模式下把 struct 实现者值直接写入接口静态槽的
// 两个显式存储点——`arr[i] = S(..)`（数组元素写）与 `obj.ifaceField = S(..)`
// （接口类型字段写）——此前把实现者的线性 i32 值直接交给 array.set / struct.set，
// 生成非法 wasm（expected ref null $type, found i32）。本阶段在两处存储点复用
// 16a 装箱路径（`$IBox$<T>`），仅 proto_iface 开启时 emit。
//
// 覆盖：数组元素写、接口字段写（构造器经接口形参 + 外部显式字段写）、读回调用、
// is / as 判型下转。默认 / --gc / --gc+proto 三模式输出一致，且与 cjc 一致。
interface I {
    func val(): Int64
}

struct P <: I {
    var x: Int64
    init(x: Int64) { this.x = x }
    public func val(): Int64 { return x }
}

struct Q <: I {
    var x: Int64
    init(x: Int64) { this.x = x }
    public func val(): Int64 { return x * 10 }
}

class Holder {
    var item: I
    init(i: I) { this.item = i }
    public func get(): Int64 { return item.val() }
}

main(): Int64 {
    var r = 0
    // 数组元素写：struct 实现者值 → Array<I> 元素槽
    let arr: Array<I> = [P(1), P(2)]
    arr[0] = Q(3)                          // 元素写（接口槽）
    arr[1] = P(4)                          // 元素写（接口槽）
    r = r + arr[0].val() + arr[1].val()    // 读回调用：30 + 4 = 34
    // 接口类型字段写：构造器经接口形参写入 + 外部显式字段写
    let h = Holder(arr[1])
    h.item = Q(6)                          // 字段写（接口槽）
    r = r + h.get()                        // 读回调用：60
    // 读回 is / as 判型与下转
    let v: I = arr[0]
    if (v is Q) { r = r + 1 }              // +1
    if (v is P) { r = r + 100 } else { r = r + 2 }  // +2
    let oq = v as Q
    if (let Some(q) <- oq) { r = r + q.val() }      // +30
    return r                               // 34 + 60 + 1 + 2 + 30 = 127
}

// 预期输出: 127
