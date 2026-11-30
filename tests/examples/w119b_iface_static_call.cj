// w119b：接口静态方法默认实现经接口类型直接调用（含同接口其它静态方法裸调用），
// 以及实现类的静态方法覆盖后分别按 I.f / C.f 解析。
interface I {
    static func f(): Int64 {
        g() + 40
    }
    static func g(): Int64 {
        2
    }
}
class C <: I {
    public static func f(): Int64 {
        7
    }
}
main() {
    println(I.f())
    println(C.f())
    println(I.g())
}
// 预期输出: 2
