// w74a：泛型派发与 extend<T>
// D2/D10：泛型函数内的接口方法返回值按内容比较字符串（此前按堆指针）
// D3：extend 静态工厂 / 泛型实例方法 / extend<T> 方法级泛型构造返回

interface Named {
    func name(): String
}

class Dog <: Named {
    let n: Int64
    init(n: Int64) { this.n = n }
    public func name(): String { return "D${n}" }
}

func pickSmaller<T>(x: T, y: T): T where T <: Named {
    if (x.name() < y.name()) {
        return x
    }
    return y
}

interface Less<T> {
    func lt(o: T): Bool
}

extend Int64 <: Less<Int64> {
    public func lt(o: Int64): Bool { return this < o }
}

class Box<T> where T <: Less<T> & ToString {
    let v: T
    init(v: T) { this.v = v }
    public operator func <(o: Box<T>): Bool { return v.lt(o.v) }
}

func isLess<T>(a: Box<T>, b: Box<T>): Bool where T <: Less<T> & ToString {
    return a < b
}

class P {
    let n: Int64
    init(n: Int64) { this.n = n }
}

extend P {
    public prop doubled: Int64 {
        get() { return n * 2 }
    }
    public static func make(x: Int64): P { return P(x) }
}

class Cell<T> {
    let v: T
    init(v: T) { this.v = v }
}

extend<T> Cell<T> {
    public prop first: T {
        get() { return v }
    }
    public static func wrap(x: T): Cell<T> { return Cell<T>(x) }
    public func replace(x: T): Cell<T> { return Cell<T>(x) }
    public func map2<U>(f: (T) -> U): Cell<U> { return Cell<U>(f(v)) }
}

main(): Int64 {
    println(pickSmaller<Dog>(Dog(2), Dog(1)).name())
    println(pickSmaller<Dog>(Dog(1), Dog(2)).name())
    println(isLess<Int64>(Box<Int64>(3), Box<Int64>(5)))
    println(isLess<Int64>(Box<Int64>(9), Box<Int64>(5)))
    let p = P.make(5)
    println(p.doubled)
    let c = Cell<Int64>.wrap(6)
    println(c.first)
    println(c.replace(9).first)
    let s = Cell<Int64>.wrap(7).map2<String>({ x => "v" + x.toString() })
    println(s.first)
    println(Cell<String>.wrap("ab").replace("cd").first)

    var ok = 0
    if (pickSmaller<Dog>(Dog(2), Dog(1)).name() == "D1") { ok = ok + 1 }   // 字符串序比较
    if (isLess<Int64>(Box<Int64>(9), Box<Int64>(5)) == false) { ok = ok + 1 } // 泛型运算符派发
    if (p.doubled == 10) { ok = ok + 1 }                                    // extend 静态工厂
    if (c.replace(9).first == 9) { ok = ok + 1 }                            // extend<T> 实例方法
    if (s.first == "v7") { ok = ok + 1 }                                    // extend<T> 方法级泛型
    return ok  // 预期输出: 5
}
