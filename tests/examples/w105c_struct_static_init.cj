// w105c：struct 的非抛 static init 体须在程序启动时执行（此前仅含 throw 的体
// 被合成为 __static_init，普通初始化体被丢弃）；同时 static 字段不占实例布局。
// cjc 可编译，stdout 与 cjwasm 应字节一致。
struct Counter {
    static var base: Int64 = 10
    static var total: Int64 = 0
    static init() {
        total = base * 2
    }
}

struct Holder {
    static var flag: Bool = false
    var id: Int64 = 7
    static init() {
        flag = true
    }
}

struct Mixed {
    var a: Int64 = 1
    static var tag: Int64 = 99
    var b: Int64 = 2
}

main(): Int64 {
    println(Counter.total)
    println(Holder.flag)
    let h = Holder()
    println(h.id)
    let m = Mixed()
    println(m.a)
    println(m.b)
    println(Mixed.tag)
    return Mixed.tag
}
// 预期输出: 99
