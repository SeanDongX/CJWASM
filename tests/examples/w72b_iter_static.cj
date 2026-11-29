// w72b: iterator().enumerate() 元组解构 + 泛型类静态工厂 <Type>.of<Type>(...)
class Gen<T> {
    let v: T
    init(v: T) { this.v = v }
    public func get(): T { return v }
    public static func of<T>(x: T): Gen<T> {
        return Gen<T>(x)
    }
}

type II = Gen<Int64>
type IS = Gen<String>

func pair(): (Int64, String) {
    return (7, "seven")
}

main(): Int64 {
    let (a, b) = pair()
    println("${a}-${b}")

    let arr = ["x", "y", "z"]
    for ((i, v) in arr.iterator().enumerate()) {
        println("${i}:${v}")
    }

    let nums: Array<Int64> = [10, 20, 30]
    var sum = 0
    for ((idx, n) in nums.iterator().enumerate()) {
        sum = sum + n * idx
    }
    println(sum)

    let g: II = Gen<Int64>.of<Int64>(7)
    println(g.get())
    let s: IS = Gen<String>.of<String>("hi")
    println(s.get())
    let c: II = Gen<Int64>(99)
    println(c.get())
    return 0
}
// 预期输出: 0
