// b108b_r04: Float16 容器 / 折叠（Array / ArrayList / Option<Float16>），
// 每步按 half 精度舍入。不涉及 HashMap 浮点键（w108c 面）。
import std.collection.*

main() {
    let a: Array<Float16> = [0.1, 0.2, 0.3, 0.4]
    var s: Float16 = 0.0
    for (x in a) {
        s = s + x
    }
    println(s.toString())
    let l = ArrayList<Float16>()
    l.add(0.5)
    l.add(0.25)
    println((l[0] * l[1]).toString())
    var fold: Float16 = 1.0
    for (x in a) {
        fold = fold * x
    }
    println(fold.toString())
    let o: Option<Float16> = Some(0.1)
    match (o) {
        case Some(v) => println((v + v).toString())
        case None => println("none")
    }
    let arr2: Array<Float16> = [0.1 + 0.2, 1.0 / 3.0]
    for (x in arr2) {
        println(x.toString())
    }
    var rev: Float16 = 0.0
    for (i in 0..a.size) {
        rev = rev + a[a.size - 1 - i]
    }
    println(rev.toString())
}
