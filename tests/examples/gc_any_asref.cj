// GC Any 装箱 anyref 迁移（PLAN §10 A3 延伸）：`Any as T` 走 GC 盒 tag + 载荷，
// `Any.toString()` / 插值走盒载荷 ToString。默认线性盒与 --gc GC 盒均输出一致。
// 预期输出: 1023
main(): Int64 {
    var r = 0

    // Any = Int64：as / toString / 插值 / is
    let i: Any = 7
    if (((i as Int64) ?? -1) == 7) {
        r = r + 1
    }
    if ((i as Int64).getOrThrow() == 7) {
        r = r + 2
    }
    if (i.toString() == "7") {
        r = r + 4
    }
    if ("v=${i}" == "v=7") {
        r = r + 8
    }
    if (i is Int64) {
        r = r + 16
    }

    // Any = String：as String / toString / 插值
    let s: Any = "hi"
    if (((s as String) ?? "none") == "hi") {
        r = r + 32
    }
    if (s.toString() == "hi") {
        r = r + 64
    }
    if ("s=${s}" == "s=hi") {
        r = r + 128
    }

    // Any = Float64 / Bool：as 与 toString
    let f: Any = 2.5
    if ((f as Float64).getOrThrow() == 2.5) {
        r = r + 256
    }
    let bt: Any = true
    if ((bt as Bool).getOrThrow()) {
        r = r + 512
    }
    return r
}
