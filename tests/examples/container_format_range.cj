// w56d 回归：容器迭代与方法 / 浮点格式化 / Unicode 转义 / 负步长 range
// 预期输出: 0
import std.collection.*

main(): Int64 {
    // HashMap：迭代求和、remove/contains/size、keys().toArray() 快照
    let m = HashMap<Int64, Int64>()
    m[1] = 10
    m[2] = 20
    m[3] = 30
    var ms = 0
    for ((k, v) in m) { ms = ms + k + v }
    println(ms)                       // 66
    let ks = m.keys().toArray()
    println(ks.size)                  // 3
    m.remove(2)
    println(m.contains(2))            // false
    println(m.size)                   // 2
    println(m[1])                     // 10

    // HashMap<String, Int64>：String 键、contains、remove 按内容
    let sm = HashMap<String, Int64>()
    let ka = "alpha"
    sm[ka] = 1
    sm["beta"] = 2
    println(sm.contains("alpha"))     // true
    println(sm[ka])                   // 1
    let removedKey = "beta"
    sm.remove(removedKey)
    println(sm.size)                  // 1

    // HashSet：迭代求和、去重、remove
    let s = HashSet<Int64>()
    s.add(1)
    s.add(2)
    s.add(2)
    s.add(3)
    var ss = 0
    for (x in s) { ss = ss + x }
    println(ss)                       // 6
    s.remove(3)
    println(s.size)                   // 2
    println(s.contains(3))            // false

    // ArrayList：add(at:) 插入、remove(at:) 删除、clear、迭代
    let a = ArrayList<Int64>()
    a.add(10)
    a.add(20)
    a.add(30)
    a.add(15, at: 1)
    var asum = 0
    for (x in a) { asum = asum + x }
    println(asum)                     // 75
    println(a[1])                     // 15
    let removed = a.remove(at: 0)
    println(removed)                  // 10
    println(a.size)                   // 3
    a.clear()
    println(a.size)                   // 0

    // Unicode 转义
    println("\u{4e2d}\u{6587}")       // 中文

    // 负步长 range（独占/包含上界）
    for (i in 5..0 : -1) { print("${i} ") }
    println("")
    for (i in 10..=0 : -1) { print("${i} ") }
    println("")

    // 大/小指数浮点格式化（整数部分任意位宽十进制展开）
    println(1e20)
    println(1e-20)
    println(-0.0)
    return 0
}
