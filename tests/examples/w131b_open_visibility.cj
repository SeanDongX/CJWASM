// w131b：终态类中的 open 具体成员（cjc 1.0.5 容忍 internal 可见性）与
// 抽象类中的具体非 open 成员；6.1.2.4(36) 的可见性约束仅对 open/abstract 类生效。
class FinalBox {
    var v: Int64
    init(v: Int64) { this.v = v }
    open func doubled(): Int64 { v * 2 }
}
abstract class Base {
    func base(): Int64 { 7 }
}
class Derived <: Base {}
main(): Int64 {
    println(FinalBox(21).doubled())
    println(Derived().base())
    return 42
}
// 预期输出: 42
