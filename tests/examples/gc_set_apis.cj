// 阶段 5a：GC HashSet 方法补全示例（clone/removeIf/subsetOf）。
// 默认路径与 --gc 输出一致。
import std.collection.*

main() {
    let s = HashSet<String>()
    s.add("x")
    s.add("y")
    s.add("z")
    println(s.size)
    println(s.contains("y"))
    // clone：独立副本
    let c = s.clone()
    c.add("w")
    println(c.size)
    println(s.size)
    // removeIf：按元素谓词删除
    c.removeIf({e: String => e == "y"})
    println(c.size)
    println(c.contains("y"))
    // subsetOf
    println(c.subsetOf(s))
    let t = HashSet<String>()
    t.add("x")
    println(t.subsetOf(s))
    s.remove("z")
    println(s.size)
    println("set-done")
}
// 预期输出: set-done
