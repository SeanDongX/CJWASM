// w232a: GC 模式下 ArrayQueue/ArrayDeque 的字符串插值/toString 须输出内容。
// batch-230 的顺序容器文本化在 GC 分支只覆盖了 ArrayList/ArrayStack/
// LinkedList；ArrayQueue/ArrayDeque 落入标量兜底，把线性容器指针当整数打印
// （输出 "30128" 之类，而非 "[996, 7]"）。修复：GC 分支把
// ArrayQueue/ArrayDeque 也按顺序容器布局文本化（插入序）。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：7
import std.collection.*

main(): Int64 {
    var r = 0
    let q = ArrayQueue<Int64>()
    q.add(996)
    q.add(7)
    if ("${q}" == "[996, 7]") { r = r + 1 }
    let d = ArrayDeque<Int64>()
    d.addLast(457)
    d.addFirst(9)
    d.addLast(12)
    if ("${d}" == "[9, 457, 12]") { r = r + 2 }
    if (d.toString() == "[9, 457, 12]") { r = r + 4 }
    return r
}
