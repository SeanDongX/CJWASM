// w82d：泛型 struct 实现泛型接口，作为 Array 元素时元素方法派发按特化结构体
// （含 4B RTTI 头、字段偏移 +4）解析，不再回退到泛型模板（字段偏移 0，会把
// 元素首 4 字节 RTTI type-id 当作字段读出）。cjc 1.0.5 可编译，stdout 逐字节一致。
interface Getter<T> {
    func get(): T
}

struct Box<T> <: Getter<T> {
    var v: T
    init(v: T) { this.v = v }
    public func get(): T { return v }
    public func raw(): T { return v }
}

main() {
    let arr: Array<Box<Int64>> = [Box<Int64>(3), Box<Int64>(4)]
    println("${arr[0].get()} ${arr[0].raw()}")
    println("${arr[1].get()} ${arr[1].raw()}")
    let x: Box<Int64> = arr[0]
    println(x.get())
    let g: Getter<Int64> = arr[1]
    println(g.get())
    println(arr[0].get() + arr[1].get() + x.get() + g.get())
}

// 预期输出: 14
