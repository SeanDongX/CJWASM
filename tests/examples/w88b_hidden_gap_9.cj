// w88b: 不可反驳枚举变体模式声明的载荷绑定（var C(c) = C(16)）
enum MyEnum { C(Int64) }

main() {
    var C(c) = C(16)
    println(c)
    c++
    println(c)
}
// 预期输出: 17
