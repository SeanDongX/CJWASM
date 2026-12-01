// w132a：Option<集合>?.size 白名单扩展（ArrayList/ArrayStack/LinkedList/HashMap/HashSet）。
// cjc 1.0.5 实测：Some(c)?.size → Some(元素数)，None?.size → None（HashMap 为条目数）。
import std.collection.*

main() {
    let a: Option<ArrayList<Int64>> = Some(ArrayList<Int64>([1, 2, 3]))
    println(a?.size)                       // Some(3)

    let st = ArrayStack<Int64>()
    st.add(10)
    st.add(20)
    let os: Option<ArrayStack<Int64>> = Some(st)
    println(os?.size)                      // Some(2)

    let ll = LinkedList<Int64>()
    ll.addLast(1)
    let ol: Option<LinkedList<Int64>> = Some(ll)
    println(ol?.size)                      // Some(1)

    let m = HashMap<String, Int64>()
    m.add("k", 1)
    m.add("v", 2)
    let om: Option<HashMap<String, Int64>> = Some(m)
    println(om?.size)                      // Some(2)

    let hs = HashSet<Int64>()
    hs.add(7)
    let oh: Option<HashSet<Int64>> = Some(hs)
    println(oh?.size)                      // Some(1)

    let none: Option<ArrayList<Int64>> = None<ArrayList<Int64>>
    println(none?.size)                    // None
    // 预期输出: None
}
