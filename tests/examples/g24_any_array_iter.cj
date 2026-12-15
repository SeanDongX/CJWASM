// 阶段 24a：GC array 迭代缺口——`Array<Any>`（`$GArr$AnyBox`）与
// `Array<接口>`（`$GArr$Iface`）此前只有 String/接口/元组走 GC 迭代路径，
// Any 与 class 元素落到线性头迭代，把 GC array ref 强制转 i32 读长度头。
//
// 后果：安全网 any_ref_leak → 整程序 Any 盒回退线性；若程序中还有
// `let x: Any = SomeClassInstance`，该类会因「GC ref 进线性 Any 盒」被移出
// GC，而接口原型仍开着 → 线性类指针入 ref 接口槽（非法 wasm，b110a_big 级联）。
// 本阶段把所有已登记 GC array 统一走 array.len/array.get 迭代。
//
// 覆盖：Array<Any> 迭代 + match 解包、Array<接口> 迭代、类实例经 Any 承载。
// 默认 / --gc / --gc+proto 三模式输出一致，且与 cjc 一致。
interface Scored {
    func score(): Int64
}

class Node <: Scored {
    Node(let base: Int64) {}
    public func score(): Int64 { return base * 2 }
}

main(): Int64 {
    let scored: Array<Scored> = [Node(3), Node(4)]
    let vals: Array<Any> = [10, 20]
    var r: Int64 = 0
    for (it in scored) { r = r + it.score() }     // 6 + 8 = 14
    for (v in vals) {
        match (v) {
            case y: Int64 => r = r + y                 // + 30
            case _ => r = r + 1000
        }
    }
    let a: Any = Node(5)
    if (a is Node) { r = r + 1 }                  // + 1
    return r                                       // 14 + 30 + 1 = 45
}

// 预期输出: 45
