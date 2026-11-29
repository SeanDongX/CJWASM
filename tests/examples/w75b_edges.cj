// w75b：累积遗留边回归（5 项）
//  1 无返回标注函数的返回类型推断（闭包 / 标量；cjc：由 return 推断）
//  2 静态类型 Any 的 `is` 按运行期盒 tag 判别
//  3 HashMap 以 Option<String> / Option<Hashable class> 为键
//  4 泛型方法隐式类型实参由 λ 体返回类型推断（map$Int64）
//  5 类静态方法体内的泛型构造实例化（PublicGeneric<Float32>）
// 对照 cjc 1.0.5 实测 stdout（逐字节一致）。
import std.collection.*

class HashKey <: Hashable & Equatable<HashKey> {
    let id: Int64
    init(id: Int64) { this.id = id }
    public func hashCode(): Int64 { return id }
    public operator func ==(o: HashKey): Bool { return this.id == o.id }
    public operator func !=(o: HashKey): Bool { return !(this == o) }
}

class PublicGeneric<T> {
    let v: T
    init(v: T) { this.v = v }
    func get(): T { return v }
}

class Maker {
    static func make(): PublicGeneric<Float32> {
        return PublicGeneric<Float32>(1.5)
    }
}

interface Box<T> {
    func get(): T
    func map<U>(f: (T) -> U): Box<U>
}

class GenBox<T> <: Box<T> {
    let v: T
    init(v: T) { this.v = v }
    public func get(): T { return v }
    public func map<U>(f: (T) -> U): Box<U> {
        return GenBox<U>(f(v))
    }
}

func add2(a: Int64) {
    return { b => a + b }
}

func sign(x: Int64) {
    if (x > 0) {
        return "pos"
    } else {
        return "neg"
    }
}

func lastDoubled(x: Int64) {
    x * 2
}

main(): Int64 {
    // 项 1：无返回标注
    let g = add2(3)
    println(g(4))
    println(sign(-2))
    println(lastDoubled(21))

    // 项 2：Any 盒 is
    let anyv: Any = 5
    if (anyv is Int64) {
        println("any-int")
    } else {
        println("any-other")
    }
    let anys: Any = "s"
    if (anys is String) {
        println("any-str")
    }
    if (anys is Int64) {
        println("bad")
    } else {
        println("not-int")
    }

    // 项 3：Option 键
    let om = HashMap<Option<String>, Int64>()
    om[Some("a")] = 1
    om[None] = 2
    println(om.get(Some("a")).getOrThrow())
    println(om.get(None).getOrThrow())
    println(om.size)
    let cm = HashMap<Option<HashKey>, Int64>()
    cm[Some(HashKey(7))] = 70
    println(cm.get(Some(HashKey(7))).getOrThrow())

    // 项 4：泛型方法隐式类型实参
    let b: Box<String> = GenBox<String>("abcd")
    let n = b.map { s => s.size }
    println(n.get())

    // 项 5：类静态方法体内的泛型构造
    println(Maker.make().get())
    return 0
}

// 预期输出: 0
