// w98c: NS8/NS9/NS12 推广正例——struct 作约束实参/容器键、受限类型参数算术
// 均合法且运行期行为与 cjc 一致。
import std.collection.*

interface I {
    func f(): Int64
}

struct S <: I {
    let n: Int64

    init(n: Int64) {
        this.n = n
    }

    public func f(): Int64 {
        return n
    }
}

func useI<T>(x: T): Int64 where T <: I {
    return x.f()
}

struct Key <: Hashable & Equatable<Key> {
    let v: Int64

    init(v: Int64) {
        this.v = v
    }

    public func hashCode(): Int64 {
        return v
    }

    public operator func ==(o: Key): Bool {
        return v == o.v
    }
}

interface Addable<T> {
    operator func +(rhs: T): T
}

struct Num <: Addable<Num> {
    let v: Int64

    init(v: Int64) {
        this.v = v
    }

    public operator func +(rhs: Num): Num {
        return Num(this.v + rhs.v)
    }
}

func twice<T>(x: T): T where T <: Addable<T> {
    return x + x
}

main() {
    println(useI(S(7)))
    let m = HashMap<Key, Int64>()
    m[Key(1)] = 10
    m[Key(2)] = 20
    println(m[Key(1)])
    println(m.size)
    println(twice(Num(21)).v)
}
// 预期输出: 42
