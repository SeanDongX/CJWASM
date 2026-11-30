// b108b_neg02: class static init 体内引用 this → cjc 拒绝
class Ct {
    var x: Int64 = 0
    static init() {
        this.x = 1
    }
}

main() {
    let c = Ct()
    println(c.x)
}
