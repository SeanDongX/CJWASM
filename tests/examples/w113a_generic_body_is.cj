// w113a 回归：泛型模板体内 `x is C<T>` 的单态化代换。
// 此前 monomorph 的 substitute_expr 无 IsType 分支，target_ty 保留 TypeParam T，
// dispatch_class_name 回落模板名 → 判型恒 false。修复后与 cjc 1.0.5 一致：
// `isC<Int64>` 只匹配 C<Int64> 实例、`isC<String>` 只匹配 C<String> 实例。
class C<T> {
    C(let v: T) {}
}

func isC<T>(x: Any): Bool {
    x is C<T>
}

func isCInt(x: Any): Bool {
    x is C<Int64>
}

main(): Int64 {
    let ci = C<Int64>(5)
    let cs = C<String>("s")
    let x: Any = ci
    let y: Any = cs
    println(isC<Int64>(x))
    println(isC<Int64>(y))
    println(isC<String>(y))
    println(isC<String>(x))
    println(isCInt(x))
    println(isCInt(y))
    return 0
}
// 预期输出: 0
