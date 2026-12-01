// w139c 探底 LVII 回归示例：Float32/Float16 字面量上下文定型与溢出、
// NaN/Inf/±0、浮点静态 max/min。cjc 1.0.5 与 cjwasm stdout 逐字节一致。
main() {
    // ── 面 A：无后缀浮点字面量按 Float32/Float16 上下文定型 ──
    let m: Float32 = 3.4028235e38
    println(m * 1.5)              // f32 溢出 → inf
    println(1.5 * m)              // 字面量在左亦然
    println(m / 0.5)              // f32 除法溢出 → inf
    println(m == 3.4028235e38)    // f32 比较 → true
    println(m * -1.5)

    let a: Float32 = 0.1
    let b: Float32 = 0.2
    println(a + b == 0.3)         // f32 精度 → true

    let r = 1.5 * m               // 未标注局部仍为 Float32
    println(r)
    println(r + 1.0)

    let h: Float16 = 0.1
    println(h)                    // half 舍入
    println(h == 0.1)             // 字面量按 half 定型 → true
    println(h + 0.1)
    let hmax: Float16 = 65504.0
    println(hmax * 2.0)           // half 溢出 → inf

    // ── 面 B：NaN/Inf/±0 与浮点静态 max/min ──
    let nan: Float64 = 0.0 / 0.0
    let inf: Float64 = 1.0 / 0.0
    println(nan.toString())
    println(inf.toString())
    println((-inf).toString())
    println(nan == nan)
    println(nan != nan)
    println(nan < 1.0)
    println(nan.isNaN())
    println(inf.isInf())

    let zero: Float64 = -0.0
    println(zero)
    println(1.0 / zero)           // -inf
    println(zero == 0.0)

    println(Float64.max(2.0, 1.0))
    println(Float64.min(2.0, 1.0))
    println(Float64.max(1.0, 2.0, 3.0))
    println(Float64.max(nan, 1.0)) // NaN 传播
    println(Float64.min(1.0, nan))
    println(1.0 / Float64.max(-0.0, 0.0)) // 并列取后值 → +0
    println(1.0 / Float64.min(0.0, -0.0)) // -0
    let f: Float32 = 2.5
    let g: Float32 = 1.5
    println(Float32.max(f, g))
    println(Float32.min(f, g))
    let hh: Float16 = 1.5
    let kk: Float16 = 2.5
    println(Float16.max(hh, kk))
    println(Float16.max(0.1, 0.2)) // 字面量实参按 half 舍入 → 0.199951
    println(Float64.Max > 1.0e308)
    println(Float64.Min < -1.0e308)
}
