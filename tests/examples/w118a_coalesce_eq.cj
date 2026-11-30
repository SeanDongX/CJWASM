// w118a: `??` 与 `==` 的优先级（== 绑定更紧，`o ?? 0 == 3` ≡ `o ?? (0 == 3)`），
// 以及 Option<数值> == 同类字面量边界；cjc 1.0.5 均接受。
// 预期输出: 4
main() {
    let o: Option<Int64> = Some(3)
    let n: Option<Int64> = None
    let a: Option<Int64> = Some(1)
    let f: Option<Float64> = Some(1.5)
    // `o ?? (0 == 3)`：Some 分支取载荷 3
    println(o ?? 0 == 3)
    // None 分支取右值 `0 == 3` → false
    println(n ?? 0 == 3)
    // 同类字面量比较
    if (a == 1) { println("eq") } else { println("ne") }
    if (f == 1.5) { println(4) } else { println(0) }
}
