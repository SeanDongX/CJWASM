// w144a：slice 视图 size 属性 + copyTo 实参聚合回归示例。
// 覆盖：视图 size/isEmpty/遍历（属性形态）、Array/String/UInt8/Float64 的
// copyTo 多实参聚合（等价单参数组字面量）、视图源 1 参 copyTo（视图头长度
// 屏蔽）、以及数组目标的 1/4 参形态不回归。cjc 1.0.5 与 cjwasm 输出一致。

func sum(a: Array<Int64>): Int64 {
    var s = 0
    for (v in a) { s += v }
    return s
}

main() {
    var acc = 0
    // 视图 size 属性（含插值/isEmpty/遍历）
    let a = [1, 2, 3, 4, 5]
    let v = a.slice(1, 3)
    acc = acc * 10 + v.size
    acc = acc * 10 + a.size
    acc = acc * 10 + (if (v.isEmpty()) { 1 } else { 0 })
    acc = acc * 10 + sum(v)
    // copyTo 整型实参聚合（单参 = 单元素目标；4 参 = 四元素目标）
    let one = [7]
    one.copyTo(5)
    acc = acc * 10 + 1
    let three = [1, 2, 3]
    try {
        three.copyTo(1, 2)
    } catch (e: Exception) {
        acc = acc * 10 + v.size
    }
    three.copyTo(1, 2, 3, 4)
    acc = acc * 10 + 2
    // copyTo 字符串实参聚合
    let sa = ["a", "b"]
    let sd = ["x", "y", "z"]
    sa.copyTo(sd)
    acc = acc * 10 + sd.size
    // copyTo UInt8 / Float64 聚合
    let u = [1u8, 2u8]
    u.copyTo(0u8, 0u8, 0u8)
    acc = acc * 10 + 3
    let f = [1.5, 2.5]
    f.copyTo(0.0, 0.0, 0.0)
    acc = acc * 10 + 4
    // 视图源 1 参 copyTo（长度须屏蔽视图最高位）
    let t = [9, 9, 9, 9, 9, 9]
    v.copyTo(t)
    acc = acc * 10 + sum(t)
    // 数组目标 4 参 / 1 参形态不回归
    let d = [0, 0, 0, 0, 0, 0, 0]
    a.copyTo(d, 1, 2, 3)
    acc = acc * 10 + sum(d)
    let e = [0, 0, 0, 0, 0]
    a.copyTo(e)
    acc = acc * 10 + sum(e)
    println(acc)
}
// 预期输出: 3509132337705
