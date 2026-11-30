// b108b_neg08: 覆写返回类型与父类不符 → cjc 拒绝
open class Ra {
    public open func f(): Int64 {
        return 1
    }
}

class Rb <: Ra {
    public func f(): String {
        return "x"
    }
}

main() {
    let b = Rb()
    println(b.f())
}
