// w130a: 可选链读侧收口——合法 Option 基础读链回归（cjc/cjwasm 逐字节一致）。
// 覆盖：a.b?.c?.v 两段链、o?.m.h.leaf?.n 普通段夹链、?? 兜底。
class Leaf { public var n: Int64 = 3 }
class Holder { public var leaf: Option<Leaf> = None }
class Mid { public var h: Holder = Holder() }
class Outer { public var m: Mid = Mid() }

func show(y: Option<Int64>): String {
    match (y) { case Some(v) => "Some(${v})" case None => "None" }
}

main() {
    let o0: Option<Outer> = None
    println("none=" + show(o0?.m.h.leaf?.n))
    let o1: Option<Outer> = Some(Outer())
    o1.getOrThrow().m.h.leaf = Some(Leaf())
    println("some=" + show(o1?.m.h.leaf?.n))
    let w: Option<Outer> = Some(Outer())
    println("plain=${w?.m.h.leaf?.n ?? -1}")
    println("DONE")
}
// 预期输出: DONE
