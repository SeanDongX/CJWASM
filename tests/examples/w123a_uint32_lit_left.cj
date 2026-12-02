// w123a：字面量在左的 UInt32 混合算术按无符号类型求值与打印
// （无后缀字面量向对侧 UInt32 适配；带 u32 后缀字面量按其自身类型）。
func getv(): UInt32 {
    let arr = [4000000000u32]
    return arr[0]
}
main() {
    let u = getv()
    println(2 + u)
    println(1u32 + u)
}
// 预期输出: 4000000001
