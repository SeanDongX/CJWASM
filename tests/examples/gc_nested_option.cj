// GC 任务包 #4 阶段 3：嵌套 Option 标量盒 Option<Option<Int64>> 的 --gc 表示。
// Option<Int64> 与 Option<Option<Int64>> 均为线性盒（i32 指针）；isSome/isNone/
// getOrThrow 逐层解包。Some(None) 与 None 语义不同，故用线性盒而非裸 null ref。
// --gc 与默认路径输出必须一致。
// 预期输出：31
main(): Int64 {
    var r = 0
    let inner: Option<Int64> = Some(42)
    let outer: Option<Option<Int64>> = Some(inner)
    if (outer.isSome()) { r = r + 1 }
    let got = outer.getOrThrow()
    if (got.isSome()) { r = r + 2 }
    if (got.getOrThrow() == 42) { r = r + 4 }

    let none: Option<Option<Int64>> = None
    if (none.isNone()) { r = r + 8 }

    let n2: Option<Int64> = None
    let outer2: Option<Option<Int64>> = Some(n2)
    if (outer2.isSome() && outer2.getOrThrow().isNone()) { r = r + 16 }

    return r
}
