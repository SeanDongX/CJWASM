// w141b 回归：无标注字面量绑定的实参类型 + `??` 结果载荷类型。
// 全部形态 cjc 1.0.5 接受，stdout 应与 cjc 逐字节一致。
func takeF64(h: Float64): Unit { println("f64=${h}") }
func takeI64(n: Int64): Unit { println("i64=${n}") }
func takeU8(n: UInt8): Unit { println("u8=${n}") }

main() {
    // 无标注字面量绑定：Float64 / Int64 / 后缀 UInt8 均可按静态类型传参。
    let x = 1.5
    takeF64(x)
    let y = x
    takeF64(y)
    let n = 1
    takeI64(n)
    let u = 1u8
    takeU8(u)

    // `??` 结果类型取 Option 载荷（Float64）：可参与 Float64 运算。
    let o: Option<Float64> = Some(1.5)
    let c = o ?? 2.5
    let d: Float64 = 1.5
    println("mul=${d * c}")

    // 嵌套 Option 链：结果为 Option<Int64>，`?? 0` 合法。
    let nopt: Option<Option<Int64>> = Some(Some(7))
    let nn: Option<Int64> = None
    let z = nopt ?? (nn ?? -9)
    println("z=${z ?? 0}")

    // 字面量载荷的 `??` 直接绑定落地为 Float64。
    let s = Some(1.5) ?? 2.5
    println("s=${s}")
}
