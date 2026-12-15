// w224a: 该示例原先验证「未实现方法返回 String」的零值是合法空串。
// batch-229 起集合包的 ArrayQueue 与 ArrayStack 已有实现，toString 返回真实内容，
// 这里改为验证其结果与 cjc 一致（ArrayQueue 为 "[1]"，ArrayStack 为 "[2]"），
// 并保证 GC 模式下返回的是合法 GC 串（长度可读、可比较，不是空引用）。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：7
import std.collection.*
main(): Int64 {
    var r = 0
    let q = ArrayQueue<Int64>()
    q.add(1)
    if (q.toString() == "[1]") { r = r + 1 }
    if (q.toString().size == 3) { r = r + 2 }
    let st = ArrayStack<Int64>()
    st.add(2)
    if (st.toString() == "[2]") { r = r + 4 }
    return r
}
