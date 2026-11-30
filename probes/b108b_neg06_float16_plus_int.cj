// b108b_neg06: Float16 与 Int64 直接算术 → cjc 拒绝
main() {
    let a: Float16 = 1.5
    let b: Int64 = 2
    let c = a + b
    println(c.toString())
}
