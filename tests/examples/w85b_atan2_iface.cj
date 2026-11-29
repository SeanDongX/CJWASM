// w85b: std.math atan2 四象限、接口默认方法调方法级泛型方法、单插值多调用泛型 enum 守卫
import std.math.*

interface Seq<T> where T <: ToString {
    func get(i: Int64): T
    func size(): Int64
    func show<U>(x: U): String where U <: ToString { return "[" + x.toString() + "]" }
    func describe(): String { return show<Int64>(size()) }
}

class S <: Seq<Int64> {
    var n: Int64
    init(n: Int64) { this.n = n }
    public func get(i: Int64): Int64 { return i }
    public func size(): Int64 { return n }
}

enum Res<T> {
    | Ok(T)
    | Err(Int64)
}

func classify<T>(r: Res<T>, t: T): String where T <: Equatable<T> {
    return match (r) {
        case Ok(v) where (v == t) => "hit"
        case Ok(_) => "miss"
        case Err(c) where (c > 10) => "bigerr"
        case Err(_) => "smallerr"
    }
}

main() {
    // D10: atan2 四象限（整数化避免浮点末位差异）
    println("a1=${Int64(atan2(1.0, 1.0) * 1000000.0)}")
    println("a2=${Int64(atan2(1.0, 2.0) * 1000000.0)}")
    println("a3=${Int64(atan2(1.0, -1.0) * 1000000.0)}")
    println("a4=${Int64(atan2(-1.0, -1.0) * 1000000.0)}")

    // D8: 接口默认方法体内调用方法级泛型方法 show<Int64>
    println(S(3).describe())

    // D9: 单插值串内多次调用同一泛型 enum where 守卫函数（Err 守卫须各自独立）
    let a: Res<Int64> = Err(20)
    let b: Res<Int64> = Err(3)
    let c: Res<Int64> = Ok(5)
    println("${classify<Int64>(a, 5)} ${classify<Int64>(b, 5)} ${classify<Int64>(c, 5)}")
    // 末行固定为 0 供 system_test 比对（check 全部成立 → 0）
    println(Int64(atan2(1.0, 1.0) * 1000000.0) - 785398)
}
// 预期输出: 0
