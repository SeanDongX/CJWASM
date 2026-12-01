// w127a: 嵌套可选链读脊——a.b?.c?.v（短路 None / 链尾包一层）、?? 兜底、
// 普通段续接 o?.m.h.leaf?.n。cjc 1.0.5 与 cjwasm 输出逐字节一致。
class C { public var v: Int64 = 7 }
class B { public var c: Option<C> = None }
class A { public var b: Option<B> = None }
class Leaf { public var n: Int64 = 3 }
class Holder { public var leaf: Option<Leaf> = None }
class Mid { public var h: Holder = Holder() }
class Outer { public var m: Mid = Mid() }

main() {
    let a0 = A()
    println("b=None: ${a0.b?.c?.v ?? -1}")
    let a1 = A(); let b1 = B(); b1.c = Some(C()); a1.b = Some(b1)
    println("all Some: ${a1.b?.c?.v ?? -1}")
    let a2 = A(); let b2 = B(); a2.b = Some(b2)
    println("c=None: ${a2.b?.c?.v ?? -1}")
    let o0: Option<Outer> = Some(Outer())
    o0.getOrThrow().m.h.leaf = Some(Leaf())
    println("plain: ${o0?.m.h.leaf?.n ?? -1}")
    println(o0?.m.h.leaf?.n ?? -1)
}
// 预期输出: 3
