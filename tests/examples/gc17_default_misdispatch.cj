// 阶段 17a 诊断（compat 轨道缺陷，非 GC 功能）：线性默认路径「接口默认方法 +
// 多实现者」静态误派发。
//
// 场景：接口 I 提供默认方法 f()（无覆写时返回 100）；struct Sq 不覆写 f（应走
// 默认实现），struct Rect 覆写 f（返回 w）。两个 struct 实现者经接口值调用 f。
//
// cjc 参考输出（正确）：100 / 5，main 返回 105。
// 线性默认路径（cjwasm <file>，不加 --gc）实际输出：7 / 5，main 返回 12——
// Sq 被误派发到 Rect.f（按 Rect 字段偏移读 Sq 载荷，得 7）。详见
// docs/gc-wasmgc/STAGE17_DEFAULT_DISPATCH_ANALYSIS.md。
//
// 因默认路径会失败，本示例不加入 scripts/system_test.sh 的示例段（此处不标注
// 校验值标记，system_test 将按 SKIP 处理），仅作诊断用例。
interface I {
    func f(): Int64 { return 100 }
}

struct Sq <: I {
    let s: Int64
    init(s: Int64) { this.s = s }
    // 不覆写 f：应走接口默认实现 I.f → 100
}

struct Rect <: I {
    var w: Int64
    init(w: Int64) { this.w = w }
    public func f(): Int64 { return w }
}

main(): Int64 {
    let a: I = Sq(7)
    let b: I = Rect(5)
    println(a.f())
    println(b.f())
    return a.f() + b.f()
}
