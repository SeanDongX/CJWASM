// w133b：Option 链内建成员语义（cjc 1.0.5 实测口径）。
// 覆盖：?.size / ?.capacity（ArrayList/ArrayStack/HashMap/HashSet）、
// ?.first/?.last 的嵌套 Option、?.isEmpty()/?.toString() 方法调用短路、
// ?.size ?? 默认值；?.length 及 LinkedList/Array/String/Range 的 ?.capacity
// 均被 cjc 拒收（见 b133b_n* 负例探针，本示例不含非法形态）。
import std.collection.*

main() {
    let a: Option<ArrayList<Int64>> = Some(ArrayList<Int64>([1, 2, 3]))
    println(a?.size)              // Some(3)
    println(a?.first)             // Some(Some(1))
    println(a?.last)              // Some(Some(3))
    println(a?.isEmpty())         // Some(false)
    println(a?.toString())        // Some([1, 2, 3])

    let st = ArrayStack<Int64>()
    st.add(10)
    let os: Option<ArrayStack<Int64>> = Some(st)
    println(os?.capacity)         // Some(8)
    println(os?.size)             // Some(1)

    let m = HashMap<String, Int64>()
    let om: Option<HashMap<String, Int64>> = Some(m)
    println(om?.capacity)         // Some(16)
    println(om?.size)             // Some(0)

    let hs = HashSet<Int64>()
    let oh: Option<HashSet<Int64>> = Some(hs)
    println(oh?.capacity)         // Some(16)

    let arr: Option<Array<Int64>> = Some([7, 8])
    println(arr?.size)            // Some(2)
    println(arr?.first)           // Some(Some(7))

    let emp: Option<ArrayList<Int64>> = Some(ArrayList<Int64>())
    println(emp?.first)           // Some(None)

    let none: Option<ArrayList<Int64>> = None<ArrayList<Int64>>
    println(none?.size ?? -1)     // -1
    println(none?.capacity)       // None
    println(none?.first)          // None
    println(none?.isEmpty())      // None
}
// 预期输出: None
