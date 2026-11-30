// w108b 回归：Option<Float16/Float32> 的 Some 载荷宽度（此前按 f64 存入 8 字节
// 载荷槽，而 match 绑定按 f32 读取 → 位型错位，Float16 读出 -0.000000）；
// Array<Float16> 字面量元素的常量折叠须逐算子 half 舍入（不是 f64 折叠后舍一次）。
main(): Int64 {
    let o: Option<Float16> = Some(0.1)
    match (o) {
        case Some(vf16) => println((vf16 + vf16).toString())
        case None => println("none")
    }
    let arr: Array<Float16> = [0.1 + 0.2, 0.3]
    for (x in arr) {
        println(x.toString())
    }
    let p: Option<Float32> = Some(0.1)
    match (p) {
        case Some(vf32) => println((vf32 + vf32).toString())
        case None => println("none")
    }
    let x: Float16 = 0.1
    let q: Option<Float16> = Some(x + 0.2)
    match (q) {
        case Some(vq) => println(vq.toString())
        case None => println("none")
    }
    return 0
}
// 预期输出: 0
