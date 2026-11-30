// w119c：跨类别静态字段初始化按文本声明序（6.1.2.2）——引用先声明结构体的静态字段合法
struct Seed {
    static var value: Int64 = 40
}
class Acc {
    static var total: Int64 = Seed.value + 2
}
main(): Int64 {
    println(Acc.total)
    return Acc.total
}
// 预期输出: 42
