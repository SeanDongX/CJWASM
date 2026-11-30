// b108b_neg07: 插值既无 ToString 也无 toString 的 class → cjc 拒绝
class Nt {
    Nt(let v: Int64) {}
}

main() {
    println("v=${Nt(3)}")
}
