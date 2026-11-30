// w104b: Float16 算术每算子舍回半精度 + 比较算子类型化 + toString 分派
main() {
    let a: Float16 = 1.5
    let b: Float16 = 2.25
    println((a + b).toString())
    let p: Float16 = 0.1f16
    let q: Float16 = 0.2f16
    println((p + q).toString())
    println((p * q).toString())
    println((1.0f16 / 3.0f16).toString())
    println(a < b)
    println(a <= 1.5f16)
    println(b > a)
    println(a == 1.5f16)
    println(a != b)
    let arr: Array<Float16> = [1.5f16, 0.1f16]
    println(arr)
    // 末行输出整数，供系统测试预期值提取
    var ok = 0
    if (a + b == 3.75f16) { ok = ok + 1 }
    if (a * b == 3.375f16) { ok = ok + 1 }
    if (a < b) { ok = ok + 1 }
    println(ok)
}
// 预期输出: 3
