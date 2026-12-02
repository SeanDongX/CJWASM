// w141c 探底回归示例：Array 批量原地操作（swap/copyTo）＋接口内 operator 重载虚派发
class P {
    var x: Int64
    init(x: Int64) { this.x = x }
}

interface Addable {
    operator func +(o: Addable): Addable
    func val(): Int64
}

class Num <: Addable {
    let v: Int64
    init(v: Int64) { this.v = v }
    public operator func +(o: Addable): Addable {
        match (o) {
            case n: Num => Num(this.v + n.v)
            case _ => Num(0)
        }
    }
    public func val(): Int64 { v }
}

struct Pair <: Addable {
    let a: Int64
    init(a: Int64) { this.a = a }
    public operator func +(o: Addable): Addable {
        match (o) {
            case p: Pair => Pair(a + p.a)
            case _ => Pair(a)
        }
    }
    public func val(): Int64 { a }
}

interface Neg {
    operator func -(): Neg
    func val(): Int64
}

class NegN <: Neg {
    let v: Int64
    init(v: Int64) { this.v = v }
    public operator func -(): Neg { NegN(-v) }
    public func val(): Int64 { v }
}

interface Eq2 {
    operator func ==(o: Eq2): Bool
}

class EqK <: Eq2 {
    let v: Int64
    init(v: Int64) { this.v = v }
    public operator func ==(o: Eq2): Bool {
        match (o) {
            case k: EqK => v == k.v
            case _ => false
        }
    }
}

interface Idx {
    operator func [](i: Int64): Int64
}

class Vec <: Idx {
    let base: Int64
    init(b: Int64) { this.base = b }
    public operator func [](i: Int64): Int64 { base + i }
}

main() {
    // Array.swap 原地交换（含 let 接收者、类元素、计算下标）
    var a = [1, 2, 3, 4]
    a.swap(0, 3)
    println(a)
    a.swap(1, 2)
    println(a)
    let b = [10, 20, 30]
    b.swap(0, 2)
    println(b)
    var ps = [P(1), P(2), P(3)]
    ps.swap(0, 2)
    println(ps[0].x)
    println(ps[2].x)
    var cs = ["a", "b", "c"]
    cs.swap(0, 1)
    println(cs)

    // Array.copyTo：等长/目标更长（尾部保留）/字符串/类引用浅拷贝/自拷贝
    let s = [1, 2, 3]
    let d1 = [0, 0, 0]
    s.copyTo(d1)
    println(d1)
    let d2 = [9, 9, 9, 9]
    s.copyTo(d2)
    println(d2)
    let ss = ["x", "y"]
    let sd = ["p", "q", "r"]
    ss.copyTo(sd)
    println(sd)
    let srcP = [P(5)]
    let dstP = [P(0)]
    srcP.copyTo(dstP)
    dstP[0].x = 8
    println(srcP[0].x)
    let same = [7, 8, 9]
    same.copyTo(same)
    println(same)

    // swap/copyTo 越界与目标过小 → IllegalArgumentException（消息同 cjc）
    var oob = [1, 2, 3]
    try {
        oob.swap(-1, 0)
    } catch (e: IllegalArgumentException) {
        println("s1: ${e.message}")
    }
    try {
        oob.swap(0, 3)
    } catch (e: IllegalArgumentException) {
        println("s2: ${e.message}")
    }
    let small = [0, 0]
    try {
        oob.copyTo(small)
    } catch (e: IllegalArgumentException) {
        println("s3: ${e.message}")
    }

    // 接口内 operator 声明 + 实现类/结构体：二元、一元、==、下标、链式、复合赋值
    let n1: Addable = Num(2)
    let n2: Addable = Num(3)
    println((n1 + n2).val())
    println((n1 + n2 + n1).val())
    let p1: Addable = Pair(4)
    let p2: Addable = Pair(5)
    println((p1 + p2).val())
    var acc: Addable = Num(1)
    acc += n2
    println(acc.val())

    let neg: Neg = NegN(6)
    println((-neg).val())

    let k1: Eq2 = EqK(8)
    let k2: Eq2 = EqK(8)
    let k3: Eq2 = EqK(9)
    println(k1 == k2)
    println(k1 == k3)

    let idx: Idx = Vec(100)
    println(idx[5])
    println(idx[0])
}
