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
