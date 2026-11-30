// w107c：struct/class static func 体内 λ 捕获静态作用域（裸引用 static 字段/
// 属性/静态方法直连类作用域，无 this 可捕获）；泛型单态化实例（`G$Int64`）的
// static 字段与基类型 `G` 共享同一模块级全局槽。
// cjc 可编译，stdout 与 cjwasm 应字节一致。
struct Counter {
    static var n: Int64 = 10
    static func make(): () -> Int64 {
        return { =>
            n = n + 1
            n
        }
    }
    static func add(a: Int64, k: Int64): Int64 {
        return a + k + n
    }
}

class Marker {
    static var base: Int64 = 100
    static func make(): () -> Int64 {
        return { => base + 1 }
    }
}

struct Gen<T> {
    static var shared: Int64 = 5
    static func add(a: Int64, x: T): Int64 {
        return a + shared
    }
}

main() {
    let f = Counter.make()
    println(f())
    println(f())
    println(Counter.add(1, 2))
    println(Marker.make()())
    println(Gen<Int64>.add(1, 0))
    println(Gen<String>.add(2, "x"))
}
// 预期输出: 7
