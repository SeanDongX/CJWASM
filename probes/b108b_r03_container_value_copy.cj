// b108b_r03: 容器插入点值拷贝（Array 字面量 / ArrayList.add / HashMap 赋值后
// 修改源 struct 不影响容器内副本）。
import std.collection.*

struct Pt {
    var x: Int64
    init(x: Int64) { this.x = x }
}

main() {
    var p = Pt(1)
    let arr: Array<Pt> = [p, Pt(2)]
    p.x = 9
    println("arr0=${arr[0].x} src=${p.x}")
    let list = ArrayList<Pt>()
    list.add(p)
    p.x = 5
    println("list0=${list[0].x} src=${p.x}")
    let m = HashMap<String, Pt>()
    m["k"] = p
    p.x = 7
    let q = m["k"]
    println("map=${q.x} src=${p.x}")
    let list2 = ArrayList<Int64>()
    list2.add(p.x)
    p.x = 11
    println("list2=${list2[0]} src=${p.x}")
}
