// w91a: 绑定/槽族回归——λ 调用外层局部函数、while-let 载荷被局部函数捕获并
// 回写迭代变量、match 臂绑定遮蔽不污染外层、数组字面量元素跨调用（for-in
// HashMap）不破坏数组。
import std.collection.*

class Test {
    var m2 = -2
    mut prop p7: Int64 {
        get() { m2 }
        set(v) {
            func bump() { println("INF_CALLED") }
            let c = { => bump() }
            c()
            m2 = 7
        }
    }
}

func sumKeys(): Int64 {
    let m = HashMap<Int64, Int64>()
    var i = 0
    while (i < 4) {
        m[i] = i * i
        i = i + 1
    }
    var s = 0
    for ((k, v) in m) {
        s = s + k
    }
    return s
}

main() {
    // g08：λ 体内调用声明在同一函数里的局部函数
    let t = Test()
    t.p7 = 1
    println(t.m2)
    // NF7：match 臂绑定同名遮蔽外层变量，臂后外层不受污染
    let n = 3
    let r = match (5) {
        case n where n > 0 => "pos"
        case _ => "other"
    }
    println(r)
    println(n)
    // NF4：数组字面量元素调用内部 for-in HashMap 的函数
    let a: Array<Int64> = [10, 20, sumKeys()]
    println("SIZE " + a.size.toString())
    var ai = 0
    while (ai < a.size) {
        println(a[ai])
        ai = ai + 1
    }
    // g16：while-let 载荷 v 被局部函数捕获，next() 回写迭代变量 y
    var y = Some<Int64>(1)
    while (let Some(v) <- y) {
        func next() {
            if (v <= 3) {
                y = Some<Int64>(v + 1)
            } else {
                y = None<Int64>
            }
        }
        println(v)
        next()
    }
    println("done")
}
// 预期输出: done
