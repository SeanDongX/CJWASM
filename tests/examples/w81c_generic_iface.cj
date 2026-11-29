// w81c: 泛型接口继承、类型别名泛型实例、Comparable.compare、结构体字段闭包、throw 作实参
import std.collection.*

interface Getter<T> {
    func get(): T
}

interface SizedGetter<T> <: Getter<T> {
    func width(): Int64
}

struct Box<T> <: SizedGetter<T> {
    var v: T
    init(v: T) { this.v = v }
    public func get(): T { return v }
    public func width(): Int64 { return 2 }
}

func show<T>(g: Getter<T>): T { return g.get() }

type IntList = ArrayList<Int64>

struct Holder {
    var f: () -> Int64
    init(f: () -> Int64) { this.f = f }
}

class NotFound <: Exception {
    public init() { super("nf") }
}

func take(x: Int64): Int64 { return x * 2 }

func safeTake(): Int64 {
    try {
        return take(throw NotFound())
    } catch (e: NotFound) {
        return -1
    }
}

func cmpInt(a: Int64, b: Int64): String {
    match (a.compare(b)) {
        case Ordering.LT => "LT"
        case Ordering.GT => "GT"
        case Ordering.EQ => "EQ"
    }
}

main() {
    let g: Getter<Int64> = Box<Int64>(21)
    println("iface=${g.get()} show=${show<Int64>(Box<Int64>(7))}")
    let b = Box<Int64>(5)
    println("direct=${b.get()} width=${b.width()}")
    let l = IntList()
    l.add(3)
    l.add(4)
    println("alias=${l.size} ${l[1]}")
    println("cmp=${cmpInt(1, 2)}${cmpInt(2, 1)}${cmpInt(2, 2)}")
    let h = Holder({ => 42 })
    println("field=${h.f()}")
    println(safeTake())
}
// 预期输出: -1
