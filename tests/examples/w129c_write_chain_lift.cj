// w129c：写链隐式提升（?C 字段赋裸值/None）、复合赋值与本地 Option 接收者
class C { var v: Int64 = 7 }
class B { var c: ?C = None }
class A { var b: ?B = None }
main() {
    let a = A()
    a.b = B()
    a.b?.c = C()
    println(a.b?.c?.v ?? -1)
    a.b?.c?.v += 1
    println(a.b?.c?.v ?? -1)
    a.b?.c = None
    println(a.b?.c?.v ?? -1)
    let o: ?C = C()
    o?.v = 9
    println(o?.v ?? -1)
    o?.v += 2
    println(o?.v ?? -1)
}
// 预期输出: 11
