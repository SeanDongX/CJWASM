// w242a：std.math 数值函数补充实现（注入 src/pipeline.rs，仅当程序 import std.math 时展开）。
//
// 语义依据官方 stdlib 源码（cangjie_runtime/stdlib/libs/std/math/math_funcs.cj、
// math_extension.cj）与 cjc 实测；整数函数逐位/逐值对齐 cjc（含 Min 边界与异常消息），
// 浮点函数以 cjc libm 结果为参照（双精度级精度）。
//
// 注意：本文件使用的内部助手一律以 __w242_ 前缀命名；公开函数名与 std.math 一致，
// 解析时用户程序中的同名裸调用会绑定到这些函数（编译器内建同名的名字除外）。

// ───────────────────────── 位助手 ─────────────────────────

func __w242_u64_of_i64(x: Int64): UInt64 {
    if (x >= 0) {
        return UInt64(x)
    }
    return UInt64(x & Int64.Max) | (UInt64(1) << 63)
}

/// 有符号整数的绝对值（UInt64 表示；Int64.Min → 2^63）。
func __w242_mag64(x: Int64): UInt64 {
    if (x >= 0) {
        return UInt64(x)
    }
    let b = __w242_u64_of_i64(x) ^ UInt64.Max
    return b + UInt64(1)
}

func __w242_bits_i8(x: Int8): UInt64 {
    return UInt64(Int64(x) & Int64(0xFF))
}

func __w242_bits_i16(x: Int16): UInt64 {
    return UInt64(Int64(x) & Int64(0xFFFF))
}

func __w242_bits_i32(x: Int32): UInt64 {
    return UInt64(Int64(x) & Int64(0xFFFFFFFF))
}

func __w242_cnt(u: UInt64): Int64 {
    var v = u
    var n: Int64 = 0
    while (v != UInt64(0)) {
        n = n + Int64(v & UInt64(1))
        v = v >> 1
    }
    return n
}

/// w 位宽的 leading zeros（u 的高 w 位）。
func __w242_clz(u0: UInt64, w: Int64): Int64 {
    if (u0 == UInt64(0)) {
        return w
    }
    var mask: UInt64 = UInt64(1) << (w - 1)
    var n: Int64 = 0
    while ((u0 & mask) == UInt64(0)) {
        mask = mask >> 1
        n = n + 1
    }
    return n
}

func __w242_ctz(u0: UInt64, w: Int64): Int64 {
    if (u0 == UInt64(0)) {
        return w
    }
    var v = u0
    var n: Int64 = 0
    while ((v & UInt64(1)) == UInt64(0)) {
        v = v >> 1
        n = n + 1
    }
    return n
}

func __w242_rev(u0: UInt64, w: Int64): UInt64 {
    var v = u0
    var r: UInt64 = UInt64(0)
    var i: Int64 = 0
    while (i < w) {
        r = (r << 1) | (v & UInt64(1))
        v = v >> 1
        i = i + 1
    }
    return r
}

func __w242_rot(u0: UInt64, d: Int64, w: Int64): UInt64 {
    let k: Int64 = d & (w - 1)
    if (k == 0) {
        return u0
    }
    let r = (u0 << k) | (u0 >> (w - k))
    if (w >= 64) {
        return r
    }
    return r & ((UInt64(1) << w) - UInt64(1))
}

func __w242_gcd_u(a0: UInt64, b0: UInt64): UInt64 {
    var a = a0
    var b = b0
    while (b != UInt64(0)) {
        let t = a % b
        a = b
        b = t
    }
    return a
}

// ───────────────────────── countOnes ─────────────────────────

// cjc 实测口径：负数按 |x| 的 1 位数 + 1（符号位）计；类型最小值 → 1。
func countOnes(x: Int8): Int64 {
    if (x == Int8.Min) { return 1 }
    if (x < Int8(0)) { return __w242_cnt(__w242_mag64(Int64(x))) + 1 }
    return __w242_cnt(UInt64(x))
}
func countOnes(x: Int16): Int64 {
    if (x == Int16.Min) { return 1 }
    if (x < Int16(0)) { return __w242_cnt(__w242_mag64(Int64(x))) + 1 }
    return __w242_cnt(UInt64(x))
}
func countOnes(x: Int32): Int64 {
    if (x == Int32.Min) { return 1 }
    if (x < Int32(0)) { return __w242_cnt(__w242_mag64(Int64(x))) + 1 }
    return __w242_cnt(UInt64(x))
}
func countOnes(x: Int64): Int64 {
    if (x == Int64.Min) { return 1 }
    if (x < Int64(0)) { return __w242_cnt(__w242_mag64(x)) + 1 }
    return __w242_cnt(UInt64(x))
}
func countOnes(x: UInt8): Int64 { return __w242_cnt(UInt64(x)) }
func countOnes(x: UInt16): Int64 { return __w242_cnt(UInt64(x)) }
func countOnes(x: UInt32): Int64 { return __w242_cnt(UInt64(x)) }
func countOnes(x: UInt64): Int64 { return __w242_cnt(x) }

// ───────────────────────── leadingZeros ─────────────────────────

func leadingZeros(x: Int8): Int64 { return __w242_clz(__w242_bits_i8(x), 8) }
func leadingZeros(x: Int16): Int64 { return __w242_clz(__w242_bits_i16(x), 16) }
func leadingZeros(x: Int32): Int64 { return __w242_clz(__w242_bits_i32(x), 32) }
func leadingZeros(x: Int64): Int64 { return __w242_clz(__w242_u64_of_i64(x), 64) }
func leadingZeros(x: UInt8): Int64 { return __w242_clz(UInt64(x), 8) }
func leadingZeros(x: UInt16): Int64 { return __w242_clz(UInt64(x), 16) }
func leadingZeros(x: UInt32): Int64 { return __w242_clz(UInt64(x), 32) }
func leadingZeros(x: UInt64): Int64 { return __w242_clz(x, 64) }

// ───────────────────────── trailingZeros ─────────────────────────

func trailingZeros(x: Int8): Int64 { return __w242_ctz(__w242_bits_i8(x), 8) }
func trailingZeros(x: Int16): Int64 { return __w242_ctz(__w242_bits_i16(x), 16) }
func trailingZeros(x: Int32): Int64 { return __w242_ctz(__w242_bits_i32(x), 32) }
func trailingZeros(x: Int64): Int64 { return __w242_ctz(__w242_u64_of_i64(x), 64) }
func trailingZeros(x: UInt8): Int64 { return __w242_ctz(UInt64(x), 8) }
func trailingZeros(x: UInt16): Int64 { return __w242_ctz(UInt64(x), 16) }
func trailingZeros(x: UInt32): Int64 { return __w242_ctz(UInt64(x), 32) }
func trailingZeros(x: UInt64): Int64 { return __w242_ctz(x, 64) }

// ───────────────────────── reverse ─────────────────────────

func reverse(x: UInt8): UInt8 { return UInt8(__w242_rev(UInt64(x), 8)) }
func reverse(x: UInt16): UInt16 { return UInt16(__w242_rev(UInt64(x), 16)) }
func reverse(x: UInt32): UInt32 { return UInt32(__w242_rev(UInt64(x), 32)) }
func reverse(x: UInt64): UInt64 { return __w242_rev(x, 64) }

// ───────────────────────── rotate ─────────────────────────

func rotate(num: UInt8, d: Int8): UInt8 {
    return UInt8(__w242_rot(UInt64(num), Int64(d), 8))
}
func rotate(num: UInt16, d: Int8): UInt16 {
    return UInt16(__w242_rot(UInt64(num), Int64(d), 16))
}
func rotate(num: UInt32, d: Int8): UInt32 {
    return UInt32(__w242_rot(UInt64(num), Int64(d), 32))
}
func rotate(num: UInt64, d: Int8): UInt64 {
    return __w242_rot(num, Int64(d), 64)
}
func __w242_i8_of_bits(x: Int64): Int8 {
    if (x >= 128) { return Int8(x - 256) }
    return Int8(x)
}
func __w242_i16_of_bits(x: Int64): Int16 {
    if (x >= 32768) { return Int16(x - 65536) }
    return Int16(x)
}
func __w242_i32_of_bits(x: Int64): Int32 {
    if (x >= 2147483648) { return Int32(x - 4294967296) }
    return Int32(x)
}
func __w242_i64_of_bits(v: UInt64): Int64 {
    if (v <= UInt64(9223372036854775807)) { return Int64(v) }
    return Int64(v - (UInt64(1) << 63)) + Int64.Min
}
func rotate(num: Int8, d: Int8): Int8 {
    return __w242_i8_of_bits(Int64(rotate(UInt8(Int64(num) & Int64(0xFF)), d)))
}
func rotate(num: Int16, d: Int8): Int16 {
    return __w242_i16_of_bits(Int64(rotate(UInt16(Int64(num) & Int64(0xFFFF)), d)))
}
func rotate(num: Int32, d: Int8): Int32 {
    return __w242_i32_of_bits(Int64(rotate(UInt32(Int64(num) & Int64(0xFFFFFFFF)), d)))
}
func rotate(num: Int64, d: Int8): Int64 {
    return __w242_i64_of_bits(rotate(__w242_u64_of_i64(num), d))
}

// ───────────────────────── checkedAbs ─────────────────────────

func checkedAbs(x: Int8): Option<Int8> {
    if (x == Int8.Min) { return None }
    if (x < Int8(0)) { return Some(Int8(-x)) }
    return Some(x)
}
func checkedAbs(x: Int16): Option<Int16> {
    if (x == Int16.Min) { return None }
    if (x < Int16(0)) { return Some(Int16(-x)) }
    return Some(x)
}
func checkedAbs(x: Int32): Option<Int32> {
    if (x == Int32.Min) { return None }
    if (x < Int32(0)) { return Some(Int32(-x)) }
    return Some(x)
}
func checkedAbs(x: Int64): Option<Int64> {
    if (x == Int64.Min) { return None }
    if (x < Int64(0)) { return Some(Int64(-x)) }
    return Some(x)
}

// ───────────────────────── gcd ─────────────────────────

func gcd(x: Int8, y: Int8): Int8 {
    if (x == Int8.Min && y == Int8.Min) {
        throw IllegalArgumentException("Both parameters x and y are minimum boundary values.")
    }
    if ((x == Int8.Min && y == Int8(0)) || (y == Int8.Min && x == Int8(0))) {
        throw IllegalArgumentException("One of the parameters is minimum boundary value, and another is 0.")
    }
    let g = __w242_gcd_u(__w242_mag64(Int64(x)), __w242_mag64(Int64(y)))
    return Int8(g)
}
func gcd(x: Int16, y: Int16): Int16 {
    if (x == Int16.Min && y == Int16.Min) {
        throw IllegalArgumentException("Both parameters x and y are minimum boundary values.")
    }
    if ((x == Int16.Min && y == Int16(0)) || (y == Int16.Min && x == Int16(0))) {
        throw IllegalArgumentException("One of the parameters is minimum boundary value, and another is 0.")
    }
    let g = __w242_gcd_u(__w242_mag64(Int64(x)), __w242_mag64(Int64(y)))
    return Int16(g)
}
func gcd(x: Int32, y: Int32): Int32 {
    if (x == Int32.Min && y == Int32.Min) {
        throw IllegalArgumentException("Both parameters x and y are minimum boundary values.")
    }
    if ((x == Int32.Min && y == Int32(0)) || (y == Int32.Min && x == Int32(0))) {
        throw IllegalArgumentException("One of the parameters is minimum boundary value, and another is 0.")
    }
    let g = __w242_gcd_u(__w242_mag64(Int64(x)), __w242_mag64(Int64(y)))
    return Int32(g)
}
func gcd(x: Int64, y: Int64): Int64 {
    if (x == Int64.Min && y == Int64.Min) {
        throw IllegalArgumentException("Both parameters x and y are minimum boundary values.")
    }
    if ((x == Int64.Min && y == Int64(0)) || (y == Int64.Min && x == Int64(0))) {
        throw IllegalArgumentException("One of the parameters is minimum boundary value, and another is 0.")
    }
    let g = __w242_gcd_u(__w242_mag64(x), __w242_mag64(y))
    return Int64(g)
}
func gcd(x: UInt8, y: UInt8): UInt8 {
    return UInt8(__w242_gcd_u(UInt64(x), UInt64(y)))
}
func gcd(x: UInt16, y: UInt16): UInt16 {
    return UInt16(__w242_gcd_u(UInt64(x), UInt64(y)))
}
func gcd(x: UInt32, y: UInt32): UInt32 {
    return UInt32(__w242_gcd_u(UInt64(x), UInt64(y)))
}
func gcd(x: UInt64, y: UInt64): UInt64 {
    return __w242_gcd_u(x, y)
}

// ───────────────────────── lcm ─────────────────────────

func __w242_lcm_check(ax: UInt64, ay: UInt64, lim: UInt64): UInt64 {
    if (ax == UInt64(0) || ay == UInt64(0)) {
        return UInt64(0)
    }
    let g = __w242_gcd_u(ax, ay)
    let a = ax / g
    if (a > UInt64.Max / ay) {
        return lim + UInt64(1)
    }
    let l = a * ay
    return l
}

func lcm(x: Int8, y: Int8): Int8 {
    if (x == Int8.Min && y == Int8.Min) {
        throw IllegalArgumentException("Both parameters x and y are minimum boundary values.")
    }
    let l = __w242_lcm_check(__w242_mag64(Int64(x)), __w242_mag64(Int64(y)), UInt64(127))
    if (l > UInt64(127)) {
        throw IllegalArgumentException("The result is out of the Int8 range.")
    }
    return Int8(l)
}
func lcm(x: Int16, y: Int16): Int16 {
    if (x == Int16.Min && y == Int16.Min) {
        throw IllegalArgumentException("Both parameters x and y are minimum boundary values.")
    }
    let l = __w242_lcm_check(__w242_mag64(Int64(x)), __w242_mag64(Int64(y)), UInt64(32767))
    if (l > UInt64(32767)) {
        throw IllegalArgumentException("The result is out of the Int16 range.")
    }
    return Int16(l)
}
func lcm(x: Int32, y: Int32): Int32 {
    if (x == Int32.Min && y == Int32.Min) {
        throw IllegalArgumentException("Both parameters x and y are minimum boundary values.")
    }
    let l = __w242_lcm_check(__w242_mag64(Int64(x)), __w242_mag64(Int64(y)), UInt64(2147483647))
    if (l > UInt64(2147483647)) {
        throw IllegalArgumentException("The result is out of the Int32 range.")
    }
    return Int32(l)
}
func lcm(x: Int64, y: Int64): Int64 {
    if (x == Int64.Min && y == Int64.Min) {
        throw IllegalArgumentException("Both parameters x and y are minimum boundary values.")
    }
    let l = __w242_lcm_check(__w242_mag64(x), __w242_mag64(y), UInt64(1) << 63)
    if (l > (UInt64(1) << 63) - UInt64(1)) {
        throw IllegalArgumentException("The result is out of the Int64 range.")
    }
    return Int64(l)
}
func lcm(x: UInt8, y: UInt8): UInt8 {
    let l = __w242_lcm_check(UInt64(x), UInt64(y), UInt64(255))
    if (l > UInt64(255)) {
        throw IllegalArgumentException("The result is out of the UInt8 range.")
    }
    return UInt8(l)
}
func lcm(x: UInt16, y: UInt16): UInt16 {
    let l = __w242_lcm_check(UInt64(x), UInt64(y), UInt64(65535))
    if (l > UInt64(65535)) {
        throw IllegalArgumentException("The result is out of the UInt16 range.")
    }
    return UInt16(l)
}
func lcm(x: UInt32, y: UInt32): UInt32 {
    let l = __w242_lcm_check(UInt64(x), UInt64(y), UInt64(4294967295))
    if (l > UInt64(4294967295)) {
        throw IllegalArgumentException("The result is out of the UInt32 range.")
    }
    return UInt32(l)
}
func lcm(x: UInt64, y: UInt64): UInt64 {
    if (x == UInt64(0) || y == UInt64(0)) {
        return UInt64(0)
    }
    let g = __w242_gcd_u(x, y)
    let a = x / g
    if (a > UInt64.Max / y) {
        throw IllegalArgumentException("The result is out of the UInt64 range.")
    }
    return a * y
}

// ───────────────────────── 浮点助手 ─────────────────────────

func __w242_isnan(x: Float64): Bool {
    return x != x
}

func __w242_isinf(x: Float64): Bool {
    return x == Float64.Inf || x == -Float64.Inf
}

func __w242_pi(): Float64 { return 3.141592653589793 }
func __w242_pi2(): Float64 { return 1.5707963267948966 }
func __w242_pi4(): Float64 { return 0.7853981633974483 }
func __w242_ln2(): Float64 { return 0.6931471805599453 }

func __w242_atan_pos(z: Float64): Float64 {
    // z >= 0
    var a = z
    var add = 0.0
    if (a > 1.0) {
        a = 1.0 / a
        add = __w242_pi2()
    }
    var add2 = 0.0
    if (a > 0.41421356237309503) {
        a = (a - 1.0) / (a + 1.0)
        add2 = __w242_pi4()
    }
    let a2 = a * a
    var term = a
    var sum = a
    var n: Int64 = 1
    while (n < 32) {
        term = -term * a2
        sum = sum + term / Float64(2 * n + 1)
        n = n + 1
    }
    let r = add2 + sum
    if (add > 0.0) {
        return add - r
    }
    return r
}

func __w242_atan64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (x < 0.0) { return -__w242_atan_pos(-x) }
    return __w242_atan_pos(x)
}

func __w242_atan2_64(y: Float64, x: Float64): Float64 {
    if (__w242_isnan(x) || __w242_isnan(y)) { return Float64.NaN }
    let ay = if (y < 0.0) { -y } else { y }
    let ax = if (x < 0.0) { -x } else { x }
    if (x == 0.0 && y == 0.0) {
        if (x.toBits() != UInt64(0)) {
            // x = -0.0
            if (y.toBits() != UInt64(0)) { return -__w242_pi() }
            return __w242_pi()
        }
        if (y.toBits() != UInt64(0)) { return -0.0 }
        return 0.0
    }
    if (x == 0.0) {
        if (y > 0.0) { return __w242_pi2() }
        return -__w242_pi2()
    }
    var r = 0.0
    if (__w242_isinf(ay) && __w242_isinf(ax)) {
        r = __w242_pi4()
    } else {
        r = __w242_atan64(ay / ax)
    }
    if (x < 0.0) {
        r = __w242_pi() - r
    }
    // 符号按 y 的位型（含 -0.0）：atan2(-0.0, -1.0) = -π。
    if (y < 0.0 || (y == 0.0 && y.toBits() != UInt64(0))) {
        return -r
    }
    return r
}

func __w242_exp2(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (x > 1024.0) { return Float64.Inf }
    if (x < -1075.0) { return 0.0 }
    if (x == 0.0) { return 1.0 }
    return exp(x * __w242_ln2())
}

func __w242_log2(x: Float64): Float64 {
    if (x == 1.0) { return 0.0 }
    return log(x) * 1.4426950408889634
}

func __w242_log10(x: Float64): Float64 {
    if (x == 1.0) { return 0.0 }
    return log(x) * 0.4342944819032518
}

func __w242_asin64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (x > 1.0 || x < -1.0) {
        throw IllegalArgumentException("The input parameter is invalid. Please enter a correct parameter.")
    }
    if (x == 1.0) { return __w242_pi2() }
    if (x == -1.0) { return -__w242_pi2() }
    let ax = if (x < 0.0) { -x } else { x }
    // 小 |x|：级数 x + x^3/6（半角公式在 |x|~1e-300 时 (1-x)/(1+x) 舍入为 1 → 0）
    if (ax < 1.0e-4) {
        return x + x * x * x / 6.0
    }
    // asin(x) = sign(x) * (pi/2 - 2*atan(sqrt((1-|x|)/(1+|x|))))
    let t = __w242_atan64(sqrt((1.0 - ax) / (1.0 + ax)))
    let r = __w242_pi2() - 2.0 * t
    if (x < 0.0) { return -r }
    return r
}

func __w242_acos64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (x > 1.0 || x < -1.0) {
        throw IllegalArgumentException("The input parameter is invalid. Please enter a correct parameter.")
    }
    if (x == 1.0) { return 0.0 }
    // acos(x) = 2*atan(sqrt((1-x)/(1+x)))
    let t = __w242_atan64(sqrt((1.0 - x) / (1.0 + x)))
    return 2.0 * t
}

func __w242_sinh64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (x > 710.0) { return Float64.Inf }
    if (x < -710.0) { return -Float64.Inf }
    let sa = if (x < 0.0) { -x } else { x }
    if (sa < 1.0e-4) { return x + x * x * x / 6.0 }
    let a = exp(x)
    let b = 1.0 / a
    return (a - b) * 0.5
}

func __w242_cosh64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    let ax = if (x < 0.0) { -x } else { x }
    if (ax > 710.0) { return Float64.Inf }
    let a = exp(ax)
    let b = 1.0 / a
    return (a + b) * 0.5
}

func __w242_tanh64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (x > 20.0) { return 1.0 }
    if (x < -20.0) { return -1.0 }
    let ta = if (x < 0.0) { -x } else { x }
    if (ta < 1.0e-4) { return x - x * x * x / 3.0 }
    let a = exp(2.0 * x)
    return (a - 1.0) / (a + 1.0)
}

func __w242_asinh64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (__w242_isinf(x)) { return x }
    let ax = if (x < 0.0) { -x } else { x }
    if (ax < 1.0e-4) { return x - x * x * x / 6.0 }
    var r = 0.0
    if (ax > 1.0e150) {
        r = log(ax) + __w242_ln2()
    } else {
        r = log(ax + sqrt(ax * ax + 1.0))
    }
    if (x < 0.0) { return -r }
    return r
}

func __w242_acosh64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (x < 1.0) {
        throw IllegalArgumentException("The input parameter is invalid. Please enter a correct parameter.")
    }
    if (__w242_isinf(x)) { return x }
    if (x > 1.0e150) {
        return log(x) + __w242_ln2()
    }
    return log(x + sqrt(x * x - 1.0))
}

func __w242_atanh64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (x >= 1.0 || x <= -1.0) {
        throw IllegalArgumentException("The input parameter is invalid. Please enter a correct parameter.")
    }
    let aa = if (x < 0.0) { -x } else { x }
    if (aa < 1.0e-4) { return x + x * x * x / 3.0 }
    return 0.5 * log((1.0 + x) / (1.0 - x))
}

func __w242_cbrt64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (x == 0.0) { return x }
    if (__w242_isinf(x)) { return x }
    let ax = if (x < 0.0) { -x } else { x }
    let r = exp(log(ax) / 3.0)
    if (x < 0.0) { return -r }
    return r
}

func __w242_fmod64(x: Float64, y: Float64): Float64 {
    if (__w242_isnan(x) || __w242_isnan(y)) { return Float64.NaN }
    if (__w242_isinf(x) || y == 0.0) {
        throw IllegalArgumentException("The input parameter is invalid. Please enter a correct parameter.")
    }
    if (__w242_isinf(y)) { return x }
    let sx = if (x < 0.0) { -1.0 } else { 1.0 }
    var r = if (x < 0.0) { -x } else { x }
    let ay = if (y < 0.0) { -y } else { y }
    if (r < ay) { return x }
    while (r >= ay) {
        var s = ay
        while (s * 2.0 <= r) {
            s = s * 2.0
        }
        r = r - s
    }
    return sx * r
}

/// erf 级数（|x| < 2）：erf(x) = 2/sqrt(pi) * sum (-1)^n x^(2n+1)/(n!(2n+1))
func __w242_erf_series(x: Float64): Float64 {
    let x2 = x * x
    var term = x
    var sum = x
    var n: Int64 = 0
    while (n < 60) {
        term = -term * x2 * Float64(2 * n + 1) / (Float64(n + 1) * Float64(2 * n + 3))
        sum = sum + term
        n = n + 1
    }
    return sum * 1.1283791670955126
}

/// erfc 的连分式（x >= 2）：
/// erfc(x) = exp(-x^2)/sqrt(pi) * 1/(x + (1/2)/(x + 1/(x + (3/2)/(x + 2/(x + ...)))))
func __w242_erfc_cf(x: Float64): Float64 {
    var f = 0.0
    var k: Int64 = 60
    while (k >= 1) {
        f = Float64(k) * 0.5 / (x + f)
        k = k - 1
    }
    let cf = 1.0 / (x + f)
    return exp(-x * x) * 0.5641895835477563 * cf
}

func __w242_erf64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    if (x == 0.0) { return x }
    if (__w242_isinf(x)) {
        if (x > 0.0) { return 1.0 }
        return -1.0
    }
    let ax = if (x < 0.0) { -x } else { x }
    var r = 0.0
    if (ax < 2.0) {
        r = __w242_erf_series(ax)
    } else {
        r = 1.0 - __w242_erfc_cf(ax)
    }
    if (x < 0.0) { return -r }
    return r
}

/// Lanczos（g=7, n=9）近似，正半轴相对误差 ~1e-15。
func __w242_gamma_lanczos(x: Float64): Float64 {
    let z = x - 1.0
    let c0 = 0.99999999999980993
    let c1 = 676.5203681218851
    let c2 = -1259.1392167224028
    let c3 = 771.32342877765313
    let c4 = -176.61502916214059
    let c5 = 12.507343278686905
    let c6 = -0.13857109526572012
    let c7 = 9.9843695780195716e-6
    let c8 = 1.5056327351493116e-7
    var s = c0
    s = s + c1 / (z + 1.0)
    s = s + c2 / (z + 2.0)
    s = s + c3 / (z + 3.0)
    s = s + c4 / (z + 4.0)
    s = s + c5 / (z + 5.0)
    s = s + c6 / (z + 6.0)
    s = s + c7 / (z + 7.0)
    s = s + c8 / (z + 8.0)
    let t = z + 7.5
    let r = 2.5066282746310002 * exp((z + 0.5) * log(t) - t) * s
    return r
}

func __w242_gamma64(x: Float64): Float64 {
    if (__w242_isnan(x)) { return x }
    // cjc/libm tgamma：±0 → ±inf；+inf → +inf；-inf → NaN。
    if (x == 0.0) {
        if (x.toBits() != UInt64(0)) { return -Float64.Inf }
        return Float64.Inf
    }
    if (__w242_isinf(x)) {
        if (x > 0.0) { return Float64.Inf }
        return Float64.NaN
    }
    if (x < 0.0) {
        // 负整数为极点 → NaN
        if (x == trunc(x)) { return Float64.NaN }
        // 反射公式：Gamma(x) = pi / (sin(pi x) * Gamma(1-x))
        let s = sin(__w242_pi() * x)
        return __w242_pi() / (s * __w242_gamma_lanczos(1.0 - x))
    }
    return __w242_gamma_lanczos(x)
}

// ───────────────────────── 浮点 format 精度 ─────────────────────────

/// `Float64.format(".N")` 的精度说明（cjc：宽度省略、精度 N 位小数，
/// 四舍五入）。编译器 format 降级在存在本函数时优先调用它。
func __w242_f64_format(x: Float64, prec: Int64): String {
    if (x != x) { return "nan" }
    if (x == Float64.Inf) { return "inf" }
    if (x == -Float64.Inf) { return "-inf" }
    if (prec <= 0) { return x.toString() }
    var p = prec
    if (p > 17) { p = 17 }
    var neg = x < 0.0
    if (!neg && x == 0.0 && x.toBits() != UInt64(0)) { neg = true }
    var ax = if (neg) { -x } else { x }
    if (ax >= 9.0e18) { return x.toString() }
    var scale = 1.0
    var i: Int64 = 0
    while (i < p) {
        scale = scale * 10.0
        i = i + 1
    }
    var ipart = trunc(ax)
    let frac = ax - ipart
    var d = Int64(frac * scale + 0.5)
    let si = Int64(scale)
    if (d >= si) {
        d = d - si
        ipart = ipart + 1.0
    }
    let dstr = d.toString()
    var pad = p - Int64(dstr.size)
    var zeros = ""
    var j: Int64 = 0
    while (j < pad) {
        zeros = zeros + "0"
        j = j + 1
    }
    let body = Int64(ipart).toString() + "." + zeros + dstr
    if (neg) { return "-" + body }
    return body
}

// ───────────────────────── 公开浮点函数 ─────────────────────────

func atan(x: Float64): Float64 { return __w242_atan64(x) }
func atan(x: Float32): Float32 { return Float32(__w242_atan64(Float64(x))) }
func atan(x: Float16): Float16 { return Float16(__w242_atan64(Float64(x))) }

func atan2(y: Float64, x: Float64): Float64 { return __w242_atan2_64(y, x) }
func atan2(y: Float32, x: Float32): Float32 {
    return Float32(__w242_atan2_64(Float64(y), Float64(x)))
}
func atan2(y: Float16, x: Float16): Float16 {
    return Float16(__w242_atan2_64(Float64(y), Float64(x)))
}

func asin(x: Float64): Float64 { return __w242_asin64(x) }
func asin(x: Float32): Float32 { return Float32(__w242_asin64(Float64(x))) }
func asin(x: Float16): Float16 { return Float16(__w242_asin64(Float64(x))) }

func acos(x: Float64): Float64 { return __w242_acos64(x) }
func acos(x: Float32): Float32 { return Float32(__w242_acos64(Float64(x))) }
func acos(x: Float16): Float16 { return Float16(__w242_acos64(Float64(x))) }

func sinh(x: Float64): Float64 { return __w242_sinh64(x) }
func sinh(x: Float32): Float32 { return Float32(__w242_sinh64(Float64(x))) }
func sinh(x: Float16): Float16 { return Float16(__w242_sinh64(Float64(x))) }

func cosh(x: Float64): Float64 { return __w242_cosh64(x) }
func cosh(x: Float32): Float32 { return Float32(__w242_cosh64(Float64(x))) }
func cosh(x: Float16): Float16 { return Float16(__w242_cosh64(Float64(x))) }

func tanh(x: Float64): Float64 { return __w242_tanh64(x) }
func tanh(x: Float32): Float32 { return Float32(__w242_tanh64(Float64(x))) }
func tanh(x: Float16): Float16 { return Float16(__w242_tanh64(Float64(x))) }

func asinh(x: Float64): Float64 { return __w242_asinh64(x) }
func asinh(x: Float32): Float32 { return Float32(__w242_asinh64(Float64(x))) }
func asinh(x: Float16): Float16 { return Float16(__w242_asinh64(Float64(x))) }

func acosh(x: Float64): Float64 { return __w242_acosh64(x) }
func acosh(x: Float32): Float32 { return Float32(__w242_acosh64(Float64(x))) }
func acosh(x: Float16): Float16 { return Float16(__w242_acosh64(Float64(x))) }

func atanh(x: Float64): Float64 { return __w242_atanh64(x) }
func atanh(x: Float32): Float32 { return Float32(__w242_atanh64(Float64(x))) }
func atanh(x: Float16): Float16 { return Float16(__w242_atanh64(Float64(x))) }

func cbrt(x: Float64): Float64 { return __w242_cbrt64(x) }
func cbrt(x: Float32): Float32 { return Float32(__w242_cbrt64(Float64(x))) }
func cbrt(x: Float16): Float16 { return Float16(__w242_cbrt64(Float64(x))) }

func erf(x: Float64): Float64 { return __w242_erf64(x) }
func erf(x: Float32): Float32 { return Float32(__w242_erf64(Float64(x))) }
func erf(x: Float16): Float16 { return Float16(__w242_erf64(Float64(x))) }

func gamma(x: Float64): Float64 { return __w242_gamma64(x) }
func gamma(x: Float32): Float32 { return Float32(__w242_gamma64(Float64(x))) }
func gamma(x: Float16): Float16 { return Float16(__w242_gamma64(Float64(x))) }

func exp2(x: Float64): Float64 { return __w242_exp2(x) }
func exp2(x: Float32): Float32 { return Float32(__w242_exp2(Float64(x))) }
func exp2(x: Float16): Float16 { return Float16(__w242_exp2(Float64(x))) }

func log2(x: Float64): Float64 { return __w242_log2(x) }
func log2(x: Float32): Float32 { return Float32(__w242_log2(Float64(x))) }
func log2(x: Float16): Float16 { return Float16(__w242_log2(Float64(x))) }

func log10(x: Float64): Float64 { return __w242_log10(x) }
func log10(x: Float32): Float32 { return Float32(__w242_log10(Float64(x))) }
func log10(x: Float16): Float16 { return Float16(__w242_log10(Float64(x))) }

func fmod(x: Float64, y: Float64): Float64 { return __w242_fmod64(x, y) }
func fmod(x: Float32, y: Float32): Float32 {
    return Float32(__w242_fmod64(Float64(x), Float64(y)))
}
func fmod(x: Float16, y: Float16): Float16 {
    return Float16(__w242_fmod64(Float64(x), Float64(y)))
}

func logBase(x: Float64, base: Float64): Float64 {
    if (x <= 0.0 || base <= 0.0 || base == 1.0) {
        throw IllegalArgumentException("The input parameter is invalid. Please enter a correct parameter.")
    }
    return log(x) / log(base)
}
func logBase(x: Float32, base: Float32): Float32 {
    return Float32(logBase(Float64(x), Float64(base)))
}
func logBase(x: Float16, base: Float16): Float16 {
    return Float16(logBase(Float64(x), Float64(base)))
}

// ───────────────────────── pow ─────────────────────────

func __w242_pow_int(x: Float64, n: Int64): Float64 {
    // n >= 0；x 任意有限值
    var r = 1.0
    var b = x
    var k = n
    while (k > 0) {
        if ((k & 1) == 1) {
            r = r * b
        }
        b = b * b
        k = k >> 1
    }
    return r
}

func __w242_pow64(x: Float64, y: Float64): Float64 {
    if (y == 0.0) { return 1.0 }
    if (__w242_isnan(x) || __w242_isnan(y)) { return Float64.NaN }
    if (x == 1.0) { return 1.0 }
    let ax = if (x < 0.0) { -x } else { x }
    if (__w242_isinf(y)) {
        if (ax > 1.0) {
            if (y > 0.0) { return Float64.Inf }
            return 0.0
        }
        if (ax < 1.0) {
            if (y > 0.0) { return 0.0 }
            return Float64.Inf
        }
        return 1.0
    }
    if (__w242_isinf(x)) {
        if (y > 0.0) {
            if (x < 0.0) {
                // 整数指数奇偶决定符号；非整数指数 → inf（cjc 对负无穷非整数指数为 inf）
                return Float64.Inf
            }
            return Float64.Inf
        }
        return 0.0
    }
    if (x == 0.0) {
        if (y > 0.0) { return x }
        return Float64.Inf
    }
    if (y == trunc(y)) {
        let ay = if (y < 0.0) { -y } else { y }
        if (ay < 9.0e18) {
            let n = Int64(ay)
            var m = __w242_pow_int(ax, n)
            let odd = (n & 1) == 1
            if (y < 0.0) { m = 1.0 / m }
            if (x < 0.0 && odd) { return -m }
            return m
        }
        if (ax > 1.0) {
            if (y > 0.0) { return Float64.Inf }
            return 0.0
        }
        if (ax < 1.0) {
            if (y > 0.0) { return 0.0 }
            return Float64.Inf
        }
        return 1.0
    }
    if (x < 0.0) { return Float64.NaN }
    return exp(y * log(x))
}

func pow(x: Float64, y: Float64): Float64 { return __w242_pow64(x, y) }
func pow(x: Float64, n: Int64): Float64 { return __w242_pow64(x, Float64(n)) }
func pow(x: Float32, y: Float32): Float32 {
    return Float32(__w242_pow64(Float64(x), Float64(y)))
}
func pow(x: Float32, n: Int32): Float32 {
    let d = if (n >= 0) {
        Float32(__w242_pow_int(Float64(x), Int64(n)))
    } else {
        Float32(1.0 / __w242_pow_int(Float64(x), -Int64(n)))
    }
    return d
}

// ───────────────────────── max / min（浮点：NaN 传染）─────────────────────────

func max(a: Float64, b: Float64): Float64 {
    if (__w242_isnan(a) || __w242_isnan(b)) { return Float64.NaN }
    if (a > b) { return a }
    return b
}
func max(a: Float64, b: Float64, c: Float64): Float64 { return max(max(a, b), c) }
func max(a: Float64, b: Float64, c: Float64, d: Float64): Float64 {
    return max(max(a, b), max(c, d))
}
func max(a: Float32, b: Float32): Float32 {
    if (__w242_isnan(Float64(a)) || __w242_isnan(Float64(b))) { return Float32.NaN }
    if (a > b) { return a }
    return b
}
func max(a: Float32, b: Float32, c: Float32, d: Float32): Float32 {
    return max(max(a, b), max(c, d))
}
func max(a: Float16, b: Float16): Float16 {
    if (__w242_isnan(Float64(a)) || __w242_isnan(Float64(b))) { return Float16.NaN }
    if (a > b) { return a }
    return b
}
func max(a: Float16, b: Float16, c: Float16, d: Float16): Float16 {
    return max(max(a, b), max(c, d))
}

func min(a: Float64, b: Float64): Float64 {
    if (__w242_isnan(a) || __w242_isnan(b)) { return Float64.NaN }
    if (a < b) { return a }
    return b
}
func min(a: Float64, b: Float64, c: Float64): Float64 { return min(min(a, b), c) }
func min(a: Float64, b: Float64, c: Float64, d: Float64): Float64 {
    return min(min(a, b), min(c, d))
}
func min(a: Float32, b: Float32): Float32 {
    if (__w242_isnan(Float64(a)) || __w242_isnan(Float64(b))) { return Float32.NaN }
    if (a < b) { return a }
    return b
}
func min(a: Float16, b: Float16): Float16 {
    if (__w242_isnan(Float64(a)) || __w242_isnan(Float64(b))) { return Float16.NaN }
    if (a < b) { return a }
    return b
}

// ───────────────────────── clamp ─────────────────────────

func clamp(v: Float64, min: Float64, max: Float64): Float64 {
    if (__w242_isnan(min) || __w242_isnan(max) || min > max) {
        throw IllegalArgumentException("Check parameter min:'${min}' or max:'${max}'.")
    }
    if (v < min) { return min }
    if (v > max) { return max }
    return v
}
func clamp(v: Float32, min: Float32, max: Float32): Float32 {
    return Float32(clamp(Float64(v), Float64(min), Float64(max)))
}
func clamp(v: Float16, min: Float16, max: Float16): Float16 {
    return Float16(clamp(Float64(v), Float64(min), Float64(max)))
}

// ───────────────────────── 静态成员（extend）─────────────────────────

extend Float64 {
    public static func GetPI(): Float64 { return 3.141592653589793 }
    public static func GetE(): Float64 { return 2.718281828459045 }
    public static func getPI(): Float64 { return 3.141592653589793 }
    public static func getE(): Float64 { return 2.718281828459045 }
    public static func getMax(): Float64 { return Float64.Max }
    public static func getMin(): Float64 { return -Float64.Max }
    public static func getNaN(): Float64 { return Float64.NaN }
    public static func getInf(): Float64 { return Float64.Inf }
    public static func getMinDenormal(): Float64 { return Float64.fromBits(UInt64(1)) }
    public static func getMinNormal(): Float64 {
        return Float64.fromBits(UInt64(1) << 52)
    }
    public static func max(a: Float64, b: Float64): Float64 {
        if (__w242_isnan(a) || __w242_isnan(b)) { return Float64.NaN }
        if (a > b) { return a }
        return b
    }
    public static func max(a: Float64, b: Float64, c: Float64, d: Float64): Float64 {
        return Float64.max(Float64.max(a, b), Float64.max(c, d))
    }
    public static func min(a: Float64, b: Float64): Float64 {
        if (__w242_isnan(a) || __w242_isnan(b)) { return Float64.NaN }
        if (a < b) { return a }
        return b
    }
    public static func min(a: Float64, b: Float64, c: Float64, d: Float64): Float64 {
        return Float64.min(Float64.min(a, b), Float64.min(c, d))
    }
}

extend Float32 {
    public static func GetPI(): Float32 { return Float32(3.141592653589793) }
    public static func GetE(): Float32 { return Float32(2.718281828459045) }
    public static func getPI(): Float32 { return Float32(3.141592653589793) }
    public static func getE(): Float32 { return Float32(2.718281828459045) }
    public static func getMax(): Float32 { return Float32.Max }
    public static func getMin(): Float32 { return Float32(-Float32.Max) }
    public static func getNaN(): Float32 { return Float32.NaN }
    public static func getInf(): Float32 { return Float32.Inf }
    public static func getMinDenormal(): Float32 { return Float32.fromBits(UInt32(1)) }
    public static func getMinNormal(): Float32 { return Float32.fromBits(UInt32(1) << 23) }
    public static func max(a: Float32, b: Float32): Float32 {
        if (__w242_isnan(Float64(a)) || __w242_isnan(Float64(b))) { return Float32.NaN }
        if (a > b) { return a }
        return b
    }
    public static func max(a: Float32, b: Float32, c: Float32, d: Float32): Float32 {
        return Float32.max(Float32.max(a, b), Float32.max(c, d))
    }
    public static func min(a: Float32, b: Float32): Float32 {
        if (__w242_isnan(Float64(a)) || __w242_isnan(Float64(b))) { return Float32.NaN }
        if (a < b) { return a }
        return b
    }
    public static func min(a: Float32, b: Float32, c: Float32, d: Float32): Float32 {
        return Float32.min(Float32.min(a, b), Float32.min(c, d))
    }
}

extend Float16 {
    public static func GetPI(): Float16 { return Float16(3.141592653589793) }
    public static func GetE(): Float16 { return Float16(2.718281828459045) }
    public static func getPI(): Float16 { return Float16(3.141592653589793) }
    public static func getE(): Float16 { return Float16(2.718281828459045) }
    public static func getMax(): Float16 { return Float16.Max }
    public static func getMin(): Float16 { return Float16.Min }
    public static func getNaN(): Float16 { return Float16.NaN }
    public static func getInf(): Float16 { return Float16.Inf }
    public static func getMinDenormal(): Float16 { return Float16(5.960464477539063e-8) }
    public static func getMinNormal(): Float16 { return Float16(6.103515625e-5) }
    public static func max(a: Float16, b: Float16): Float16 {
        if (__w242_isnan(Float64(a)) || __w242_isnan(Float64(b))) { return Float16.NaN }
        if (a > b) { return a }
        return b
    }
    public static func max(a: Float16, b: Float16, c: Float16, d: Float16): Float16 {
        return Float16.max(Float16.max(a, b), Float16.max(c, d))
    }
    public static func min(a: Float16, b: Float16): Float16 {
        if (__w242_isnan(Float64(a)) || __w242_isnan(Float64(b))) { return Float16.NaN }
        if (a < b) { return a }
        return b
    }
    public static func min(a: Float16, b: Float16, c: Float16, d: Float16): Float16 {
        return Float16.min(Float16.min(a, b), Float16.min(c, d))
    }
}

extend Int8 {
    public static func getMax(): Int8 { return Int8.Max }
    public static func getMin(): Int8 { return Int8.Min }
    public static func isSigned(): Bool { return true }
}
extend Int16 {
    public static func getMax(): Int16 { return Int16.Max }
    public static func getMin(): Int16 { return Int16.Min }
    public static func isSigned(): Bool { return true }
}
extend Int32 {
    public static func getMax(): Int32 { return Int32.Max }
    public static func getMin(): Int32 { return Int32.Min }
    public static func isSigned(): Bool { return true }
}
extend Int64 {
    public static func getMax(): Int64 { return Int64.Max }
    public static func getMin(): Int64 { return Int64.Min }
    public static func isSigned(): Bool { return true }
}
extend IntNative {
    public static func getMax(): IntNative { return IntNative.Max }
    public static func getMin(): IntNative { return IntNative.Min }
    public static func isSigned(): Bool { return true }
}
extend UInt8 {
    public static func getMax(): UInt8 { return UInt8.Max }
    public static func getMin(): UInt8 { return UInt8.Min }
    public static func isSigned(): Bool { return false }
}
extend UInt16 {
    public static func getMax(): UInt16 { return UInt16.Max }
    public static func getMin(): UInt16 { return UInt16.Min }
    public static func isSigned(): Bool { return false }
}
extend UInt32 {
    public static func getMax(): UInt32 { return UInt32.Max }
    public static func getMin(): UInt32 { return UInt32.Min }
    public static func isSigned(): Bool { return false }
}
extend UInt64 {
    public static func getMax(): UInt64 { return UInt64.Max }
    public static func getMin(): UInt64 { return UInt64.Min }
    public static func isSigned(): Bool { return false }
}
extend UIntNative {
    public static func getMax(): UIntNative { return UIntNative.Max }
    public static func getMin(): UIntNative { return UIntNative.Min }
    public static func isSigned(): Bool { return false }
}

// ═══════════════════════════════════════════════════════════════════════
// w244a: std.math.numeric.BigInt（任意精度整数）的注入式实现。
//
// 表示：符号 + 幅值（32 位小端 limb，mag 为空表示 0）。与官方 stdlib 的
// 语义一致（cjc 1.0.5 实测）：除法向零截断、% 符号随被除数、>> 为算术右移
// （向 -inf 取整）、位运算按无限位二补码、toString(radix:) 大写字母、
// toBytes 为最小二补码大端字节序列、转换越界按 OverflowStrategy 处理。
// ═══════════════════════════════════════════════════════════════════════

enum OverflowStrategy {
    | Throwing
    | Wrapping
    | Saturating

    func toString(): String {
        match (this) {
            case Throwing => return "Throwing"
            case Wrapping => return "Wrapping"
            case Saturating => return "Saturating"
        }
    }
}

// ── 幅值（Array<UInt32> 小端）基础运算 ─────────────────────────────────

func __w244a_norm(a: Array<UInt32>): Array<UInt32> {
    var n = a.size
    while (n > 0 && a[n - 1] == 0) { n = n - 1 }
    if (n == a.size) { return a }
    let r = Array<UInt32>(n, repeat: 0)
    for (i in 0..n) { r[i] = a[i] }
    return r
}

func __w244a_cmp(a: Array<UInt32>, b: Array<UInt32>): Int64 {
    if (a.size != b.size) {
        if (a.size < b.size) { return -1 }
        return 1
    }
    var i = a.size - 1
    while (i >= 0) {
        if (a[i] != b[i]) {
            if (a[i] < b[i]) { return -1 }
            return 1
        }
        i = i - 1
    }
    return 0
}

func __w244a_add(a: Array<UInt32>, b: Array<UInt32>): Array<UInt32> {
    let n = if (a.size > b.size) { a.size } else { b.size }
    let r = Array<UInt32>(n + 1, repeat: 0)
    var carry: UInt64 = 0
    for (i in 0..n) {
        let av: UInt64 = if (i < a.size) { UInt64(a[i]) } else { 0 }
        let bv: UInt64 = if (i < b.size) { UInt64(b[i]) } else { 0 }
        let t = av + bv + carry
        r[i] = UInt32(t & 0xFFFFFFFF)
        carry = t >> 32
    }
    r[n] = UInt32(carry)
    return __w244a_norm(r)
}

// a >= b 前提
func __w244a_sub(a: Array<UInt32>, b: Array<UInt32>): Array<UInt32> {
    let r = Array<UInt32>(a.size, repeat: 0)
    var borrow: UInt64 = 0
    for (i in 0..a.size) {
        let av = UInt64(a[i])
        let bv: UInt64 = if (i < b.size) { UInt64(b[i]) } else { 0 }
        if (av < bv + borrow) {
            r[i] = UInt32(av + 0x100000000 - bv - borrow)
            borrow = 1
        } else {
            r[i] = UInt32(av - bv - borrow)
            borrow = 0
        }
    }
    return __w244a_norm(r)
}

func __w244a_mul(a: Array<UInt32>, b: Array<UInt32>): Array<UInt32> {
    if (a.size == 0 || b.size == 0) { return Array<UInt32>() }
    let r = Array<UInt32>(a.size + b.size, repeat: 0)
    for (i in 0..a.size) {
        var carry: UInt64 = 0
        let ai = UInt64(a[i])
        for (j in 0..b.size) {
            let t = ai * UInt64(b[j]) + UInt64(r[i + j]) + carry
            r[i + j] = UInt32(t & 0xFFFFFFFF)
            carry = t >> 32
        }
        var k = i + b.size
        while (carry != 0) {
            let t = UInt64(r[k]) + carry
            r[k] = UInt32(t & 0xFFFFFFFF)
            carry = t >> 32
            k = k + 1
        }
    }
    return __w244a_norm(r)
}

func __w244a_mul_small(a: Array<UInt32>, k: UInt64): Array<UInt32> {
    if (a.size == 0 || k == 0) { return Array<UInt32>() }
    let r = Array<UInt32>(a.size + 1, repeat: 0)
    var carry: UInt64 = 0
    for (i in 0..a.size) {
        let t = UInt64(a[i]) * k + carry
        r[i] = UInt32(t & 0xFFFFFFFF)
        carry = t >> 32
    }
    r[a.size] = UInt32(carry)
    return __w244a_norm(r)
}

func __w244a_divmod_small(a: Array<UInt32>, d: UInt64): (Array<UInt32>, UInt64) {
    let r = Array<UInt32>(a.size, repeat: 0)
    var rem: UInt64 = 0
    var i = a.size - 1
    while (i >= 0) {
        let cur = (rem << 32) | UInt64(a[i])
        r[i] = UInt32(cur / d)
        rem = cur % d
        i = i - 1
    }
    return (__w244a_norm(r), rem)
}

func __w244a_shl1(a: Array<UInt32>): Array<UInt32> {
    if (a.size == 0) { return a }
    let r = Array<UInt32>(a.size + 1, repeat: 0)
    var carry: UInt32 = 0
    for (i in 0..a.size) {
        r[i] = (a[i] << 1) | carry
        carry = a[i] >> 31
    }
    r[a.size] = carry
    return __w244a_norm(r)
}

func __w244a_shl(a: Array<UInt32>, n: Int64): Array<UInt32> {
    if (a.size == 0 || n == 0) { return a }
    let limbShift = n / 32
    let bitShift = n % 32
    let r = Array<UInt32>(a.size + limbShift + 1, repeat: 0)
    for (i in 0..a.size) {
        let t = UInt64(a[i]) << bitShift
        r[i + limbShift] = r[i + limbShift] | UInt32(t & 0xFFFFFFFF)
        r[i + limbShift + 1] = r[i + limbShift + 1] | UInt32(t >> 32)
    }
    return __w244a_norm(r)
}

func __w244a_shr(a: Array<UInt32>, n: Int64): Array<UInt32> {
    if (a.size == 0 || n == 0) { return a }
    let limbShift = n / 32
    if (limbShift >= a.size) { return Array<UInt32>() }
    let bitShift = n % 32
    let size = a.size - limbShift
    let r = Array<UInt32>(size, repeat: 0)
    for (i in 0..size) {
        let lo = UInt64(a[i + limbShift]) >> bitShift
        var hi: UInt64 = 0
        if (bitShift > 0 && i + limbShift + 1 < a.size) {
            hi = UInt64(a[i + limbShift + 1]) << (32 - bitShift)
        }
        r[i] = UInt32((lo | hi) & 0xFFFFFFFF)
    }
    return __w244a_norm(r)
}

func __w244a_cmp_len(rem: Array<UInt32>, remLen: Int64, b: Array<UInt32>): Int64 {
    if (remLen != b.size) {
        if (remLen < b.size) { return -1 }
        return 1
    }
    var i = remLen - 1
    while (i >= 0) {
        if (rem[i] != b[i]) {
            if (rem[i] < b[i]) { return -1 }
            return 1
        }
        i = i - 1
    }
    return 0
}

// 原地 : rem[0..remLen) -= b（要求 rem >= b），返回修剪后的 remLen。
func __w244a_sub_in_place(rem: Array<UInt32>, remLen0: Int64, b: Array<UInt32>): Int64 {
    var remLen = remLen0
    var borrow: UInt64 = 0
    var i = 0
    while (i < remLen) {
        let bv: UInt64 = if (i < b.size) { UInt64(b[i]) } else { 0 }
        let av = UInt64(rem[i])
        if (av < bv + borrow) {
            rem[i] = UInt32(av + 0x100000000 - bv - borrow)
            borrow = 1
        } else {
            rem[i] = UInt32(av - bv - borrow)
            borrow = 0
        }
        i = i + 1
    }
    while (remLen > 0 && rem[remLen - 1] == 0) { remLen = remLen - 1 }
    return remLen
}

// 二进制长除法（原地余数，避免每个比特分配数组：大数模幂在无 GC 的线性堆上
// 需要保持低分配量）。
func __w244a_divmod(a: Array<UInt32>, b: Array<UInt32>): (Array<UInt32>, Array<UInt32>) {
    if (__w244a_cmp(a, b) < 0) { return (Array<UInt32>(), a) }
    let q = Array<UInt32>(a.size, repeat: 0)
    let rem = Array<UInt32>(b.size + 1, repeat: 0)
    var remLen: Int64 = 0
    var bit = a.size * 32 - 1
    while (bit >= 0) {
        var carry: UInt32 = 0
        var k = 0
        while (k < remLen) {
            let nv = (rem[k] << 1) | carry
            carry = rem[k] >> 31
            rem[k] = nv
            k = k + 1
        }
        if (carry != 0) {
            rem[remLen] = carry
            remLen = remLen + 1
        }
        let limb = bit / 32
        let off = bit % 32
        if (((a[limb] >> off) & 1) == 1) {
            if (remLen == 0) {
                rem[0] = 1
                remLen = 1
            } else {
                rem[0] = rem[0] | 1
            }
        }
        if (__w244a_cmp_len(rem, remLen, b) >= 0) {
            remLen = __w244a_sub_in_place(rem, remLen, b)
            q[limb] = q[limb] | (UInt32(1) << off)
        }
        bit = bit - 1
    }
    let r = Array<UInt32>(remLen, repeat: 0)
    for (i in 0..remLen) { r[i] = rem[i] }
    return (__w244a_norm(q), r)
}

func __w244a_bitlen(a: Array<UInt32>): Int64 {
    if (a.size == 0) { return 0 }
    var w: Int64 = 0
    var u = a[a.size - 1]
    while (u != 0) {
        w = w + 1
        u = u >> 1
    }
    return (a.size - 1) * 32 + w
}

func __w244a_popcount(a: Array<UInt32>): Int64 {
    var c: Int64 = 0
    for (i in 0..a.size) {
        var u = a[i]
        while (u != 0) {
            c = c + 1
            u = u & (u - 1)
        }
    }
    return c
}

func __w244a_ctz_mag(a: Array<UInt32>): Int64 {
    var i = 0
    while (i < a.size) {
        if (a[i] != 0) {
            var c: Int64 = 0
            var u = a[i]
            while ((u & 1) == 0) {
                c = c + 1
                u = u >> 1
            }
            return i * 32 + c
        }
        i = i + 1
    }
    return a.size * 32
}

func __w244a_is_pow2(a: Array<UInt32>): Bool {
    return __w244a_popcount(a) == 1
}

func __w244a_u64_limbs(x: UInt64): Array<UInt32> {
    let lo = UInt32(x & 0xFFFFFFFF)
    let hi = UInt32(x >> 32)
    if (hi == 0) {
        if (lo == 0) { return Array<UInt32>() }
        return [lo]
    }
    return [lo, hi]
}

func __w244a_to_u64(a: Array<UInt32>): UInt64 {
    var r: UInt64 = 0
    if (a.size > 0) { r = UInt64(a[0]) }
    if (a.size > 1) { r = r | (UInt64(a[1]) << 32) }
    return r
}

func __w244a_to_twos(neg: Bool, mag: Array<UInt32>, ln: Int64): Array<UInt32> {
    let r = Array<UInt32>(ln, repeat: 0)
    let n = if (mag.size < ln) { mag.size } else { ln }
    for (i in 0..n) { r[i] = mag[i] }
    if (neg) {
        var carry: UInt64 = 1
        for (i in 0..ln) {
            let v = UInt64(!r[i]) + carry
            r[i] = UInt32(v & 0xFFFFFFFF)
            carry = v >> 32
        }
    }
    return r
}

func __w244a_from_twos(a: Array<UInt32>): (Bool, Array<UInt32>) {
    if (a.size == 0) { return (false, a) }
    if ((a[a.size - 1] >> 31) == 0) { return (false, __w244a_norm(a)) }
    let r = Array<UInt32>(a.size, repeat: 0)
    var carry: UInt64 = 1
    for (i in 0..a.size) {
        let v = UInt64(!a[i]) + carry
        r[i] = UInt32(v & 0xFFFFFFFF)
        carry = v >> 32
    }
    return (true, __w244a_norm(r))
}

func __w244a_mk(neg: Bool, mag0: Array<UInt32>): BigInt {
    let mag = __w244a_norm(mag0)
    if (mag.size == 0) { return BigInt(0, Array<UInt32>(), false) }
    let lo = __w244a_to_u64(mag)
    let hn: Int64 = if (mag.size > 2) { mag.size - 2 } else { 0 }
    let hi = Array<UInt32>(hn, repeat: 0)
    for (i in 0..hn) { hi[i] = mag[i + 2] }
    return BigInt(lo, hi, neg)
}

func __w244a_zero(): BigInt { return BigInt(0, Array<UInt32>(), false) }
func __w244a_one(): BigInt { return BigInt(1, Array<UInt32>(), false) }

func __w244a_mod_mag(a: Array<UInt32>, b: Array<UInt32>): Array<UInt32> {
    if (__w244a_cmp(a, b) < 0) { return a }
    let (_, r) = __w244a_divmod(a, b)
    return r
}

func __w244a_digit_value(c: Int64): Int64 {
    if (c >= 48 && c <= 57) { return c - 48 }
    if (c >= 65 && c <= 90) { return c - 65 + 10 }
    if (c >= 97 && c <= 122) { return c - 97 + 10 }
    return -1
}

func __w244a_parse_core(s: String, radix0: Int64, prefix_ok: Bool): BigInt {
    let n = s.size
    var i = 0
    var negative = false
    if (i < n) {
        let c = Int64(s[i])
        if (c == 45) {
            negative = true
            i = i + 1
        } else if (c == 43) {
            i = i + 1
        }
    }
    var radix = radix0
    if (prefix_ok && i + 2 <= n && Int64(s[i]) == 48) {
        let c2 = Int64(s[i + 1])
        if (c2 == 98 || c2 == 66) {
            radix = 2
            i = i + 2
        } else if (c2 == 111 || c2 == 79) {
            radix = 8
            i = i + 2
        } else if (c2 == 120 || c2 == 88) {
            radix = 16
            i = i + 2
        }
    }
    if (i >= n) { throw IllegalArgumentException("Invalid string.") }
    var mag: Array<UInt32> = Array<UInt32>()
    while (i < n) {
        let d = __w244a_digit_value(Int64(s[i]))
        if (d < 0 || d >= radix) { throw IllegalArgumentException("Invalid string.") }
        mag = __w244a_mul_small(mag, UInt64(radix))
        mag = __w244a_add(mag, __w244a_u64_limbs(UInt64(d)))
        i = i + 1
    }
    return __w244a_mk(negative, mag)
}

func __w244a_to_string_core(mag: Array<UInt32>, radix: Int64): String {
    if (mag.size == 0) { return "0" }
    let digits = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"
    let cap = mag.size * 32 + 1
    let buf = Array<Int64>(cap, repeat: 0)
    var cur = mag
    var pos = cap
    while (cur.size != 0) {
        let (q, rem) = __w244a_divmod_small(cur, UInt64(radix))
        pos = pos - 1
        buf[pos] = Int64(rem)
        cur = q
    }
    let sb = StringBuilder()
    var i = pos
    while (i < cap) {
        let d = buf[i]
        sb.append(digits[d..d + 1])
        i = i + 1
    }
    return sb.toString()
}

func __w244a_divmod_trunc(a: BigInt, b: BigInt): (BigInt, BigInt) {
    if (b.mag.size == 0) { throw ArithmeticException("Divided by zero!") }
    if (a.mag.size == 0) { return (__w244a_zero(), __w244a_zero()) }
    let (q, r) = __w244a_divmod(a.mag, b.mag)
    return (__w244a_mk(a.neg != b.neg, q), __w244a_mk(a.neg, r))
}

func __w244a_quo_rem_euclid(a: BigInt, b: BigInt): (BigInt, BigInt) {
    let (q0, r0) = __w244a_divmod_trunc(a, b)
    if (!r0.neg) { return (q0, r0) }
    // r0 < 0: q = q0 - sign(b), r = r0 + |b|
    let q1 = if (b.neg) { q0 + __w244a_one() } else { q0 - __w244a_one() }
    let r1 = r0 + __w244a_mk(false, b.mag)
    return (q1, r1)
}

func __w244a_egcd(n: BigInt, m: BigInt): (BigInt, BigInt) {
    if (m.mag.size == 0) {
        if (!(n.mag.size == 1 && n.mag[0] == 1)) {
            throw IllegalArgumentException("The BigInt is not relatively prime with the input.")
        }
        return (__w244a_one(), __w244a_zero())
    }
    let (q, r) = __w244a_quo_rem_euclid(n, m)
    let (x, y) = __w244a_egcd(m, r)
    return (y, x - q * y)
}

func __w244a_hash_mul31(h: UInt64): UInt64 {
    let mask = UInt64(0xFFFFFFFF)
    let lo = h & mask
    let hi = h >> 32
    let lo31 = lo * UInt64(31)
    let hi31 = hi * UInt64(31) + (lo31 >> 32)
    return (lo31 & mask) + (hi31 << 32)
}

func __w244a_hash_add(h: UInt64, limb: UInt64): UInt64 {
    if (limb == 0) { return h }
    let rem = (!limb) + UInt64(1)
    if (h >= rem) { return h - rem }
    return h + limb
}

func __w244a_neg_u64(u: UInt64): UInt64 {
    if (u == 0) { return 0 }
    return (!u) + UInt64(1)
}

func __w244a_get_bits(mag: Array<UInt32>, start: Int64, nbits: Int64): UInt64 {
    var res: UInt64 = 0
    var i: Int64 = 0
    while (i < nbits) {
        let bit = start + i
        let limb = bit / 32
        let off = bit % 32
        var v: UInt64 = 0
        if (limb >= 0 && limb < mag.size) {
            v = (UInt64(mag[limb]) >> off) & UInt64(1)
        }
        res = res | (v << i)
        i = i + 1
    }
    return res
}

func __w244a_any_bits_below(mag: Array<UInt32>, nbits: Int64): Bool {
    if (nbits <= 0) { return false }
    let fullLimbs = nbits / 32
    var i: Int64 = 0
    while (i < fullLimbs) {
        if (i < mag.size && mag[i] != 0) { return true }
        i = i + 1
    }
    let rem = nbits % 32
    if (rem > 0 && fullLimbs < mag.size) {
        let mask = (UInt64(1) << rem) - 1
        if ((UInt64(mag[fullLimbs]) & mask) != 0) { return true }
    }
    return false
}

func __w244a_to_f64_mag(mag: Array<UInt32>): Float64 {
    if (mag.size == 0) { return 0.0 }
    let l = __w244a_bitlen(mag)
    if (l <= 53) {
        var v: Float64 = 0.0
        var i = mag.size - 1
        while (i >= 0) {
            let limb = mag[i]
            v = v * 4294967296.0 + Float64(Int64(limb >> 16)) * 65536.0 + Float64(Int64(limb & 0xFFFF))
            i = i - 1
        }
        return v
    }
    var m = __w244a_get_bits(mag, l - 53, 53)
    var e = l - 53
    let roundIdx = l - 54
    if (roundIdx >= 0 && __w244a_get_bits(mag, roundIdx, 1) == 1) {
        if (((m & 1) == 1) || __w244a_any_bits_below(mag, roundIdx)) {
            m = m + 1
            if (m == (UInt64(1) << 53)) {
                m = m >> 1
                e = e + 1
            }
        }
    }
    var v = Float64(Int64(m))
    var k: Int64 = 0
    while (k < e) {
        v = v * 2.0
        k = k + 1
    }
    return v
}

func __w244a_abs(i: BigInt): BigInt {
    return __w244a_mk(false, i.mag)
}

func __w244a_sqrt_mag(i: BigInt): BigInt {
    if (i.mag.size == 0) { return __w244a_zero() }
    if (i.neg) {
        throw IllegalArgumentException("The BigInt be used to calculate the square root must >= 0.")
    }
    let b = __w244a_bitlen(i.mag)
    var x = __w244a_mk(false, __w244a_shl([UInt32(1)], (b + 1) / 2))
    let two = __w244a_mk(false, [UInt32(2)])
    while (true) {
        let y = (x + i / x) / two
        if (__w244a_cmp(y.mag, x.mag) >= 0) { return x }
        x = y
    }
}

func __w244a_bytes_of_mag(mag: Array<UInt32>, nb: Int64): Array<Byte> {
    let b = Array<Byte>(nb, repeat: 0)
    var k = 0
    while (k < nb) {
        let limbIdx = k / 4
        let byteInLimb = k % 4
        var v: UInt32 = 0
        if (limbIdx < mag.size) { v = mag[limbIdx] }
        b[k] = UInt8((v >> (byteInLimb * 8)) & 0xFF)
        k = k + 1
    }
    return b
}

func __w244a_from_bytes(b: Array<Byte>): BigInt {
    if (b.size == 0) { throw IllegalArgumentException("The size of bytes cannot be zero!") }
    let neg = (Int64(b[0]) & 0x80) != 0
    let nb = b.size
    let lb = Array<Byte>(nb, repeat: 0)
    for (k in 0..nb) { lb[k] = b[nb - 1 - k] }
    if (neg) {
        var carry: Int64 = 1
        for (k in 0..nb) {
            let v = (255 - Int64(lb[k])) + carry
            lb[k] = UInt8(v & 0xFF)
            carry = v >> 8
        }
    }
    let nlimbs = (nb + 3) / 4
    let mag = Array<UInt32>(nlimbs, repeat: 0)
    for (k in 0..nb) {
        mag[k / 4] = mag[k / 4] | (UInt32(Int64(lb[k])) << ((k % 4) * 8))
    }
    return __w244a_mk(neg, mag)
}

func __w244a_from_signmag(sign: Bool, b: Array<Byte>): BigInt {
    var any = false
    for (k in 0..b.size) {
        if (b[k] != 0) { any = true }
    }
    if (!any) {
        if (!sign) {
            throw IllegalArgumentException("The size or the value of magnitude cannot be zero if sign is true!")
        }
        return __w244a_zero()
    }
    let nb = b.size
    let nlimbs = (nb + 3) / 4
    let mag = Array<UInt32>(nlimbs, repeat: 0)
    for (k in 0..nb) {
        let pos = nb - 1 - k
        mag[pos / 4] = mag[pos / 4] | (UInt32(Int64(b[k])) << ((pos % 4) * 8))
    }
    return __w244a_mk(!sign, mag)
}

func __w244a_from_i64(x: Int64): BigInt {
    if (x >= 0) { return __w244a_mk(false, __w244a_u64_limbs(UInt64(x))) }
    let u = UInt64(-(x + 1)) + UInt64(1)
    return __w244a_mk(true, __w244a_u64_limbs(u))
}

func __w244a_from_u64(x: UInt64): BigInt {
    return __w244a_mk(false, __w244a_u64_limbs(x))
}

func __w244a_from_f64(x: Float64): BigInt {
    if (x != x || x == 1.0e308 * 10.0 || x == -1.0e308 * 10.0) {
        throw IllegalArgumentException("Float value cannot be Inf or NaN.")
    }
    var v = x
    var negative = false
    if (v < 0.0) {
        negative = true
        v = -v
    }
    let cap: Int64 = 40
    let limbs = Array<UInt32>(cap, repeat: 0)
    var n: Int64 = 0
    while (v >= 4294967296.0 && n < cap - 1) {
        let q = floor(v / 4294967296.0)
        let rem = v - q * 4294967296.0
        limbs[n] = UInt32(Int64(rem))
        v = q
        n = n + 1
    }
    if (n < cap) {
        limbs[n] = UInt32(Int64(v))
        n = n + 1
    }
    return __w244a_mk(negative, limbs[0..n])
}

func __w244a_random(sign: Bool, bitLen: Int64, rand: Random): BigInt {
    if (bitLen <= 0) {
        throw IllegalArgumentException("The bitLen of the BigInt must > 0.")
    }
    if (bitLen <= 64) {
        let m = __w244a_u64_limbs(rand.nextBits(UInt64(bitLen)))
        return __w244a_mk(!sign, m)
    }
    let hiCount = (bitLen - 64 + 31) / 32
    let hiBits = bitLen - 64 - (hiCount - 1) * 32
    let lo = rand.nextUInt64()
    let full = Array<UInt32>(hiCount + 2, repeat: 0)
    full[0] = UInt32(lo & 0xFFFFFFFF)
    full[1] = UInt32(lo >> 32)
    let top = rand.nextBits(UInt64(hiBits))
    full[hiCount + 1] = UInt32(top & 0xFFFFFFFF)
    for (k in 0..(hiCount - 1)) {
        full[k + 2] = rand.nextUInt32()
    }
    return __w244a_mk(!sign, full)
}

func __w244a_random0(sign: Bool, bitLen: Int64): BigInt {
    return __w244a_random(sign, bitLen, Random())
}

func __w244a_powmod(base: Array<UInt32>, exp: Array<UInt32>, modulus: Array<UInt32>): Array<UInt32> {
    var e = exp
    var p = __w244a_mod_mag(base, modulus)
    var r = __w244a_u64_limbs(1)
    while (e.size != 0) {
        if ((e[0] & 1) == 1) {
            r = __w244a_mod_mag(__w244a_mul(r, p), modulus)
        }
        e = __w244a_shr(e, 1)
        if (e.size != 0) {
            p = __w244a_mod_mag(__w244a_mul(p, p), modulus)
        }
    }
    return r
}

func __w244a_pow_mag(base: Array<UInt32>, exp: Array<UInt32>): Array<UInt32> {
    var e = exp
    var p = base
    var r = __w244a_u64_limbs(1)
    while (e.size != 0) {
        if ((e[0] & 1) == 1) { r = __w244a_mul(r, p) }
        e = __w244a_shr(e, 1)
        if (e.size != 0) { p = __w244a_mul(p, p) }
    }
    return r
}

// ── BigInt 类 ──────────────────────────────────────────────────────────

class BigInt {
    public let neg: Bool
    public let mag: Array<UInt32>

    // 内部构造（lo 为低 64 位，hi 为更高位 limb），供 __w244a_mk 使用。
    init(lo: UInt64, hi: Array<UInt32>, negative: Bool) {
        let hn = hi.size
        let full = Array<UInt32>(hn + 2, repeat: 0)
        full[0] = UInt32(lo & 0xFFFFFFFF)
        full[1] = UInt32(lo >> 32)
        for (i in 0..hn) { full[i + 2] = hi[i] }
        let m = __w244a_norm(full)
        if (m.size == 0) {
            this.neg = false
            this.mag = m
        } else {
            this.neg = negative
            this.mag = m
        }
    }

    init(bytes: Array<Byte>) {
        let b = __w244a_from_bytes(bytes)
        this.neg = b.neg
        this.mag = b.mag
    }

    init(sign: Bool, magnitude: Array<Byte>) {
        let b = __w244a_from_signmag(sign, magnitude)
        this.neg = b.neg
        this.mag = b.mag
    }

    init(n: Int8) {
        let b = __w244a_from_i64(Int64(n))
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: Int16) {
        let b = __w244a_from_i64(Int64(n))
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: Int32) {
        let b = __w244a_from_i64(Int64(n))
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: Int64) {
        let b = __w244a_from_i64(n)
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: IntNative) {
        let b = __w244a_from_i64(Int64(n))
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: UInt8) {
        let b = __w244a_from_u64(UInt64(n))
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: UInt16) {
        let b = __w244a_from_u64(UInt64(n))
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: UInt32) {
        let b = __w244a_from_u64(UInt64(n))
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: UInt64) {
        let b = __w244a_from_u64(n)
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: UIntNative) {
        let b = __w244a_from_u64(UInt64(n))
        this.neg = b.neg
        this.mag = b.mag
    }

    init(n: Float16) {
        let b = __w244a_from_f64(Float64(n))
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: Float32) {
        let b = __w244a_from_f64(Float64(n))
        this.neg = b.neg
        this.mag = b.mag
    }
    init(n: Float64) {
        let b = __w244a_from_f64(n)
        this.neg = b.neg
        this.mag = b.mag
    }

    init(s: String, base!: Int64 = 10) {
        if (base < 2 || base > 36) {
            throw IllegalArgumentException("The radix should in the range of [2, 36].")
        }
        let b = __w244a_parse_core(s, base, false)
        this.neg = b.neg
        this.mag = b.mag
    }

    init(sign: Bool, bitLen: Int64, rand!: Random = Random()) {
        let b = __w244a_random(sign, bitLen, rand)
        this.neg = b.neg
        this.mag = b.mag
    }

    public prop sign: Int64 {
        get() {
            if (this.mag.size == 0) { return 0 }
            if (this.neg) { return -1 }
            return 1
        }
    }

    public prop bitLen: Int64 {
        get() {
            if (this.mag.size == 0) { return 1 }
            let b = __w244a_bitlen(this.mag)
            if (!this.neg) { return b }
            if (this.mag.size == 1 && this.mag[0] == 1) { return 2 }
            if (__w244a_is_pow2(this.mag)) { return b }
            return b + 1
        }
    }

    // JSON 序列化（stdx.encoding.json.stream 的 JsonSerializable）在当前编译器
    // 无可用的 stdx 包，仅为保持源码可编译而声明；不做实际写入/读取。
    public func toJson(writer: Any): Unit {}

    public static func fromJson(reader: Any): BigInt { return __w244a_zero() }

    public static func isSigned(): Bool { return true }

    public static func parse(value: String): BigInt {
        return __w244a_parse_core(value, 10, true)
    }

    public static func parse(value: String, radix!: Int64): BigInt {
        if (radix < 2 || radix > 36) {
            throw IllegalArgumentException("The radix should in the range of [2, 36].")
        }
        return __w244a_parse_core(value, radix, false)
    }

    public static func tryParse(value: String): ?BigInt {
        try {
            return Some(BigInt.parse(value))
        } catch (e: Exception) {
            return None
        }
    }

    public static func tryParse(value: String, radix!: Int64): ?BigInt {
        try {
            return Some(BigInt.parse(value, radix: radix))
        } catch (e: Exception) {
            return None
        }
    }

    public static func randomProbablePrime(bitLen: Int64, certainty: UInt64, rand!: Random = Random()): BigInt {
        if (bitLen <= 1) {
            throw IllegalArgumentException("The bitLen of the BigInt must > 1.")
        }
        while (true) {
            let cand = __w244a_random(true, bitLen, rand)
            if (cand.isProbablePrime(certainty)) { return cand }
        }
    }

    public func testBit(index: Int64): Bool {
        if (index < 0) { throw IllegalArgumentException("The index must >= 0.") }
        if (this.mag.size == 0) { return false }
        let ln0 = index / 32 + 1
        let ln = (if (this.mag.size > ln0) { this.mag.size } else { ln0 }) + 1
        let a = __w244a_to_twos(this.neg, this.mag, ln)
        return ((a[index / 32] >> (index % 32)) & 1) == 1
    }

    public func lowestOneBit(): Int64 {
        return trailingZeros(this)
    }

    public func setBit(index: Int64): BigInt {
        if (index < 0) { throw IllegalArgumentException("The index must >= 0.") }
        let ln0 = index / 32 + 1
        let ln = (if (this.mag.size > ln0) { this.mag.size } else { ln0 }) + 1
        let a = __w244a_to_twos(this.neg, this.mag, ln)
        a[index / 32] = a[index / 32] | (UInt32(1) << (index % 32))
        let (n2, m2) = __w244a_from_twos(a)
        return __w244a_mk(n2, m2)
    }

    public func clearBit(index: Int64): BigInt {
        if (index < 0) { throw IllegalArgumentException("The index must >= 0.") }
        let ln0 = index / 32 + 1
        let ln = (if (this.mag.size > ln0) { this.mag.size } else { ln0 }) + 1
        let a = __w244a_to_twos(this.neg, this.mag, ln)
        a[index / 32] = a[index / 32] & !(UInt32(1) << (index % 32))
        let (n2, m2) = __w244a_from_twos(a)
        return __w244a_mk(n2, m2)
    }

    public func flipBit(index: Int64): BigInt {
        if (index < 0) { throw IllegalArgumentException("The index must >= 0.") }
        let ln0 = index / 32 + 1
        let ln = (if (this.mag.size > ln0) { this.mag.size } else { ln0 }) + 1
        let a = __w244a_to_twos(this.neg, this.mag, ln)
        a[index / 32] = a[index / 32] ^ (UInt32(1) << (index % 32))
        let (n2, m2) = __w244a_from_twos(a)
        return __w244a_mk(n2, m2)
    }

    public func isProbablePrime(certainty: UInt64): Bool {
        if (certainty == 0) { return true }
        if (this.mag.size == 0) { return false }
        if (this.neg) { return false }
        if (this.mag.size == 1 && this.mag[0] == 1) { return false }
        if (this.mag.size == 1 && this.mag[0] == 2) { return true }
        if ((this.mag[0] & 1) == 0) { return false }
        let nm1 = __w244a_sub(this.mag, [UInt32(1)])
        let s = __w244a_ctz_mag(nm1)
        let d = __w244a_shr(nm1, s)
        let bases: Array<UInt64> = [2, 3, 5, 7, 11, 13, 17, 19]
        for (bi in 0..bases.size) {
            let bm = __w244a_u64_limbs(bases[bi])
            if (__w244a_cmp(bm, this.mag) >= 0) { continue }
            var x = __w244a_powmod(bm, d, this.mag)
            if (x.size == 1 && x[0] == 1) { continue }
            if (__w244a_cmp(x, nm1) == 0) { continue }
            var ok = false
            var j: Int64 = 1
            while (j < s) {
                x = __w244a_mod_mag(__w244a_mul(x, x), this.mag)
                if (__w244a_cmp(x, nm1) == 0) {
                    ok = true
                    break
                }
                j = j + 1
            }
            if (!ok) { return false }
        }
        return true
    }

    public operator func +(other: BigInt): BigInt {
        if (this.mag.size == 0) { return other }
        if (other.mag.size == 0) { return this }
        if (this.neg == other.neg) {
            return __w244a_mk(this.neg, __w244a_add(this.mag, other.mag))
        }
        let c = __w244a_cmp(this.mag, other.mag)
        if (c == 0) { return __w244a_zero() }
        if (c > 0) { return __w244a_mk(this.neg, __w244a_sub(this.mag, other.mag)) }
        return __w244a_mk(other.neg, __w244a_sub(other.mag, this.mag))
    }

    public operator func -(other: BigInt): BigInt {
        return this + (-other)
    }

    public operator func *(other: BigInt): BigInt {
        if (this.mag.size == 0 || other.mag.size == 0) { return __w244a_zero() }
        return __w244a_mk(this.neg != other.neg, __w244a_mul(this.mag, other.mag))
    }

    public operator func /(other: BigInt): BigInt {
        if (other.mag.size == 0) { throw ArithmeticException("Divided by zero!") }
        if (this.mag.size == 0) { return __w244a_zero() }
        let (q, _) = __w244a_divmod(this.mag, other.mag)
        return __w244a_mk(this.neg != other.neg, q)
    }

    public operator func %(other: BigInt): BigInt {
        if (other.mag.size == 0) { throw ArithmeticException("Divided by zero!") }
        if (this.mag.size == 0) { return __w244a_zero() }
        let (_, r) = __w244a_divmod(this.mag, other.mag)
        return __w244a_mk(this.neg, r)
    }

    public func divAndMod(other: BigInt): (BigInt, BigInt) {
        let q = this / other
        let r = this % other
        return (q, r)
    }

    public func quo(other: BigInt): BigInt {
        let (q, _) = __w244a_quo_rem_euclid(this, other)
        return q
    }

    public func rem(other: BigInt): BigInt {
        let (_, r) = __w244a_quo_rem_euclid(this, other)
        return r
    }

    public func quoAndRem(other: BigInt): (BigInt, BigInt) {
        return __w244a_quo_rem_euclid(this, other)
    }

    public func modInverse(other: BigInt): BigInt {
        if (other.mag.size == 1 && other.mag[0] == 1) { return __w244a_zero() }
        if (this.mag.size == 0 || other.mag.size == 0) {
            throw IllegalArgumentException("The BigInt is not relatively prime with the input.")
        }
        let (x, _) = __w244a_egcd(this, other)
        if (this.neg != x.neg) {
            let diff = if (__w244a_cmp(other.mag, x.mag) >= 0) {
                __w244a_mk(false, __w244a_sub(other.mag, x.mag))
            } else {
                __w244a_mk(true, __w244a_sub(x.mag, other.mag))
            }
            if (this.neg) { return -diff }
            return diff
        }
        return x
    }

    public operator func -(): BigInt {
        if (this.mag.size == 0) { return __w244a_zero() }
        return __w244a_mk(!this.neg, this.mag)
    }

    public operator func **(n: UInt64): BigInt {
        if (n == 0) { return __w244a_one() }
        if (this.mag.size == 0) { return __w244a_zero() }
        let isNeg = (n & 1) == 1 && this.neg
        if (this.mag.size == 1 && this.mag[0] == 1) {
            return __w244a_mk(isNeg, [UInt32(1)])
        }
        return __w244a_mk(isNeg, __w244a_pow_mag(this.mag, __w244a_u64_limbs(n)))
    }

    public func modPow(n: BigInt, m!: ?BigInt = None): BigInt {
        if (n.neg) {
            throw IllegalArgumentException("The exponent can not be negative.")
        }
        var modMag: Array<UInt32> = Array<UInt32>()
        var hasMod = false
        if (let Some(mm) <- m) {
            if (mm.mag.size == 0) { throw ArithmeticException("Divided by zero!") }
            if (mm.mag.size == 1 && mm.mag[0] == 1) { return __w244a_zero() }
            modMag = mm.mag
            hasMod = true
        }
        if (n.mag.size == 0) { return __w244a_one() }
        if (this.mag.size == 0) { return __w244a_zero() }
        let isNeg = ((n.mag[0] & 1) == 1) && this.neg
        if (this.mag.size == 1 && this.mag[0] == 1) {
            return __w244a_mk(isNeg, [UInt32(1)])
        }
        let rm = if (hasMod) {
            __w244a_powmod(this.mag, n.mag, modMag)
        } else {
            __w244a_pow_mag(this.mag, n.mag)
        }
        return __w244a_mk(isNeg, rm)
    }

    public operator func &(other: BigInt): BigInt {
        if (this.mag.size == 0 || other.mag.size == 0) { return __w244a_zero() }
        let ln = (if (this.mag.size > other.mag.size) { this.mag.size } else { other.mag.size }) + 1
        let a = __w244a_to_twos(this.neg, this.mag, ln)
        let b = __w244a_to_twos(other.neg, other.mag, ln)
        let r = Array<UInt32>(ln, repeat: 0)
        for (i in 0..ln) { r[i] = a[i] & b[i] }
        let (n2, m2) = __w244a_from_twos(r)
        return __w244a_mk(n2, m2)
    }

    public operator func |(other: BigInt): BigInt {
        if (this.mag.size == 0) { return other }
        if (other.mag.size == 0) { return this }
        let ln = (if (this.mag.size > other.mag.size) { this.mag.size } else { other.mag.size }) + 1
        let a = __w244a_to_twos(this.neg, this.mag, ln)
        let b = __w244a_to_twos(other.neg, other.mag, ln)
        let r = Array<UInt32>(ln, repeat: 0)
        for (i in 0..ln) { r[i] = a[i] | b[i] }
        let (n2, m2) = __w244a_from_twos(r)
        return __w244a_mk(n2, m2)
    }

    public operator func ^(other: BigInt): BigInt {
        if (this.mag.size == 0) { return other }
        if (other.mag.size == 0) { return this }
        let ln = (if (this.mag.size > other.mag.size) { this.mag.size } else { other.mag.size }) + 1
        let a = __w244a_to_twos(this.neg, this.mag, ln)
        let b = __w244a_to_twos(other.neg, other.mag, ln)
        let r = Array<UInt32>(ln, repeat: 0)
        for (i in 0..ln) { r[i] = a[i] ^ b[i] }
        let (n2, m2) = __w244a_from_twos(r)
        return __w244a_mk(n2, m2)
    }

    public operator func !(): BigInt {
        if (this.mag.size == 0) { return __w244a_mk(true, [UInt32(1)]) }
        if (this.neg) {
            return __w244a_mk(false, __w244a_sub(this.mag, [UInt32(1)]))
        }
        return __w244a_mk(true, __w244a_add(this.mag, [UInt32(1)]))
    }

    public operator func >>(n: Int64): BigInt {
        if (n < 0) { throw ArithmeticException("The parameter n must >= 0.") }
        if (this.mag.size == 0) { return __w244a_zero() }
        if (!this.neg) {
            return __w244a_mk(false, __w244a_shr(this.mag, n))
        }
        let t = __w244a_sub(this.mag, [UInt32(1)])
        return __w244a_mk(true, __w244a_add(__w244a_shr(t, n), [UInt32(1)]))
    }

    public operator func <<(n: Int64): BigInt {
        if (n < 0) { throw ArithmeticException("The parameter n must >= 0.") }
        if (this.mag.size == 0) { return __w244a_zero() }
        return __w244a_mk(this.neg, __w244a_shl(this.mag, n))
    }

    public operator func ==(other: BigInt): Bool {
        if (this.neg != other.neg) { return false }
        return __w244a_cmp(this.mag, other.mag) == 0
    }

    public operator func !=(other: BigInt): Bool {
        return !(this == other)
    }

    public operator func >(other: BigInt): Bool {
        if (this.neg != other.neg) { return !this.neg }
        let c = __w244a_cmp(this.mag, other.mag)
        if (c == 0) { return false }
        if (this.neg) { return c < 0 }
        return c > 0
    }

    public operator func >=(other: BigInt): Bool {
        if (this.neg != other.neg) { return !this.neg }
        let c = __w244a_cmp(this.mag, other.mag)
        if (this.neg) { return c <= 0 }
        return c >= 0
    }

    public operator func <(other: BigInt): Bool {
        return !(this >= other)
    }

    public operator func <=(other: BigInt): Bool {
        return !(this > other)
    }

    public func compare(other: BigInt): Ordering {
        if (this < other) { return Ordering.LT }
        if (this > other) { return Ordering.GT }
        return Ordering.EQ
    }

    public func hashCode(): Int64 {
        var h: UInt64 = 0
        var i = this.mag.size - 1
        while (i >= 0) {
            h = __w244a_hash_mul31(h)
            h = __w244a_hash_add(h, UInt64(this.mag[i]))
            i = i - 1
        }
        if (h <= 0x7FFFFFFFFFFFFFFF) { return Int64(h) }
        return -Int64((UInt64(1) << 63) - (h - (UInt64(1) << 63)))
    }

    public func toString(): String {
        if (this.neg) {
            return "-" + __w244a_to_string_core(this.mag, 10)
        }
        return __w244a_to_string_core(this.mag, 10)
    }

    public func toString(radix!: Int64): String {
        if (radix < 2 || radix > 36) {
            throw IllegalArgumentException("The radix should in the range of [2, 36].")
        }
        if (this.neg) {
            return "-" + __w244a_to_string_core(this.mag, radix)
        }
        return __w244a_to_string_core(this.mag, radix)
    }

    public func toBytes(): Array<Byte> {
        if (this.mag.size == 0) {
            let z = Array<Byte>(1, repeat: 0)
            return z
        }
        let bl = __w244a_bitlen(this.mag)
        var nb: Int64 = 0
        if (!this.neg) {
            nb = bl / 8 + 1
        } else if (__w244a_is_pow2(this.mag) && bl % 8 == 0) {
            nb = bl / 8
        } else {
            nb = bl / 8 + 1
        }
        let tmp = __w244a_bytes_of_mag(this.mag, nb)
        if (this.neg) {
            var carry: Int64 = 1
            for (k in 0..nb) {
                let v = (255 - Int64(tmp[k])) + carry
                tmp[k] = UInt8(v & 0xFF)
                carry = v >> 8
            }
        }
        let out = Array<Byte>(nb, repeat: 0)
        for (k in 0..nb) { out[k] = tmp[nb - 1 - k] }
        return out
    }

    func __w244a_range_check(bits: Int64, signed: Bool): Bool {
        if (this.mag.size == 0) { return true }
        if (this.mag.size > 2) { return false }
        let u = __w244a_to_u64(this.mag)
        if (!signed) {
            if (this.neg) { return false }
            if (bits >= 64) { return true }
            return u < (UInt64(1) << bits)
        }
        if (!this.neg) {
            if (bits >= 64) { return u <= 0x7FFFFFFFFFFFFFFF }
            return u < (UInt64(1) << (bits - 1))
        }
        if (bits >= 64) { return u <= 0x8000000000000000 }
        return u <= (UInt64(1) << (bits - 1))
    }

    func __w244a_conv_i64(bits: Int64, overflowHandling: OverflowStrategy): Int64 {
        if (this.__w244a_range_check(bits, true)) {
            if (!this.neg) { return Int64(__w244a_to_u64(this.mag)) }
            let u = __w244a_to_u64(this.mag)
            if (u == 0x8000000000000000) { return -9223372036854775807 - 1 }
            return -Int64(u)
        }
        match (overflowHandling) {
            case Throwing => { throw OverflowException("Out of range of the Int" + bits.toString() + ".") }
            case Wrapping => {
                let u0 = __w244a_to_u64(this.mag)
                var u = if (this.neg) { __w244a_neg_u64(u0) } else { u0 }
                if (bits < 64) {
                    let mask = (UInt64(1) << bits) - 1
                    u = u & mask
                    let halff = UInt64(1) << (bits - 1)
                    if (u >= halff) {
                        return -Int64((UInt64(1) << bits) - u)
                    }
                    return Int64(u)
                }
                if (u <= 0x7FFFFFFFFFFFFFFF) { return Int64(u) }
                if (u == 0x8000000000000000) { return -9223372036854775807 - 1 }
                return -Int64((UInt64(1) << 63) - (u - (UInt64(1) << 63)))
            }
            case Saturating => {
                if (this.neg) {
                    if (bits >= 64) { return -9223372036854775807 - 1 }
                    return -Int64(UInt64(1) << (bits - 1))
                }
                if (bits >= 64) { return 9223372036854775807 }
                return Int64((UInt64(1) << (bits - 1)) - 1)
            }
        }
    }

    func __w244a_conv_u64(bits: Int64, overflowHandling: OverflowStrategy): UInt64 {
        if (this.__w244a_range_check(bits, false)) {
            return __w244a_to_u64(this.mag)
        }
        match (overflowHandling) {
            case Throwing => { throw OverflowException("Out of range of the UInt" + bits.toString() + ".") }
            case Wrapping => {
                let u0 = __w244a_to_u64(this.mag)
                var u = if (this.neg) { __w244a_neg_u64(u0) } else { u0 }
                if (bits < 64) {
                    u = u & ((UInt64(1) << bits) - 1)
                }
                return u
            }
            case Saturating => {
                if (this.neg) { return 0 }
                if (bits >= 64) { return 0xFFFFFFFFFFFFFFFF }
                return (UInt64(1) << bits) - 1
            }
        }
    }

    public func toInt8(overflowHandling!: OverflowStrategy = Throwing): Int8 {
        return Int8(this.__w244a_conv_i64(8, overflowHandling))
    }
    public func toInt16(overflowHandling!: OverflowStrategy = Throwing): Int16 {
        return Int16(this.__w244a_conv_i64(16, overflowHandling))
    }
    public func toInt32(overflowHandling!: OverflowStrategy = Throwing): Int32 {
        return Int32(this.__w244a_conv_i64(32, overflowHandling))
    }
    public func toInt64(overflowHandling!: OverflowStrategy = Throwing): Int64 {
        return this.__w244a_conv_i64(64, overflowHandling)
    }
    public func toIntNative(overflowHandling!: OverflowStrategy = Throwing): IntNative {
        return IntNative(this.__w244a_conv_i64(64, overflowHandling))
    }

    public func toUInt8(overflowHandling!: OverflowStrategy = Throwing): UInt8 {
        return UInt8(this.__w244a_conv_u64(8, overflowHandling))
    }
    public func toUInt16(overflowHandling!: OverflowStrategy = Throwing): UInt16 {
        return UInt16(this.__w244a_conv_u64(16, overflowHandling))
    }
    public func toUInt32(overflowHandling!: OverflowStrategy = Throwing): UInt32 {
        return UInt32(this.__w244a_conv_u64(32, overflowHandling))
    }
    public func toUInt64(overflowHandling!: OverflowStrategy = Throwing): UInt64 {
        return this.__w244a_conv_u64(64, overflowHandling)
    }
    public func toUIntNative(overflowHandling!: OverflowStrategy = Throwing): UIntNative {
        return UIntNative(this.__w244a_conv_u64(64, overflowHandling))
    }

    func __w244a_to_f64(): Float64 {
        let v = __w244a_to_f64_mag(this.mag)
        if (this.neg) { return -v }
        return v
    }

    public func toFloat16(): Float16 {
        return Float16(this.__w244a_to_f64())
    }
    public func toFloat32(): Float32 {
        return Float32(this.__w244a_to_f64())
    }
    public func toFloat64(): Float64 {
        return this.__w244a_to_f64()
    }

    public func format(fmt: String): String {
        let n = fmt.size
        var i = 0
        var flag: Int64 = 0
        if (i < n) {
            let c = Int64(fmt[i])
            if (c == 45) { flag = 1; i = i + 1 }
            else if (c == 43) { flag = 2; i = i + 1 }
            else if (c == 35) { flag = 3; i = i + 1 }
            else if (c == 48) { flag = 4; i = i + 1 }
        }
        var width: Int64 = -1
        var hasWidth = false
        while (i < n && Int64(fmt[i]) >= 48 && Int64(fmt[i]) <= 57) {
            if (!hasWidth) {
                width = Int64(fmt[i]) - 48
                hasWidth = true
            } else {
                width = width * 10 + (Int64(fmt[i]) - 48)
            }
            i = i + 1
        }
        var precision: Int64 = -1
        if (i < n && Int64(fmt[i]) == 46) {
            i = i + 1
            precision = 0
            while (i < n && Int64(fmt[i]) >= 48 && Int64(fmt[i]) <= 57) {
                precision = precision * 10 + (Int64(fmt[i]) - 48)
                i = i + 1
            }
        }
        var spec: Int64 = 0
        if (i < n) {
            let c = Int64(fmt[i])
            if (c == 98 || c == 66 || c == 111 || c == 79 || c == 120 || c == 88) {
                spec = c
            } else {
                throw IllegalArgumentException("Wrong format string '" + fmt + "' for 'UInt' type.")
            }
            i = i + 1
        }
        if (i != n) {
            throw IllegalArgumentException("Wrong format string '" + fmt + "' for 'UInt' type.")
        }
        var base: Int64 = 10
        var upper = false
        if (spec == 98 || spec == 66) { base = 2 }
        else if (spec == 111 || spec == 79) { base = 8 }
        else if (spec == 120 || spec == 88) { base = 16 }
        if (spec == 66 || spec == 79 || spec == 88) { upper = true }
        var digitsStr = __w244a_to_string_core(this.mag, base)
        if (upper) { digitsStr = digitsStr.toAsciiUpper() } else { digitsStr = digitsStr.toAsciiLower() }
        if (precision > digitsStr.size) {
            var pad = ""
            var k = digitsStr.size
            while (k < precision) {
                pad = pad + "0"
                k = k + 1
            }
            digitsStr = pad + digitsStr
        }
        var prefix = ""
        if (this.neg) {
            prefix = "-"
        } else if (flag == 2) {
            prefix = "+"
        }
        if (flag == 3) {
            if (spec == 98) { prefix = prefix + "0b" }
            else if (spec == 66) { prefix = prefix + "0B" }
            else if (spec == 111) { prefix = prefix + "0o" }
            else if (spec == 79) { prefix = prefix + "0O" }
            else if (spec == 120) { prefix = prefix + "0x" }
            else if (spec == 88) { prefix = prefix + "0X" }
        }
        let total = prefix.size + digitsStr.size
        if (width < 0 || total >= width) { return prefix + digitsStr }
        let padSize = width - total
        var padStr = ""
        var k = 0
        while (k < padSize) {
            if (flag == 4) { padStr = padStr + "0" } else { padStr = padStr + " " }
            k = k + 1
        }
        if (flag == 1) { return prefix + digitsStr + padStr }
        if (flag == 4) { return prefix + padStr + digitsStr }
        return padStr + prefix + digitsStr
    }
}

func trailingZeros(x: BigInt): Int64 {
    if (x.mag.size == 0) { return -1 }
    return __w244a_ctz_mag(x.mag)
}

func countOnes(i: BigInt): Int64 {
    if (i.mag.size == 0) { return 0 }
    if (!i.neg) { return __w244a_popcount(i.mag) }
    let b = __w244a_bitlen(i.mag)
    let l = if (__w244a_is_pow2(i.mag)) { b } else { b + 1 }
    let m1 = __w244a_sub(i.mag, [UInt32(1)])
    return l - __w244a_popcount(m1)
}

func countOne(i: BigInt): Int64 {
    return countOnes(i)
}

func gcd(i1: BigInt, i2: BigInt): BigInt {
    var a = i1
    var b = i2
    while (b.mag.size != 0) {
        let (_, r) = __w244a_divmod(a.mag, b.mag)
        a = b
        b = __w244a_mk(false, r)
    }
    return __w244a_mk(false, a.mag)
}

func lcm(i1: BigInt, i2: BigInt): BigInt {
    if (i1.mag.size == 0 || i2.mag.size == 0) { return __w244a_zero() }
    let g = gcd(i1, i2)
    let q = i1 / g
    return __w244a_mk(false, __w244a_mul(q.mag, i2.mag))
}
