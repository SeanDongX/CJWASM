// w125c：Option<Class> 可选链字段读取/写入/自增（装箱 [tag@0][payload ptr@4]）。
class B {
    public var v: Int64 = 5
    public func get(): Int64 { v * 2 }
}
class A {
    public var b: Option<B> = None
}
main() {
    let a = A()
    a.b = Some(B())
    println(a.b?.v ?? -1)
    a.b?.v = 11
    println(a.b?.get() ?? -1)
    a.b?.v++
    println(a.b?.v ?? -1)
    let n = A()
    println(n.b?.v ?? -1)
    let m: ?B = B()
    println(m?.v ?? -2)
}
// 预期输出: 5
