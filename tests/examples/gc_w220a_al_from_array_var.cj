// w220a: GC 模式下由「数组变量」构造 ArrayList<T_ref>（T=String/类）——
// 构造循环里的数组元素读取此前把局部表达式静态类型填成元素类型而非数组类型，
// codegen 的 ArrayGet/ArrayLen 因此走线性槽路径，对 GC 数组 ref 发射 i32 load
// → 模块非法。--gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：15
import std.collection.*
class P {
    public var x: Int64 = 0
    public init(v: Int64) { x = v }
}
main(): Int64 {
    var r = 0
    // 显式类型注解的数组变量
    let ss: Array<String> = ["a", "b", "c"]
    if (ArrayList<String>(ss).size == 3) { r = r + 1 }
    // 推断元素类型的数组变量
    let si = ["x", "y"]
    if (ArrayList<String>(si).size == 2) { r = r + 2 }
    // 类实例元素
    let ps = [P(1), P(2)]
    if (ArrayList<P>(ps).size == 2) { r = r + 4 }
    // 逐元素访问正确
    if (ArrayList<String>(ss)[0] == "a") { r = r + 8 }
    return r
}
