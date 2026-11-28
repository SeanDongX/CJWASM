// w68b: 累积遗留边修复回归（Any as / 切片视图方法 / sort operator< /
// HashSet<struct> 用户 hashCode/== / Option 链式 getOrDefault /
// flatten(ArrayList<Array<T>>) / 泛型 extend 互调）
import std.collection.*
import std.sort.*

struct P <: Hashable & Equatable<P> & Comparable<P> {
    let v: Int64
    public init(v: Int64) { this.v = v }
    public func hashCode(): Int64 { v }
    public func compare(o: P): Ordering {
        if (v < o.v) { Ordering.LT } else if (v > o.v) { Ordering.GT } else { Ordering.EQ }
    }
    public operator func <(o: P): Bool { v < o.v }
    public operator func <=(o: P): Bool { v <= o.v }
    public operator func >(o: P): Bool { v > o.v }
    public operator func >=(o: P): Bool { v >= o.v }
    public operator func ==(o: P): Bool { v == o.v }
    public operator func !=(o: P): Bool { v != o.v }
}

extend<T> Array<T> {
    func head(): T { return this[0] }
    func headViaOther(): T { return this.head() }
}

main(): Int64 {
    // 项 1：Any 上的 as 返回 Option<T>
    let anyInt: Any = 7
    let anyStr: Any = "hi"
    println(anyInt as Int64)
    println(anyStr as String)
    println(anyStr as Int64)

    // 项 2：切片视图上的 first/last/indexOf/concat/reverse/sort
    let base = [5, 3, 1, 4, 2]
    let view = base[1..4]
    println("${view.first} ${view.last}")
    println("${view.indexOf(1)} ${view.indexOf(9)}")
    let joined = view.concat([9])
    print("joined=")
    for (x in joined) { print(x) }
    println("")
    let rev = view.clone()
    rev.reverse()
    print("rev=")
    for (x in rev) { print(x) }
    println("")
    let sortView = base[0..3]
    sort(sortView)
    print("base=")
    for (x in base) { print(x) }
    println("")

    // 项 4：sort 派发用户 operator <
    var arr = [P(3), P(1), P(2)]
    sort(arr)
    print("sorted=")
    for (p in arr) { print(p.v) }
    println("")

    // 项 5：HashSet<struct> 构造/contains/clone/subsetOf/removeIf 用用户 hashCode/==
    let hs = HashSet<P>([P(1), P(1), P(2), P(3)])
    println(hs.size)
    println(hs.contains(P(2)))
    let cl = hs.clone()
    println(cl.size)
    let sub = HashSet<P>([P(1), P(2)])
    println(sub.subsetOf(hs))
    cl.removeIf({ p: P => p.v == 1 })
    println("${cl.size} ${cl.contains(P(1))}")

    // 项 6：Option 链式推断（map 折叠后仍带 Option<T>，getOrDefault 默认闭包）
    let optVal = Option<Int64>.Some(4).map({ v: Int64 => v * 2 }).getOrDefault({ => 0 })
    println(optVal)
    let optNone: Option<String> = None
    println(optNone)

    // 项 8：flatten(ArrayList<Array<T>>) + 泛型 extend 互调
    let nested = ArrayList<Array<Int64>>()
    nested.add([1, 2])
    nested.add([3])
    nested.add([4, 5, 6])
    var cnt = 0
    var sum = 0
    for (x in flatten(nested)) {
        cnt = cnt + 1
        sum = sum + x
    }
    println("${cnt} ${sum}")
    let xs: Array<Int64> = [42, 7]
    println(xs.head())
    println(xs.headViaOther())

    return 0
}
// 预期输出: 0
