// w82b 回归：同名重载相互调用不得被判为递归（5.1.4(8)）。
// getBit(Int8,..) 调用同名 getBit(UInt8,..)，两者均无返回类型标注；
// 覆盖带标注的直接递归仍正常工作。
func getBit(x: Int8, idx: UInt8) {
    return getBit(UInt8(x), idx)
}

func getBit(x: UInt8, idx: UInt8) {
    return (x >> idx) & 1u8
}

func fact(n: Int64): Int64 {
    if (n <= 1) {
        return 1
    }
    return n * fact(n - 1)
}

main() {
    println("bit_u=${getBit(UInt8(5), 2)}")
    println("bit_i=${getBit(Int8(5), 2)}")
    println(fact(5))
}
// 预期输出: 120
