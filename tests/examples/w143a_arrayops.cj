// w143a：Array.copyTo 4 参区间拷贝 / slice 视图显示 / clone(Range) 回归示例。
// 覆盖：copyTo(dst, srcStart, dstStart, count)（含重叠/零长度/视图）、
// slice(start,len) 的显示/长度/isEmpty/写回、clone(Range) 含非单位与负步长。
// cjc 1.0.5 与 cjwasm 输出逐字节一致。

func sum(a: Array<Int64>): Int64 {
    var s = 0
    for (v in a) { s += v }
    return s
}

main() {
    var acc = 0
    // copyTo 4 参：d1 尾部保留，d2 全量，d3 单元素
    let src = [1, 2, 3, 4, 5]
    var d1 = [0, 0, 0, 0, 0, 0, 0]
    src.copyTo(d1, 1, 2, 3)
    acc = acc * 10 + sum(d1)
    var d2 = [0, 0, 0, 0]
    src.copyTo(d2, 0, 0, 4)
    acc = acc * 10 + sum(d2)
    var d3 = [9, 9, 9]
    src.copyTo(d3, 2, 0, 1)
    acc = acc * 10 + sum(d3)
    // 重叠拷贝（memmove 语义）
    var ov = [1, 2, 3, 4, 5]
    ov.copyTo(ov, 1, 0, 3)
    acc = acc * 10 + sum(ov)
    // 零长度不检查偏移
    var z = [7, 7, 7]
    src.copyTo(z, -1, -1, 0)
    acc = acc * 10 + sum(z)
    // slice 视图：显示/长度/isEmpty/写回
    var base = [10, 20, 30, 40, 50]
    let v = base.slice(1, 3)
    acc = acc * 10 + v.size + v[0] + v[2]
    acc = acc * 10 + (if (base.slice(2, 0).isEmpty()) { 1 } else { 0 })
    var w = base.slice(0, 2)
    w[0] = 11
    acc = acc * 10 + base[0]
    // clone(Range)：半开/含端/空/步长/负步长
    let c = [1, 2, 3, 4, 5, 6]
    acc = acc * 10 + sum(c.clone(1..3))
    acc = acc * 10 + sum(c.clone(1..=3))
    acc = acc * 10 + c.clone(2..2).size
    acc = acc * 10 + sum(c.clone(1..6:2))
    acc = acc * 10 + sum(c.clone(5..0:-2))
    acc = acc * 10 + sum(c.clone(5..=1:-1))
    // clone() 零参不回归
    var full = c.clone()
    full[0] = 99
    acc = acc * 10 + c[0] + full[0]
    println(acc)
}
// 预期输出: 1023073215913500
