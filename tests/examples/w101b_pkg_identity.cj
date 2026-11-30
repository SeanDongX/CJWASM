// w101b: import/export 模型（包 identity）——同包子类可访问 internal 继承成员，
// public 顶层名与默认 internal 成员在本包内均可见，新校验不误伤同包访问。
open class Base {
    func hi(): Int64 { 41 }
}

public func extra(): Int64 { 1 }

class Der <: Base {
    func call(): Int64 { hi() + extra() }
}

main() {
    println(Der().call())
}
// 预期输出: 42
