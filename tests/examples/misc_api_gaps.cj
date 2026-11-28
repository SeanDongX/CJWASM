// 回归测试：batch-55 API 缺口修复（cjc 可编译，字节级对齐）。
// 预期输出: 0
// 覆盖：
//  1. 零参构造 Array<T>() → 长度 0 的数组。
//  2. 数组区间切片 a[1..3] / a[1..=3]（slice(start, len) 语义）。
//  3. ArrayList<Float64>/<Float32> 下标读写（按位保持浮点值）。
//  4. HashMap<String,_> 键按内容哈希（运行期构造串与字面量互命中）。
//  5. 捕获 λ 经函数类型形参传递 + 直接调用 + 多次调用。
import std.collection.*

func applyFn(f: (Int64) -> Int64, v: Int64): Int64 {
    return f(v)
}

main(): Int64 {
    // 1. 零参数组
    let empty = Array<Int64>()
    println(empty.size)

    // 2. 数组区间切片
    let a = [10, 20, 30, 40, 50]
    let s1 = a[1..3]
    println(s1.size)
    println(s1[0])
    println(s1[1])
    let s2 = a[1..=3]
    println(s2.size)
    println(s2[2])

    // 3. ArrayList 浮点下标读写
    let fa = ArrayList<Float64>()
    fa.add(1.5)
    fa.add(2.25)
    println(fa.size)
    println(fa[0])
    println(fa[1])
    fa[0] = 9.75
    println(fa[0])
    let fb = ArrayList<Float32>()
    fb.add(3.5)
    fb[0] = 7.25
    println(fb[0])

    // 4. HashMap String 键按内容哈希
    let m = HashMap<String, Int64>()
    let parts = "a,b,c".split(",")
    m[parts[0]] = 1
    m["b"] = 2
    println(m[parts[0]])
    println(m.contains(parts[1]))
    m[parts[1]] = 3
    println(m[parts[1]])
    let k = "a" + "b"
    m[k] = 5
    println(m["ab"])
    println(m.size)

    // 5. 捕获 λ 高阶传递
    let base = 100
    println(applyFn({x => x + base}, 5))
    let g = {x => x * base}
    println(g(2))
    println(applyFn(g, 3))
    let h = {x => x + 1}
    println(applyFn(h, 10))
    return 0
}
