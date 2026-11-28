// 预期输出: 0
// w60b: 运行期 ToString 虚派发 + Array/元组/Option 值相等 + Float64/Float32 Max/Min
//       + sort(descending:)/sort(by:)/ArrayList.sort + HashMap(capacity) + Option.flatMap.
import std.collection.*
import std.sort.*

open class Shape <: ToString {
    public open func toString(): String { return "shape" }
}

class Circle <: Shape {
    public override func toString(): String { return "circle" }
}

main(): Int64 {
    // 1. 运行期 ToString 虚派发（静态类型为基类 / 接口）
    let s: Shape = Circle()
    println(s)
    println("v=${s}")
    let t: ToString = Circle()
    println(t)

    // 2. 值相等：Array / 元组 / Option / 嵌套
    let a = [1, 2, 3]
    let b = [1, 2, 3]
    let c = [1, 2]
    println("${a == b} ${a == c}")
    let t1 = ("x", [1, 2])
    let t2 = ("x", [1, 2])
    println("${t1 == t2}")
    let o1: Option<Int64> = Some(3)
    let o2: Option<Int64> = Some(3)
    let o3: Option<Int64> = Some(4)
    let n1: Option<Int64> = None
    let n2: Option<Int64> = None
    println("${o1 == o2} ${o1 == o3} ${n1 == n2} ${n1 == o1}")

    // 3. 浮点静态常量
    println(Float64.Max)
    println(Float64.Min)
    println(Float32.Max)

    // 4. 排序：降序 / 比较器 / ArrayList
    var arr = [2, 9, 4]
    sort(arr, descending: true)
    println(arr)
    var arr2 = [2, 9, 4]
    sort(arr2, by: { x: Int64, y: Int64 =>
        if (x < y) { Ordering.GT } else if (x > y) { Ordering.LT } else { Ordering.EQ }
    })
    println(arr2)
    let al = ArrayList<Int64>()
    al.add(5)
    al.add(2)
    al.add(8)
    al.add(2)
    sort(al)
    println(al.size)

    // 5. HashMap(capacity) 与 Option.flatMap
    let m = HashMap<String, Int64>(10)
    m["a"] = 1
    println(m.size)
    let q: Option<Int64> = Some(5)
    println(q.flatMap({ v: Int64 => Some(v + 1) }).getOrThrow())
    let e: Option<Int64> = None
    println(e.flatMap({ v: Int64 => Some(v + 1) }).isNone())
    return 0
}
