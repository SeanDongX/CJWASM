// w224a: GC 模式下「未实现方法返回 String」的零值必须是合法空 GC 串。
// std.collection 的 ArrayQueue 在 cjwasm 中尚无代码生成实现，`ArrayQueue<T>()`
// 构造与 `toString()` 等成员调用落到 lowering 的未知方法占位（Nop）；线性模式
// 下 Nop 的零值 0 指针被 String 消费点当作空串，而 GC 模式 String 是可空
// `(ref null $Str)`，ref.null 在 array.len / 打印时直接 trap（此前
// test_ArrayQueue.cj / test_ArrayStack.cj 在 --gc 下进程中止，rc=134）。
// 修复后 Nop 的 String 零值给出零长 GC 串，与线性模式「空串」语义一致。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：7
import std.collection.*
main(): Int64 {
    var r = 0
    // 未知容器方法的 String 返回值可直接读取长度（修复前 --gc 在此 trap）。
    let q = ArrayQueue<Int64>()
    q.add(1)
    let s = q.toString()
    if (s.size == 0) { r = r + 1 }
    // 内联接收者形态（不预先绑定局部）同样给出空串。
    if (q.toString().size == 0) { r = r + 2 }
    // ArrayStack.toString 同样未实现，返回值不得为 null ref。
    let st = ArrayStack<Int64>()
    st.add(2)
    if (st.toString().size == 0) { r = r + 4 }
    return r
}
