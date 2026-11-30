// b108b_neg10: enum 声明 <: I 但缺少方法体 → cjc 拒绝
interface Ie {
    func f(): Int64
}

enum Ee <: Ie {
    | A
    | B
}

main() {
    let x: Ie = Ee.A
    println(x.f())
}
