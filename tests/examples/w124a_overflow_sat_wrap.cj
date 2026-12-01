// w124a：声明级 @OverflowSaturating/@OverflowWrapping 下 Int64 加/减/乘的饱和与回绕
@OverflowSaturating
func sat(a: Int64, b: Int64): Int64 { a + b }
@OverflowWrapping
func wrap(a: Int64, b: Int64): Int64 { a + b }
@OverflowSaturating
func satMul(a: Int64, b: Int64): Int64 { a * b }
main() {
    println(sat(Int64.Max, 1))
    println(wrap(Int64.Max, 1))
    println(satMul(Int64.Max, 2))
}

// 预期输出: 9223372036854775807
