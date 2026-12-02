// w142a：Array 内建方法签名矩阵（swap/fill/copyTo/get/slice/reverse/clone/
// contains/toString/isEmpty）与接口运算符声明完备性（==/!=、下标 getter）。
// cjc 1.0.5 与 cjwasm 输出逐字节一致。

interface Eq2 {
    operator func ==(o: Eq2): Bool
    operator func !=(o: Eq2): Bool
}

class Key <: Eq2 {
    let v: Int64
    init(v: Int64) { this.v = v }
    public operator func ==(o: Eq2): Bool {
        match (o) {
            case k: Key => v == k.v
            case _ => false
        }
    }
    public operator func !=(o: Eq2): Bool { !(this == o) }
}

interface Indexed {
    operator func [](i: Int64): Int64
}

class Vec3 <: Indexed {
    var a: Array<Int64>
    init() { a = [10, 20, 30] }
    public operator func [](i: Int64): Int64 { a[i] }
}

main() {
    // swap / fill / get / reverse / clone / contains
    var a = [1, 2, 3, 4, 5]
    a.swap(0, 4)
    a.swap(2, 2)
    println(a)
    a.fill(9)
    println(a)
    println(a.contains(9))
    println(a.contains(8))
    var b = [1, 2, 3, 4, 5]
    println(b.get(2))
    b.reverse()
    println(b)
    let c = b.clone()
    println(c)
    println(b.toString())
    let e: Array<Int64> = []
    println(e.isEmpty())
    // copyTo：元素类型一致时逐元素拷贝，目标更长时尾部保留
    let src = [7, 8, 9]
    let dst = [0, 0, 0, 0]
    src.copyTo(dst)
    println(dst)
    // 接口运算符（显式声明 == 与 !=）
    let k1: Eq2 = Key(3)
    let k2: Eq2 = Key(3)
    println(k1 == k2)
    println(k1 != k2)
    // 接口下标 getter
    let g: Indexed = Vec3()
    println(g[1])
}
