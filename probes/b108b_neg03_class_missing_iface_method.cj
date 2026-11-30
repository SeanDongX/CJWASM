// b108b_neg03: class 声明 <: I 但未实现抽象方法 → cjc 拒绝
interface Im {
    func f(): Int64
}

class Cm <: Im {
    Cm() {}
}

main() {
    let x: Im = Cm()
    println(x.f())
}
