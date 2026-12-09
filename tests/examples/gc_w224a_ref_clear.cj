// w224a: GC 模式下引用元素容器的 clear / 规模构造 / 复用路径。
// batch-222 给 ArrayList/ArrayStack/LinkedList 增加 clear（只写长度）与
// ArrayStack(n) 规模构造；这些写法此前按线性内存布局实现。本示例覆盖
// 元素为 String / 类实例 / Option 时在 --gc 与默认路径下的行为一致性：
// 清空后 size 归零、容器可再次使用、元素值正确。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：63
import std.collection.*
class C {
    public var x: Int64 = 0
    public init(v: Int64) { x = v }
    public func toString(): String { "C(${x})" }
}
main(): Int64 {
    var r = 0
    // String 元素：add → clear → 复用 → 元素可读
    let ss = ArrayList<String>()
    ss.add("a")
    ss.add("bb")
    ss.clear()
    if (ss.size == 0 && ss.isEmpty()) { r = r + 1 }
    ss.add("cc")
    if (ss.size == 1 && ss[0] == "cc") { r = r + 2 }
    // ArrayStack<String>：peek/pop 与 clear
    let st = ArrayStack<String>()
    st.add("x")
    st.add("yy")
    st.clear()
    if (st.size == 0 && st.peek().isNone()) { r = r + 4 }
    st.add("z")
    if ((st.remove() ?? "") == "z") { r = r + 8 }
    // 类实例元素 + 规模构造
    let cs = ArrayStack<C>(16)
    cs.add(C(3))
    if (cs.size == 1 && (cs.peek() ?? C(0)).x == 3) { r = r + 16 }
    // Option<Int64> 元素
    let os = ArrayList<Option<Int64>>()
    os.add(None)
    os.clear()
    os.add(Some(5))
    if (os.size == 1 && (os[0] ?? 0) == 5) { r = r + 32 }
    return r
}
