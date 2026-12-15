// w220a: GC 模式下「带 λ 初始化的 ArrayList」作为方法/字段接收者——
// 命名参数方法辅助（try_lower_builtin_named_method）此前对 GC ArrayList 无条件
// 预 lowering 接收者，方法非 add/remove/clear（如 `toArray()`）时该降级被丢弃，
// 却推进了 lambda_counter，λ 被降级两次 → 第二次查不到 __lambda_N → 闭包
// fn_idx 0 → call_indirect 类型失配 trap。--gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：15
import std.collection.*
class P {
    public var x: Int64 = 0
    public init(v: Int64) { x = v }
}
main(): Int64 {
    var r = 0
    // 内联构造 + 元素下标 + 字段
    if (ArrayList<P>(2, { _ => P(7) })[1].x == 7) { r = r + 1 }
    // 内联构造 + toArray() + 下标 + 字段
    if (ArrayList<P>(2, { _ => P(7) }).toArray()[1].x == 7) { r = r + 2 }
    // 先赋给变量后 toArray()
    let a = ArrayList<P>(2, { _ => P(9) })
    if (a.toArray()[0].x == 9) { r = r + 4 }
    // String 元素 + λ 初始化 + toArray
    if (ArrayList<String>(2, { _ => "hi" }).toArray()[0].size == 2) { r = r + 8 }
    return r
}
