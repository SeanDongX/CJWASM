// w109b 回归：同一函数内多个 match 的载荷/类型模式绑定复用同名变量且静态类型
// 不同时，绑定推断须按分支词法作用域化。此前 type_ctx.locals 按变量名全局合并
// （后写覆盖），使前一个 match 的 Float32 绑定被后一个 match 的 Float16 类型污染，
// 臂内 `x + x` 误走 f16 舍入（0.2 得 0.199951）。
enum E32 {
    | C(Float32)
    | D
}
enum E16 {
    | A(Float16)
    | B
}
main(): Int64 {
    // 两个 match 复用绑定名 x，载荷分别 Float32 / Float16。
    let a = C(0.1f32)
    match (a) {
        case C(x) => println((x + x).toString())
        case D => println("d")
    }
    let b = A(0.1f16)
    match (b) {
        case A(x) => println((x + x).toString())
        case B => println("b")
    }
    // λ 捕获类型模式绑定：绑定类型取模式自身 T，而非主体 Any。
    let c: Any = 0.2f32
    match (c) {
        case y: Float32 =>
            let f = { => y.toString() }
            println(f())
        case _ => println("no")
    }
    return 0
}
// 预期输出: 0
