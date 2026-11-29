// w77b：泛型 struct 作 HashMap/HashSet 键——赋值目标（下标）中的键构造必须按
// 单态化实例布局构造（实现接口的 struct 带 4B RTTI 头，字段偏移 +4）。
//
// 回归点：`m[K<Int64>(1)] = v` 的键构造位于 AssignTarget.Index 内，此前单态化
// 阶段只替换赋值 value、不改写 target 内嵌表达式，构造回退到泛型模板名 `K`
// （无 RTTI 头、字段 @0），而 `K$Int64.hashCode/op_eq` 按实例布局读字段 @4，
// 导致查表恒不相等（运行期静默错值）。
// cjc 1.0.5 可编译，stdout 逐字节一致。
import std.collection.*

struct K<T> <: Hashable & Equatable<K<T>> where T <: Hashable & Equatable<T> {
    let v: T
    init(v: T) { this.v = v }
    public func hashCode(): Int64 { return v.hashCode() }
    public operator func ==(o: K<T>): Bool { return v == o.v }
}

main(): Int64 {
    // 下标赋值：键构造在 AssignTarget.Index 内（本次修复路径）。
    let m = HashMap<K<Int64>, String>()
    m[K<Int64>(1)] = "one"
    m[K<Int64>(2)] = "two"
    println(m[K<Int64>(1)])
    println(m[K<Int64>(2)])
    println(m.size)
    println(m.contains(K<Int64>(1)))
    println(m.contains(K<Int64>(3)))
    // 同键更新（用户 operator == 判定相等）。
    m[K<Int64>(1)] = "ONE"
    println(m[K<Int64>(1)])
    println(m.size)
    println(m.get(K<Int64>(2)).getOrThrow())
    m.remove(K<Int64>(2))
    println(m.size)
    println(m.contains(K<Int64>(2)))

    // String 载荷的泛型 struct 键。
    let ms = HashMap<K<String>, Int64>()
    ms[K<String>("a")] = 10
    ms[K<String>("b")] = 20
    println(ms[K<String>("a")])
    println(ms[K<String>("b")])
    println(ms.size)

    // HashSet<泛型 struct> 按用户 == 去重（add 走同一哈希/相等路径）。
    let s = HashSet<K<Int64>>()
    s.add(K<Int64>(7))
    s.add(K<Int64>(7))
    s.add(K<Int64>(8))
    println(s.size)
    println(s.contains(K<Int64>(8)))
    println("done")
    return 0
}

// 预期输出: 0
