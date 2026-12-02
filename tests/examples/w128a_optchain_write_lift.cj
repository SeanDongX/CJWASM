// w128a: 可选链写链（含复合赋值 +=）与嵌套 Option 隐式递归提升（let/实参/返回）。
// cjc 1.0.5 与 cjwasm 输出逐字节一致。
class C { public var v: Int64 = 7 }
class B { public var c: Option<C> = None }
class A { public var b: Option<B> = None }
class B2 { public var c: Option<C> = Some(C()) }
class A2 { public var b: B2 = B2() }
func show(y: Option<Option<Int64>>): String {
    match (y) { case Some(inner) => match (inner) { case Some(x) => "Some(Some(${x}))" case None => "Some(None)" } case None => "None" }
}
func retlift(): Option<Option<Int64>> { Some(3) }
main() {
    let a2 = A(); let b2 = B(); b2.c = Some(C()); a2.b = Some(b2)
    a2.b?.c?.v = 9
    println("w=${a2.b?.c?.v ?? -1}")
    a2.b?.c?.v += 1
    println("c=${a2.b?.c?.v ?? -1}")
    let a1 = A()
    a1.b?.c?.v = 9
    println("n=${a1.b?.c?.v ?? -1}")
    let a3 = A2()
    a3.b.c?.v = 41
    println("p=${a3.b.c?.v ?? -1}")
    let p: Option<Option<Int64>> = 3
    println("l=${p}")
    let q: Option<Option<Int64>> = Some(3)
    println("m=${q}")
    println("a=${show(5)}")
    println(retlift())
    println(show(Some(None)))
}
// 预期输出: Some(None)
