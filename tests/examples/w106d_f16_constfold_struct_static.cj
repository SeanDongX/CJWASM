// w106d：Float16 上下文纯字面量常量表达式按 binary16 逐步舍入（0.1 + 0.2 →
// 0.299805，而非 f64 折叠后一次终末舍入的 0.300049）；struct 普通 static func
// 体内裸引用 static 字段按 S 的静态上下文解析。
// cjc 可编译，stdout 与 cjwasm 应字节一致。
struct Counter {
    static var count: Int64 = 40
    static func bump(): Int64 {
        count = count + 2
        return count
    }
    static func get(): Int64 {
        return count
    }
}

func halfSum(): Float16 {
    return 0.1 + 0.2
}

main() {
    let b: Float16 = 0.1 + 0.2
    println(b.toString())
    println(halfSum().toString())
    println(Counter.get())
    println(Counter.bump())
    println(Counter.get())
}
// 预期输出: 42
