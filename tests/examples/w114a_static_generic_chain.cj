// w114a 回归：泛型静态方法链 + Range 值判型。
// 1) `Type<Args>.method<Params>` 的嵌套类型实参此前被当作 `<`/`>` 比较链解析
//    （调用结果退化为 Bool），`make<Box<Int64>>` 链式调用读零值；
// 2) 结构体/枚举上的方法级泛型成员（`S.id<T>` / `SB.of<U>` / `E.of<U>`）此前
//    从不特化，调用回退模板读零值；
// 3) Range 值 `r is Range<Int64>` 此前恒 false。
class Box<T> {
    Box(let v: T) {}
    static func make<U>(v: U): Box<U> { return Box<U>(v) }
    func get(): T { return v }
}

struct SBox<T> {
    let v: T
    init(v: T) { this.v = v }
    static func of<U>(x: U): SBox<U> { return SBox<U>(x) }
    func get(): T { return v }
}

struct S {
    static func id<T>(x: T): T { return x }
}

enum E<T> {
    | A(T)
    | B
    static func of<U>(x: U): E<U> { return E<U>.A(x) }
}

main(): Int64 {
    let nested = Box<Int64>.make<Box<Int64>>(Box<Int64>(5))
    println(nested.get().get())
    println(Box<Int64>.make(Box<Int64>.make(7)).get().get())
    println(SBox<Int64>.of<String>("hi").get())
    println(S.id<String>("sid"))
    match (E<Int64>.of<String>("ev")) {
        case A(x) => println(x)
        case B => println("b")
    }
    let r = 1..3
    println(r is Range<Int64>)
    return 0
}
// 预期输出: 0
