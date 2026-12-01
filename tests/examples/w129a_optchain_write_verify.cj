// w129a：可选链写链类型核验 + RHS 异常延迟提交守卫回归
// 覆盖：多段写链 / 单段可选字段写 / RHS 抛异常时目标不写 / 复合赋值 RHS 抛异常。
class Leaf { public var v: Int64 = 0 }
class Mid { public var leaf: Option<Leaf> = None }
class Root { public var mid: Option<Mid> = None }
class Box2 { public var leaf: Option<Leaf> = None }

func boom(): Int64 {
    throw Exception("boom")
}

main() {
    let r = Root()
    r.mid = Some(Mid())
    r.mid?.leaf = Some(Leaf())
    r.mid?.leaf?.v = 9
    let v1 = r.mid?.leaf?.v ?? -1
    println("chain=${v1}")

    let bx = Box2()
    bx.leaf = Some(Leaf())
    bx.leaf?.v = 11
    let v2 = bx.leaf?.v ?? -1
    println("single=${v2}")

    let r2 = Root()
    r2.mid = Some(Mid())
    r2.mid?.leaf = Some(Leaf())
    r2.mid?.leaf?.v = 7
    try {
        r2.mid?.leaf?.v = boom()
    } catch (e: Exception) {
        println("caught")
    }
    let v3 = r2.mid?.leaf?.v ?? -1
    println("guarded=${v3}")

    let bx2 = Box2()
    bx2.leaf = Some(Leaf())
    bx2.leaf?.v = 5
    try {
        bx2.leaf?.v += boom()
    } catch (e: Exception) {
        println("caught2")
    }
    let v4 = bx2.leaf?.v ?? -1
    println(v4)
}
// 预期输出: 5
