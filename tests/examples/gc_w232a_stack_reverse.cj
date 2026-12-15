// w232a: GC 模式下 ArrayStack 的 toString/插值须自顶向下（cjc 语义）。
// batch-230 的顺序容器文本化复用了 ArrayList 的正序遍历；ArrayStack 应像
// for-in/toArray 一样逆序输出（栈顶→栈底）。GC 分支此前对 ArrayStack 走正序
// lower_collection_to_string，输出 "[1, 2, 3]" 而非 "[3, 2, 1]"。修复：GC 分支
// 复用逆序快照（lower_arraylist_to_array_chir(rev=true)）+ 数组文本化。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：7
import std.collection.*

main(): Int64 {
    var r = 0
    let st = ArrayStack<Int64>()
    st.add(1)
    st.add(2)
    st.add(3)
    if (st.toString() == "[3, 2, 1]") { r = r + 1 }
    if ("${st}" == "[3, 2, 1]") { r = r + 2 }
    // toArray 与 for-in 亦为逆序（与 toString 口径一致）
    if (st.toArray().toString() == "[3, 2, 1]") { r = r + 4 }
    return r
}
