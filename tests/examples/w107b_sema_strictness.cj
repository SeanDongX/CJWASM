// w107b: sema 收紧后的配套正例——struct static 方法只引用 static 成员（可裸写）、
// ToString 手写实现返回 String、数值类型转换只接受数值操作数。
struct Counter <: ToString {
    static let base: Int64 = 10
    let value: Int64
    init(v: Int64) {
        this.value = v
    }
    public func toString(): String {
        return "Counter"
    }
    static func make(v: Int64): Counter {
        // static 方法内裸引用 static 字段合法（实例字段/实例方法才会被拒）。
        return Counter(v + base)
    }
}

main() {
    let c = Counter.make(5)
    println(c.toString())
    let n: Int64 = 0
    // 数值 -> 数值的转换合法（String 等非数值操作数才会被拒）。
    println(Int64(Float16(n)).toString())
    let f: Float64 = 2.9
    println(Int64(f).toString())
}
// 预期输出: 2
