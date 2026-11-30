// b108b_neg09: 对 static let 赋值 → cjc 拒绝
struct Sl {
    static let k: Int64 = 1
    static func bad() {
        k = 2
    }
}

main() {
    Sl.bad()
    println(Sl.k)
}
