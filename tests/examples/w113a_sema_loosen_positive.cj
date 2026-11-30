// w113a 回归：sema 收紧的相邻合法形态（w112b 负例 n01–n08 的正例一侧）。
// - 成员位 `@DeriveOrder[b, a, c]` 合法顺序生效（此前被忽略）；
// - Option 相等比较合法（仅算术/关系运算被拒）；
// - 泛型类 static 字段使用具体类型合法；
// - 带载荷枚举变体正确构造 / 无载荷变体不带实参；
// - 枚举值解构出载荷后的算术合法。
import std.deriving.*

@Derive[ToString]
struct S {
    @DeriveOrder[b, a, c]
    let a: Int64
    let b: Int64
    let c: Int64
    init(a: Int64, b: Int64, c: Int64) { this.a = a; this.b = b; this.c = c }
}

class G<T> {
    static let tag: Int64 = 7
    G() {}
}

enum E { | A | B }

enum Num {
    | N(Int64)
    | Z
}

main(): Int64 {
    println(S(1, 2, 3))
    let o: Option<Int64> = Some(1)
    println(o == Some(1))
    println(o.isSome())
    println(G<Int64>.tag)
    let e = E.A
    let tag = match (e) {
        case A => 1
        case B => 2
    }
    println(tag)
    let v = Num.N(2)
    let r = match (v) {
        case N(n) => n + 1
        case Z => 0
    }
    println(r)
    return 0
}
// 预期输出: 0
