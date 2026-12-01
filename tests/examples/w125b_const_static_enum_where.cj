// w125b：static const 成员函数无需类型定义 const init；enum 的 where 子句可位于父接口之后。
interface I {}

struct S {
    static const z: Int64 = 4
    static const func f(): Int64 {
        z + 1
    }
}

enum E<T> <: I where T <: I {
    | A(T)
    | B
}

main() {
    println(S.f())
}
// 预期输出: 5
