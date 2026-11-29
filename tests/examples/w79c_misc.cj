// w79c 回归：杂项（D7/D8/D9/T1/T2）。
// - D7：String.fromUtf8(Array<UInt8>) 逐字节拷贝（多字节 UTF-8 不丢字节）。
// - D8：Any→Int64/Float64 的 as 剥离 RTTI tag（getOrDefault / 绑定后 getOrThrow）。
// - D9：Float64.isNaN()/isInf() 浮点分类判定。
// - T1：泛型接口默认方法返回捕获 this 的闭包（含 λ 实参给接口默认方法）。
// - T2：泛型 extend<T> 方法返回捕获 receiver 字段的闭包。
import std.collection.*

interface Source<T> where T <: ToString {
    func get(): T
    func make(): () -> T { return { => get() } }
    func twice(): String {
        let f = make()
        return f().toString() + "/" + f().toString()
    }
    func pick(f: (T) -> Bool): Bool { return f(get()) }
}

class IntSrc <: Source<Int64> {
    let v: Int64
    init(v: Int64) { this.v = v }
    public func get(): Int64 { return v }
}

class StrSrc <: Source<String> {
    let v: String
    init(v: String) { this.v = v }
    public func get(): String { return v }
}

class Box<T> {
    let v: T
    init(v: T) { this.v = v }
}

extend<T> Box<T> {
    public func getter(): () -> T { return { => v } }
}

main(): Int64 {
    // D7：多字节字节序列原样拷贝
    let bytes: Array<UInt8> = [104, 105, 33]
    println(String.fromUtf8(bytes))
    let uni = "héllo".toArray()
    println(String.fromUtf8(uni))
    println(String.fromUtf8(uni).size)

    // D8：Any 的 as 剥离 RTTI tag
    let a: Any = 42
    let o = a as Int64
    println(o.getOrDefault({ => -1 }))
    println(o.getOrThrow())
    let b: Any = 2.5
    let of = b as Float64
    println(of.getOrDefault({ => 0.0 }))
    println((b as Float64).getOrDefault({ => 0.0 }))

    // D9：NaN / Inf 判定
    let z = 0.0
    let n = z / z
    let inf = 1.0 / z
    println(n.isNaN())
    println(inf.isInf())
    println((-inf).isInf())
    println(n == n)

    // T1：泛型接口默认方法返回捕获 this 的闭包 + λ 实参
    let si = IntSrc(7)
    println(si.twice())
    println(si.pick({ x => x > 5 }))
    let ss = StrSrc("hi")
    println(ss.twice())
    println(ss.pick({ x => x.size == 2 }))

    // T2：泛型 extend<T> 方法返回捕获 receiver 字段的闭包
    let bi = Box<Int64>(10)
    let gi = bi.getter()
    println(gi())
    let bs = Box<String>("ab")
    let gs = bs.getter()
    println(gs())
    return 0
}
// 预期输出: 0
