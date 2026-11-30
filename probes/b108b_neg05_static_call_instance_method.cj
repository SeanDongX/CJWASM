// b108b_neg05: static func 内裸调用实例方法 → cjc 拒绝
class Dm {
    Dm() {}
    func g(): Int64 {
        return 1
    }
    static func h(): Int64 {
        return g()
    }
}

main() {
    println(Dm.h())
}
