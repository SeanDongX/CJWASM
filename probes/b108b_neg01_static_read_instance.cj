// b108b_neg01: class static func 裸读实例字段 → cjc 拒绝
class Cn {
    let x: Int64
    init(x: Int64) {
        this.x = x
    }
    static func bad(): Int64 {
        return x
    }
}

main() {
    println(Cn.bad())
}
