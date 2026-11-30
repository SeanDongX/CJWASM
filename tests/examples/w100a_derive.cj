// w100a 回归：@Derive[ToString] / @Derive[Equatable] 编译期展开（struct/enum 合成 toString/op_eq/op_ne）
import std.deriving.*

@Derive[ToString]
struct S {
    let a: Int64
    let b: String
    init(a: Int64, b: String) {
        this.a = a
        this.b = b
    }
}

@Derive[ToString]
struct SEmpty {
    init() {}
}

@Derive[ToString]
struct SArray {
    let xs: Array<Int64>
    let s: String
    init(xs: Array<Int64>, s: String) {
        this.xs = xs
        this.s = s
    }
}

@Derive[ToString]
enum E {
    | E1
    | E2(Int64)
    | E3(Int64, String)
}

@Derive[Equatable]
struct P {
    let x: Int64
    let y: String
    init(x: Int64, y: String) {
        this.x = x
        this.y = y
    }
}

main(): Int64 {
    var ok = 0
    if (S(1, "2").toString() == "S(a: 1, b: 2)") {
        ok = ok + 1
    }
    if (SEmpty().toString() == "SEmpty()") {
        ok = ok + 1
    }
    if (SArray([1, 2, 3], "hi").toString() == "SArray(xs: [1, 2, 3], s: hi)") {
        ok = ok + 1
    }
    if (E.E1.toString() == "E.E1") {
        ok = ok + 1
    }
    if (E.E2(7).toString() == "E.E2(7)") {
        ok = ok + 1
    }
    if (E.E3(1, "z").toString() == "E.E3(1, z)") {
        ok = ok + 1
    }
    if (P(1, "a") == P(1, "a")) {
        ok = ok + 1
    }
    if (!(P(1, "a") == P(2, "a"))) {
        ok = ok + 1
    }
    if (P(1, "a") != P(2, "a")) {
        ok = ok + 1
    }
    return ok
}
// 预期输出: 9
