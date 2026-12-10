// w232a: GC 模式下 TreeMap/TreeSet 的 toString() 必须是合法 GC 串。
// batch-231 的有序容器 toString 用手写的线性串拼接（__str_concat + i32 结果槽）；
// GC 模式字符串是 (ref null $Str)，i32 值与 ref 混用使整模块 wasm 验证失配
// （expected (ref null $type), found i32），任何含树容器 toString 的程序都编译
// 无效。修复：toString 的拼接助手/字面量/结果槽统一按 str_val_ty 发射。
// 注意：TreeMap 的隐式字符串插值在普通模式下仍打指针（既有行为，本批不改），
// 故本示例只用显式 toString() 以保证 --gc 与默认路径输出一致。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：3
import std.collection.*

main(): Int64 {
    var r = 0
    let m = TreeMap<Int64, Int64>()
    m.add(2, 20)
    m.add(1, 10)
    m.add(3, 30)
    // 显式 toString：按键升序 "[(1, 10), (2, 20), (3, 30)]"
    if (m.toString() == "[(1, 10), (2, 20), (3, 30)]") { r = r + 1 }
    let s = TreeSet<Int64>()
    s.add(3)
    s.add(1)
    s.add(2)
    if (s.toString() == "[1, 2, 3]") { r = r + 2 }
    return r
}
