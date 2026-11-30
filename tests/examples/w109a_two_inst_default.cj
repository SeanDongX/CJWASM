// w109a 回归：同一泛型枚举的两个实例化（String / Int64）经泛型接口静态类型
// 派发默认方法（此前候选不唯一或按错误实参的模板方法读数 → 无效 wasm/读错值）。
interface Store<T> {
    func val(): T
    func dup(): T { return val() }
}

enum Box2<T> <: Store<T> {
    | B(T)
    public func val(): T {
        match (this) {
            case B(x) => x
        }
    }
}

main(): Int64 {
    let s: Store<String> = Box2<String>.B("hi")
    println(s.val())
    println(s.dup())
    let n: Store<Int64> = Box2<Int64>.B(42)
    println(n.val())
    println(n.dup())
    return 0
}
// 预期输出: 0
