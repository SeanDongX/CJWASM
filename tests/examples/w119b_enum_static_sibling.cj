// w119b：枚举 static 方法体内裸调用同枚举其它 static 方法（此前解析为空操作，
// 结果恒为默认值 0）。
enum E {
    A | B
    static func f(): Int64 {
        g() + 1
    }
    static func g(): Int64 {
        7
    }
    static func pick(n: Int64): E {
        if (n > 0) {
            E.A
        } else {
            E.B
        }
    }
}
main() {
    println(E.f())
    let p: E = E.pick(0)
    match (p) {
        case A => println("A")
        case B => println("B")
    }
}
// 预期输出: B
