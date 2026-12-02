// w140b：浮点/整数字面量比较与无标注局部 let 类型推断回归示例。
// 两侧 . 字面量类别一致或浮点字面量被上下文定型时合法；无标注 let 按
// cjc 规则落地为 Int64/Float64。
main() {
    // Float32 与浮点字面量比较（字面量按 f32 定型）。
    let m: Float32 = 2.0
    println(m > 1.5)
    println(m < 1.5)
    println(m == 2.0)
    println(3.5 > m)
    println(m >= -0.5)

    // Float16 / Float64 与浮点字面量比较。
    let h: Float16 = 2.0
    let d: Float64 = 3.5
    println(h > 1.5)
    println(d < 2.5)
    println(d == 3.5)

    // 整数（含不同宽度）与整数字面量比较。
    let i: Int64 = 2
    let b: Int8 = 3
    let u: UInt32 = 7
    println(i > 1)
    println(b < 5)
    println(u >= 7)

    // 无标注 let 的浮点字面量落地 Float64，与同类型变量运算。
    let x = 1.5
    let dd: Float64 = 2.0
    println(dd * x)
    println(x > 1.0)
    let n = 3
    let y: Int64 = 4
    println(n + y)
    println(n < 5)

    // 浮点字面量参与 Float32 算术（w139c 上下文定型）。
    println(m * 1.5)
    println(h + 0.5)
}
